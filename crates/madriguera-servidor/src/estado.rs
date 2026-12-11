//! Estado compartido: configuración y tablas abiertas.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use madriguera::{Auditoria, Configuracion, Escritor, Tabla};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::config::SeccionServidor;
use crate::error::ErrorApi;

struct Abierta {
    tabla: Arc<Tabla>,
    uso: Instant,
}

pub struct Estado {
    pub fuentes: Configuracion,
    pub servidor: SeccionServidor,
    /// Donde se anotan las escrituras; `None` si nadie puede escribir.
    pub auditoria: Option<Auditoria>,
    /// Clave: (fuente, nombre de tabla en minúsculas).
    tablas: Mutex<HashMap<(String, String), Abierta>>,
    permisos: Arc<Semaphore>,
}

/// Nombre de tabla aceptable en una URL: sin separadores de carpeta.
pub(crate) fn nombre_valido(nombre: &str) -> bool {
    !nombre.is_empty()
        && nombre != "."
        && nombre != ".."
        && !nombre.contains(['/', '\\', ':', '\0'])
}

impl Estado {
    pub fn nuevo(fuentes: Configuracion, servidor: SeccionServidor) -> Arc<Self> {
        let permisos = Arc::new(Semaphore::new(servidor.max_concurrentes));
        let auditoria = servidor.auditoria.as_ref().map(Auditoria::nueva);
        Arc::new(Self {
            fuentes,
            auditoria,
            servidor,
            tablas: Mutex::new(HashMap::new()),
            permisos,
        })
    }

    /// Ejecuta `f` con la tabla abierta, fuera del hilo de E/S asíncrona y
    /// respetando el máximo de consultas concurrentes.
    pub async fn con_tabla<R, F>(
        self: &Arc<Self>,
        fuente: &str,
        tabla: &str,
        f: F,
    ) -> Result<R, ErrorApi>
    where
        R: Send + 'static,
        F: FnOnce(&Tabla) -> Result<R, ErrorApi> + Send + 'static,
    {
        if !nombre_valido(tabla) {
            return Err(ErrorApi::peticion(format!(
                "nombre de tabla no válido: {tabla:?}"
            )));
        }
        let _permiso = self
            .permisos
            .acquire()
            .await
            .map_err(|_| ErrorApi::interno("el servidor se está cerrando"))?;
        let estado = Arc::clone(self);
        let (fuente, tabla) = (fuente.to_string(), tabla.to_string());
        tokio::task::spawn_blocking(move || {
            let t = estado.tabla(&fuente, &tabla)?;
            f(&t)
        })
        .await
        .map_err(|e| ErrorApi::interno(format!("la consulta terminó de forma anómala: {e}")))?
    }

    /// Ejecuta `f` con la tabla abierta para escribir (un `Escritor` nuevo
    /// por petición: cada escritura toma y suelta sus bloqueos), igual que
    /// [`Self::con_tabla`]. La caché de lectura ve el cambio sola.
    pub async fn con_escritor<R, F>(
        self: &Arc<Self>,
        fuente: &str,
        tabla: &str,
        f: F,
    ) -> Result<R, ErrorApi>
    where
        R: Send + 'static,
        F: FnOnce(&Estado, &mut Escritor) -> Result<R, ErrorApi> + Send + 'static,
    {
        if !nombre_valido(tabla) {
            return Err(ErrorApi::peticion(format!(
                "nombre de tabla no válido: {tabla:?}"
            )));
        }
        let _permiso = self
            .permisos
            .acquire()
            .await
            .map_err(|_| ErrorApi::interno("el servidor se está cerrando"))?;
        let estado = Arc::clone(self);
        let (fuente, tabla) = (fuente.to_string(), tabla.to_string());
        tokio::task::spawn_blocking(move || {
            let mut e = estado.fuentes.fuente(&fuente)?.abrir_escritura(&tabla)?;
            f(&estado, &mut e)
        })
        .await
        .map_err(|e| ErrorApi::interno(format!("la escritura terminó de forma anómala: {e}")))?
    }

