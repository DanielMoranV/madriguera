//! Escritura en tablas de pruebas, sin concurrencia (fase 5a).
//!
//! Solo se escribe lo que no obliga a mantener nada más:
//!
//! - **cambios** de campos que no aparecen en ninguna expresión ni filtro de
//!   índice, ni tienen regla en el DBC;
//! - **baja lógica** (`DELETE`) y **recuperación** (`RECALL`).
//!
//! Todo lo demás se rechaza con [`Error::EscrituraNoPermitida`] antes de
//! escribir: campos indexados (el CDX quedaría desactualizado), memos, tablas
//! cuyo DBC tiene triggers o reglas que VFP ejecutaría y el motor no.
//!
//! Orden de escritura (ver `docs/LECCIONES.md`, 17): el registro, `fsync`, la
//! fecha de la cabecera, `fsync`. No se tocan el contador de registros ni el
//! `0x1A` final.
//!
//! Solo se abre desde una fuente en modo escritura
//! ([`crate::fuentes::Fuente::abrir_escritura`]), que a su vez exige ser copia
//! de pruebas de otra.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::{Datelike, Local, NaiveDate};

use crate::codepage::Codepage;
use crate::dbc::{propiedad, Dbc};
use crate::dbf::codificar::codificar;
use crate::dbf::{
    OpcionesApertura, Registro, Tabla, TipoCampo, Valor, BANDERA_ACTIVO, BANDERA_BORRADO,
};
use crate::error::{Error, Resultado};
use crate::es::{ArchivoEscritura, Origen};
use crate::indice::Indice;

/// Simular (calcular el resultado sin tocar el archivo) o aplicar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ejecucion {
    Simular,
    Aplicar,
}

/// Resultado de una operación: el registro antes y después.
#[derive(Debug, Clone)]
pub struct Cambio {
    pub numero: u32,
    pub antes: Registro,
    pub despues: Registro,
    /// Si se escribió en el archivo. `false` al simular o si no había nada que
    /// cambiar.
    pub escrito: bool,
}

impl Cambio {
    /// Campos cuyo valor cambia, con (antes, después).
    pub fn diferencias(&self) -> Vec<(&str, &Valor, &Valor)> {
        self.antes
            .pares()
            .zip(self.despues.valores.iter())
            .filter(|((_, a), d)| a != d)
            .map(|((n, a), d)| (n, a, d))
            .collect()
    }
}

/// Propiedades del DBC que no afectan a la escritura.
const PROPIEDADES_TABLA_INOCUAS: &[u8] = &[
    propiedad::RUTA,
    propiedad::MARCA_TABLA,
    propiedad::COMENTARIO,
    propiedad::TEXTO_REGLA,
    propiedad::VALOR_POR_OMISION,
    // Solo actúa en altas, que esta fase no hace.
    propiedad::TRIGGER_INSERT,
    propiedad::CLAVE_PRIMARIA,
];
const PROPIEDADES_CAMPO_INOCUAS: &[u8] = &[
    propiedad::COMENTARIO,
    propiedad::TEXTO_REGLA,
    propiedad::VALOR_POR_OMISION,
    propiedad::MASCARA,
    propiedad::FORMATO,
    propiedad::TITULO,
];

/// Tabla abierta para escribir.
pub struct Escritor {
    archivo: Arc<ArchivoEscritura>,
    tabla: Tabla,
    /// Motivo por el que no se puede cambiar ningún campo.
    bloqueo_cambios: Option<String>,
    /// Motivo por el que no se puede dar de baja ni recuperar.
    bloqueo_bajas: Option<String>,
    /// Campo (en mayúsculas) → motivo por el que no se puede cambiar.
    bloqueo_campos: BTreeMap<String, String>,
}

impl std::fmt::Debug for Escritor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Escritor")
            .field("tabla", &self.tabla.ruta())
            .field("bloqueo_cambios", &self.bloqueo_cambios)
            .field("bloqueo_bajas", &self.bloqueo_bajas)
            .field("bloqueo_campos", &self.bloqueo_campos)
            .finish()
    }
}

impl Escritor {
    /// Abre la tabla en lectura y escritura y calcula qué se puede escribir.
    /// Solo lo usa [`crate::fuentes::Fuente::abrir_escritura`].
    pub(crate) fn abrir(ruta: &std::path::Path, opciones: OpcionesApertura) -> Resultado<Self> {
        let archivo = Arc::new(ArchivoEscritura::abrir(ruta)?);
        let origen: Arc<dyn Origen> = Arc::clone(&archivo) as Arc<dyn Origen>;
        let tabla = Tabla::abrir_sobre(origen, opciones)?;
        let mut e = Self {
            archivo,
            tabla,
            bloqueo_cambios: None,
            bloqueo_bajas: None,
            bloqueo_campos: BTreeMap::new(),
        };
        e.calcular_bloqueos();
        Ok(e)
    }

    pub fn tabla(&self) -> &Tabla {
        &self.tabla
    }

    /// Por qué no se puede cambiar ningún campo, si es el caso.
    pub fn bloqueo_cambios(&self) -> Option<&str> {
        self.bloqueo_cambios.as_deref()
    }

    /// Por qué no se puede dar de baja ni recuperar, si es el caso.
    pub fn bloqueo_bajas(&self) -> Option<&str> {
        self.bloqueo_bajas.as_deref()
    }

    /// Campos que no se pueden cambiar y por qué.
    pub fn campos_bloqueados(&self) -> &BTreeMap<String, String> {
        &self.bloqueo_campos
    }

    fn calcular_bloqueos(&mut self) {
        let mut todo: Vec<String> = Vec::new();
        let mut bajas: Vec<String> = Vec::new();
        let cab = self.tabla.cabecera().clone();

        for c in &cab.campos {
            if c.es_sistema() {
                continue;
            }
            let motivo = if c.es_autoinc() {
                Some("es autoincremental")
            } else if c.tipo.usa_memo() {
                Some("es memo, general o blob (fase 5b)")
            } else if c.tipo.es_variable() {
                Some("es V o Q, pendiente de verificar contra VFP")
            } else if matches!(c.tipo, TipoCampo::Desconocido(_)) {
                Some("tipo de campo desconocido")
            } else {
                None
            };
            if let Some(m) = motivo {
                self.bloquear_campo(&c.nombre, m.to_string());
            }
        }

        // Índice estructural.
        let ruta_cdx = self.tabla.diagnostico().ruta_cdx.clone();
        if cab.tiene_cdx() && ruta_cdx.is_none() {
            todo.push("la cabecera indica CDX pero no se encontró el archivo".into());
        }
        if ruta_cdx.is_some() {
            match Indice::abrir(&self.tabla) {
                Err(e) => todo.push(format!("no se pudo leer el índice: {e}")),
                Ok(None) => {}
                Ok(Some(indice)) => {
                    for t in indice.tags() {
                        match &t.expresion {
                            Err(e) => todo.push(format!(
                                "la expresión del tag {} no se entiende ({e}); no se sabe qué campos usa",
                                t.nombre()
                            )),
                            Ok(x) => {
                                for campo in x.campos_usados(&cab) {
                                    self.bloquear_campo(
                                        campo,
                                        format!("lo usa el tag {} ({})", t.nombre(), x.texto()),
                                    );
                                }
                            }
                        }
                        match &t.filtro {
                            None => {}
                            Some(Err(e)) => todo.push(format!(
                                "el filtro FOR del tag {} no se entiende ({e})",
                                t.nombre()
                            )),
                            Some(Ok(f)) => {
                                for campo in f.campos_usados(&cab) {
                                    self.bloquear_campo(
                                        campo,
                                        format!(
                                            "lo usa el filtro del tag {} ({})",
                                            t.nombre(),
                                            f.texto()
                                        ),
                                    );
                                }
                                if f.texto().to_ascii_uppercase().contains("DELETED") {
                                    bajas.push(format!(
                                        "el filtro del tag {} depende de DELETED() ({})",
                                        t.nombre(),
                                        f.texto()
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        // Contenedor de base de datos.
        if cab.pertenece_a_dbc() || cab.dbc.is_some() {
            match Dbc::de_tabla(&self.tabla) {
                Err(e) => todo.push(format!(
                    "la tabla pertenece a un DBC que no se pudo leer: {e}"
                )),
                Ok(None) => todo.push("la cabecera indica DBC pero no trae su ruta".into()),
                Ok(Some(dbc)) => self.bloqueos_dbc(&dbc, &mut todo, &mut bajas),
            }
        }

        if !todo.is_empty() {
            let m = todo.join("; ");
            self.bloqueo_cambios = Some(m.clone());
            bajas.insert(0, m);
        }
        let mut vistos = HashSet::new();
        bajas.retain(|m| vistos.insert(m.clone()));
        if !bajas.is_empty() {
            self.bloqueo_bajas = Some(bajas.join("; "));
        }
    }

    fn bloqueos_dbc(&mut self, dbc: &Dbc, todo: &mut Vec<String>, bajas: &mut Vec<String>) {
        let archivo = self
            .tabla
            .ruta()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(t) = dbc.tabla_por_archivo(&archivo) else {
            todo.push(format!(
                "la tabla dice pertenecer a {} pero el DBC no la tiene",
                dbc.ruta().display()
            ));
            return;
        };
        let mut cambios = Vec::new();
        for (id, _) in &t.propiedades {
            match *id {
                propiedad::TRIGGER_UPDATE => {
                    let m = format!(
                        "el DBC tiene trigger de update ({}) que VFP ejecutaría y el motor no",
                        t.texto(*id).unwrap_or_default()
                    );
                    cambios.push(m.clone());
                    // RECALL también cuenta como modificación del registro.
                    bajas.push(m);
                }
                propiedad::TRIGGER_DELETE => bajas.push(format!(
                    "el DBC tiene trigger de delete ({}) que VFP ejecutaría y el motor no",
                    t.texto(*id).unwrap_or_default()
                )),
                propiedad::REGLA => cambios.push(format!(
                    "el DBC tiene regla de registro ({})",
                    t.texto(*id).unwrap_or_default()
                )),
                id if PROPIEDADES_TABLA_INOCUAS.contains(&id) => {}
                id => todo.push(format!("propiedad {id} del DBC desconocida en la tabla")),
            }
        }
        todo.extend(cambios.iter().cloned());
        for campo in dbc.campos(t) {
            for (id, _) in &campo.propiedades {
                match *id {
                    propiedad::REGLA => self.bloquear_campo(
                        &campo.nombre,
                        format!(
                            "regla de validación en el DBC ({})",
                            campo.texto(*id).unwrap_or_default()
                        ),
                    ),
                    id if PROPIEDADES_CAMPO_INOCUAS.contains(&id) => {}
                    id => self.bloquear_campo(
                        &campo.nombre,
                        format!("propiedad {id} del DBC desconocida en el campo"),
                    ),
                }
            }
        }
    }

    fn bloquear_campo(&mut self, campo: &str, motivo: String) {
        let clave = campo.to_ascii_uppercase();
        self.bloqueo_campos
            .entry(clave)
            .and_modify(|m| {
                if !m.contains(&motivo) {
                    m.push_str("; ");
                    m.push_str(&motivo);
                }
            })
            .or_insert(motivo);
    }

    fn no_permitida(&self, motivo: String) -> Error {
        Error::EscrituraNoPermitida {
            tabla: self.tabla.ruta().to_path_buf(),
            motivo,
        }
    }

    /// Cambia campos de un registro (`REPLACE`).
    ///
    /// Si se pasa `esperado`, el registro actual debe tener sus mismos valores
    /// y estado de borrado; si no, [`Error::RegistroCambio`].
    pub fn cambiar(
        &mut self,
        numero: u32,
        campos: &[(&str, Valor)],
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        if let Some(m) = &self.bloqueo_cambios {
            return Err(self.no_permitida(m.clone()));
        }
        if campos.is_empty() {
            return Err(Error::BusquedaInvalida(
                "no se indicó ningún campo a cambiar".into(),
            ));
        }
        let (antes_crudo, antes) = self.leer(numero, esperado)?;
        let cab = self.tabla.cabecera();
        let codepage: Codepage = self.tabla.codepage();
        let mut nuevo = antes_crudo.clone();
        let mut vistos = HashSet::new();
        for (nombre, valor) in campos {
            let clave = nombre.to_ascii_uppercase();
            if !vistos.insert(clave.clone()) {
                return Err(Error::BusquedaInvalida(format!(
                    "el campo {clave} está repetido"
                )));
            }
            let campo = cab
                .campos
                .iter()
                .find(|c| c.nombre == clave && !c.es_sistema())
                .ok_or_else(|| Error::BusquedaInvalida(format!("no existe el campo {clave}")))?;
            if let Some(m) = self.bloqueo_campos.get(&clave) {
                return Err(self.no_permitida(format!("el campo {clave} no se puede cambiar: {m}")));
            }
            let cod = codificar(campo, valor, codepage).map_err(|motivo| Error::ValorNoValido {
                campo: clave.clone(),
                motivo,
            })?;
            // Con NULL, VFP deja el contenido del campo como estaba.
            if !cod.nulo {
                nuevo[campo.desplazamiento..campo.desplazamiento + campo.longitud]
                    .copy_from_slice(&cod.bytes);
            }
            match (campo.bit_nulo, cab.indice_nullflags) {
                (Some(bit), Some(i)) => {
                    let nf = &cab.campos[i];
                    let byte = nf.desplazamiento + bit / 8;
                    if byte >= nf.desplazamiento + nf.longitud {
                        return Err(self.no_permitida(format!(
                            "el bit NULL de {clave} queda fuera de _NullFlags"
                        )));
                    }
                    if cod.nulo {
                        nuevo[byte] |= 1 << (bit % 8);
                    } else {
                        nuevo[byte] &= !(1 << (bit % 8));
                    }
                }
                _ if cod.nulo => {
                    return Err(Error::ValorNoValido {
                        campo: clave,
                        motivo: "la tabla no tiene _NullFlags".into(),
                    })
                }
                _ => {}
            }
        }
        self.terminar(numero, antes_crudo, antes, nuevo, ejecucion)
    }

    /// Baja lógica (`DELETE`). Si ya estaba borrado no escribe nada.
    pub fn borrar(
        &mut self,
        numero: u32,
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        self.marcar(numero, BANDERA_BORRADO, esperado, ejecucion)
    }

    /// Recuperación (`RECALL`). Si no estaba borrado no escribe nada.
    pub fn recuperar(
        &mut self,
        numero: u32,
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        self.marcar(numero, BANDERA_ACTIVO, esperado, ejecucion)
    }

    fn marcar(
        &mut self,
        numero: u32,
        bandera: u8,
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        if let Some(m) = &self.bloqueo_bajas {
            return Err(self.no_permitida(m.clone()));
        }
        let (antes_crudo, antes) = self.leer(numero, esperado)?;
        let mut nuevo = antes_crudo.clone();
        let borrado = antes_crudo[0] == BANDERA_BORRADO;
        let cambia = if bandera == BANDERA_BORRADO {
            !borrado
        } else {
            borrado
        };
        if cambia {
            nuevo[0] = bandera;
        }
        self.terminar(numero, antes_crudo, antes, nuevo, ejecucion)
    }

    /// Lee el registro y comprueba lo esperado.
    fn leer(&mut self, numero: u32, esperado: Option<&Registro>) -> Resultado<(Vec<u8>, Registro)> {
        self.tabla.refrescar()?;
        let crudo = self.leer_crudo(numero)?;
        let antes = self.tabla.decodificar(numero, &crudo)?;
        if let Some(e) = esperado {
            if let Some(motivo) = diferencia(e, &antes) {
                return Err(Error::RegistroCambio {
                    tabla: self.tabla.ruta().to_path_buf(),
                    numero,
                    motivo,
                });
            }
        }
        Ok((crudo, antes))
    }

    fn leer_crudo(&self, numero: u32) -> Resultado<Vec<u8>> {
        let mut v = self.tabla.crudos(&[numero])?;
        Ok(v.pop().map(|(_, b)| b).unwrap_or_default())
    }

    fn terminar(
        &mut self,
        numero: u32,
        antes_crudo: Vec<u8>,
        antes: Registro,
        nuevo: Vec<u8>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        let despues = self.tabla.decodificar(numero, &nuevo)?;
        let hay_cambio = nuevo != antes_crudo;
        if ejecucion == Ejecucion::Simular || !hay_cambio {
            return Ok(Cambio {
                numero,
                antes,
                despues,
                escrito: false,
            });
        }
        // Última comprobación justo antes de escribir: los bytes no cambiaron
        // desde que se leyeron.
        if self.leer_crudo(numero)? != antes_crudo {
            return Err(Error::RegistroCambio {
                tabla: self.tabla.ruta().to_path_buf(),
                numero,
                motivo: "otro proceso escribió el registro mientras se preparaba el cambio".into(),
            });
        }
        self.archivo
            .escribir_en(self.tabla.offset(numero), &nuevo)?;
        self.archivo.sincronizar()?;
        self.actualizar_fecha(Local::now().date_naive())?;
        self.tabla.refrescar()?;
        Ok(Cambio {
            numero,
            antes,
            despues,
            escrito: true,
        })
    }

    /// Fecha de última actualización de la cabecera, como VFP: año % 100.
    fn actualizar_fecha(&self, hoy: NaiveDate) -> Resultado<()> {
        let nueva = [(hoy.year() % 100) as u8, hoy.month() as u8, hoy.day() as u8];
        let mut actual = [0u8; 3];
        self.archivo.leer_exacto(1, &mut actual)?;
        if actual != nueva {
            self.archivo.escribir_en(1, &nueva)?;
            self.archivo.sincronizar()?;
        }
        Ok(())
    }
}

/// Primera diferencia entre lo esperado y lo leído, si la hay.
fn diferencia(esperado: &Registro, actual: &Registro) -> Option<String> {
    if esperado.borrado != actual.borrado {
        return Some(format!(
            "se esperaba {}borrado y está {}borrado",
            if esperado.borrado { "" } else { "no " },
            if actual.borrado { "" } else { "no " }
        ));
    }
    for (nombre, v) in esperado.pares() {
        match actual.valor(nombre) {
            Some(a) if a == v => {}
            Some(a) => return Some(format!("{nombre}: se esperaba {v:?} y hay {a:?}")),
            None => return Some(format!("el campo {nombre} ya no existe")),
        }
    }
    None
}