    /// Tabla abierta y un permiso de consulta que dura lo que dure quien
    /// lo guarde (una exportación que sigue tras responder las cabeceras).
    pub async fn tabla_con_permiso(
        self: &Arc<Self>,
        fuente: &str,
        tabla: &str,
    ) -> Result<(Arc<Tabla>, OwnedSemaphorePermit), ErrorApi> {
        if !nombre_valido(tabla) {
            return Err(ErrorApi::peticion(format!(
                "nombre de tabla no válido: {tabla:?}"
            )));
        }
        let permiso = Arc::clone(&self.permisos)
            .acquire_owned()
            .await
            .map_err(|_| ErrorApi::interno("el servidor se está cerrando"))?;
        let estado = Arc::clone(self);
        let (fuente, tabla) = (fuente.to_string(), tabla.to_string());
        let t = tokio::task::spawn_blocking(move || estado.tabla(&fuente, &tabla))
            .await
            .map_err(|e| {
                ErrorApi::interno(format!("la consulta terminó de forma anómala: {e}"))
            })??;
        Ok((t, permiso))
    }

    /// Ejecuta en el hilo de bloqueo algo que no necesita una tabla
    /// (listar una carpeta).
    pub async fn bloqueante<R, F>(self: &Arc<Self>, f: F) -> Result<R, ErrorApi>
    where
        R: Send + 'static,
        F: FnOnce(&Estado) -> Result<R, ErrorApi> + Send + 'static,
    {
        let _permiso = self
            .permisos
            .acquire()
            .await
            .map_err(|_| ErrorApi::interno("el servidor se está cerrando"))?;
        let estado = Arc::clone(self);
        tokio::task::spawn_blocking(move || f(&estado))
            .await
            .map_err(|e| ErrorApi::interno(format!("la consulta terminó de forma anómala: {e}")))?
    }

    /// Tabla abierta de la caché, o recién abierta si no estaba o si el
    /// archivo cambió (registros nuevos, estructura nueva).
    pub(crate) fn tabla(&self, fuente: &str, nombre: &str) -> Result<Arc<Tabla>, ErrorApi> {
        let clave = (fuente.to_string(), nombre.to_ascii_lowercase());
        let previa = {
            let mut tablas = self.tablas.lock().unwrap_or_else(|e| e.into_inner());
            tablas.get_mut(&clave).map(|a| {
                a.uso = Instant::now();
                Arc::clone(&a.tabla)
            })
        };
        if let Some(t) = previa {
            // Un `stat` por consulta: barato incluso por SMB.
            if let Ok(false) = t.cambio() {
                return Ok(t);
            }
        }
        let def = self.fuentes.fuente(fuente).map_err(ErrorApi::from)?;
        let resultado = def
            .ruta_tabla(nombre)
            .and_then(|ruta| Tabla::abrir_con(ruta, def.opciones()));
        let mut tablas = self.tablas.lock().unwrap_or_else(|e| e.into_inner());
        match resultado {
            Ok(t) => {
                let t = Arc::new(t);
                tablas.insert(
                    clave,
                    Abierta {
                        tabla: Arc::clone(&t),
                        uso: Instant::now(),
                    },
                );
                Ok(t)
            }
            Err(e) => {
                tablas.remove(&clave);
                Err(e.into())
            }
        }
    }

    /// Semáforo de consultas concurrentes.
    #[cfg(feature = "sql")]
    pub(crate) fn semaforo(&self) -> Arc<Semaphore> {
        Arc::clone(&self.permisos)
    }

    /// Cierra las tablas sin uso desde hace más de `cerrar_inactivas_segundos`
    /// que ninguna consulta esté usando. Devuelve cuántas cerró.
    pub fn cerrar_inactivas(&self) -> usize {
        let limite = Duration::from_secs(self.servidor.cerrar_inactivas_segundos);
        let mut tablas = self.tablas.lock().unwrap_or_else(|e| e.into_inner());
        let antes = tablas.len();
        tablas.retain(|_, a| a.uso.elapsed() < limite || Arc::strong_count(&a.tabla) > 1);
        antes - tablas.len()
    }

    pub fn abiertas(&self) -> usize {
        self.tablas.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}
