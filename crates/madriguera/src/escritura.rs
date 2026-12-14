//! Escritura en tablas de pruebas (fases 5a a 6).
//!
//! - **cambios** de campos sin regla en el DBC, incluidos los memos `M` (fase
//!   5b) y los campos indexados (fase 5c): el CDX se actualiza como VFP, ver
//!   `cdx/escritura.rs`;
//! - **baja lógica** (`DELETE`) y **recuperación** (`RECALL`);
//! - **altas** (`INSERT`, fase 5c): campos en blanco como VFP, autoincrementales
//!   y la clave en todos los tags. Ver [`Escritor::agregar`].
//!
//! Los tags descendentes, `FOR` y `UNIQUE` se mantienen como VFP (fase 12,
//! `docs/LECCIONES.md`, 30). Todo lo demás se rechaza con
//! [`Error::EscrituraNoPermitida`] antes de escribir: campos de tags `UNIQUE`
//! con filtro `FOR`, campos general y blob, tablas cuyo DBC tiene triggers o reglas que VFP ejecutaría y el motor
//! no. Un cambio de clave se rechaza también si la clave vieja no está en su
//! tag (el índice no corresponde a los datos) o si un tag candidato quedaría
//! con claves repetidas.
//!
//! Orden de escritura de un cambio (ver `docs/LECCIONES.md`, 17): los memos,
//! `fsync`, el registro, `fsync`, las páginas nuevas del CDX, `fsync`, las que
//! cambian, `fsync`, la fecha de la cabecera, `fsync`. Un cambio no toca el
//! contador de registros ni el `0x1A` final; un alta sí.
//!
//! Memos, como VFP: un memo vacío deja el puntero a 0; si el texto nuevo cabe
//! en los bloques que ya ocupa el viejo, se sobrescribe en el sitio (solo
//! cabecera y datos: los restos del viejo se quedan); si no, se
//! añade al final del FPT (datos, `fsync`, siguiente bloque libre de la
//! cabecera, `fsync`) y el registro apunta al bloque nuevo.
//!
//! Concurrencia (fase 6): cada escritura toma los bloqueos que tomaría VFP 9
//! ([`crate::bloqueo`]) y relee bajo ellos lo que va a cambiar.
//!
//! Solo se abre desde una fuente en modo escritura
//! ([`crate::fuentes::Fuente::abrir_escritura`]), que a su vez exige ser copia
//! de pruebas de otra.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Datelike, Local, NaiveDate};

use crate::auditoria::Auditoria;
use crate::bloqueo::{self, Bloqueos, Pedido};
use crate::cdx::escritura::{EditorCdx, TagEditable};
use crate::codepage::Codepage;
use crate::dbc::{propiedad, Dbc};
use crate::dbf::codificar::{codificar, datos_memo};
use crate::dbf::{
    Cabecera, OpcionesApertura, Registro, Tabla, TipoCampo, Valor, BANDERA_ACTIVO, BANDERA_BORRADO,
    MARCA_EOF,
};
use crate::error::{Error, Resultado};
use crate::es::{ArchivoEscritura, Origen};
use crate::expr::{Contexto, Expresion};
use crate::indice::{Indice, TagIndice};
use crate::memo::{bloque_fpt, bloques_fpt, FormatoMemo, CABECERA_FPT, TIPO_FPT_TEXTO};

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
    /// Registros hijos dados de baja por el trigger de integridad referencial
    /// del DBC (en una simulación, los que se darían de baja).
    pub cascada: Vec<BajaEnCascada>,
}

/// Un registro hijo dado de baja en cascada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BajaEnCascada {
    /// Nombre de la tabla en el DBC.
    pub tabla: String,
    pub numero: u32,
}

/// Resultado de un alta: el registro tal como queda.
#[derive(Debug, Clone)]
pub struct Alta {
    pub numero: u32,
    pub registro: Registro,
    /// Si se escribió en el archivo. `false` al simular.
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

/// Qué hacer con un NULL ([`Valor::Nulo`]) en un campo que no lo admite, al
/// adaptar un valor con [`Escritor::adaptar`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TratoNulo {
    /// Se queda como NULL, y la escritura lo rechaza.
    Estricto,
    /// El campo en blanco (como `BLANK` en VFP). Para quien no distingue
    /// NULL de vacío: `None` en Python, `null` en JSON.
    OBlanco,
}

/// Propiedades del DBC que no afectan a la escritura.
const PROPIEDADES_TABLA_INOCUAS: &[u8] = &[
    propiedad::RUTA,
    propiedad::MARCA_TABLA,
    propiedad::COMENTARIO,
    propiedad::TEXTO_REGLA,
    propiedad::VALOR_POR_OMISION,
    propiedad::CLAVE_PRIMARIA,
];
const PROPIEDADES_CAMPO_INOCUAS: &[u8] = &[
    propiedad::COMENTARIO,
    propiedad::TEXTO_REGLA,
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
    /// Motivo por el que no se puede dar de baja (`DELETE`), con los de
    /// `bloqueo_bajas`: el trigger de delete del DBC.
    bloqueo_borrar: Option<String>,
    /// Motivo por el que no se puede recuperar (`RECALL`), con los de
    /// `bloqueo_bajas`: VFP dispara el trigger de insert (lección 26).
    bloqueo_recall: Option<String>,
    /// Hijas que el trigger RI de borrado da de baja en cascada, con su
    /// archivo.
    cascada_bajas: Vec<(crate::ri::Cascada, std::path::PathBuf)>,
    /// Hijas a las que el trigger RI de update propaga la clave nueva, con
    /// su archivo.
    cascada_cambios: Vec<(crate::ri::Cascada, std::path::PathBuf)>,
    /// Opciones con las que se abrió, para abrir las hijas igual.
    opciones: OpcionesApertura,
    /// Motivos del DBC que bloquean los cambios de campos pero no las altas
    /// (trigger de update).
    bloqueo_cambios_dbc: Vec<String>,
    /// Motivo por el que no se pueden añadir registros.
    bloqueo_altas: Option<String>,
    /// Campo (en mayúsculas) que un alta debe dar, y por qué.
    obligatorios_alta: BTreeMap<String, String>,
    /// Campo (en mayúsculas) → motivo por el que no se puede cambiar.
    bloqueo_campos: BTreeMap<String, String>,
    /// FPT abierto para escribir, si la tabla tiene memos escribibles.
    memo: Option<Arc<ArchivoEscritura>>,
    /// Por qué no se pueden escribir los memos de la tabla, si es el caso.
    motivo_memo: Option<String>,
    /// CDX abierto para escribir y tags que el motor mantiene.
    cdx: Option<CdxEscribible>,
    /// Cuánto esperar a que otro suelte un bloqueo antes de rendirse.
    espera_bloqueo: Duration,
    /// Auditoría de la fuente (`auditoria` en la configuración) y nombre
    /// `fuente.tabla` con el que se anota: el escritor anota él mismo cada
    /// escritura hecha, sin que la superficie pueda saltárselo.
    auditoria: Option<(Auditoria, String)>,
    /// Quién escribe, para la auditoría (el cliente del servidor).
    cliente: Option<String>,
}

/// Opción de tag candidato (`INDEX ON … CANDIDATE`): claves sin repetir.
const OPCION_CANDIDATO: u8 = 0x04;

struct CdxEscribible {
    archivo: Arc<ArchivoEscritura>,
    /// En orden de creación (posición de su cabecera en el CDX), que es en el
    /// que VFP los actualiza: de él depende qué páginas nuevas recibe cada uno.
    tags: Vec<TagMantenido>,
}

struct TagMantenido {
    tag: TagEditable,
    cabecera: u64,
    opciones: u8,
    nulos: bool,
    expresion: Expresion,
    candidato: bool,
    /// `UNIQUE`: una entrada por clave (lección 30).
    unico: bool,
    /// Filtro `FOR`: el registro solo está en el tag si lo cumple.
    filtro: Option<Expresion>,
}

impl TagMantenido {
    /// Clave del registro en el tag, o `None` si no cumple el filtro.
    fn clave(&self, cabecera: &Cabecera, registro: &[u8]) -> Result<Option<Vec<u8>>, String> {
        let ctx = Contexto { cabecera, registro };
        if let Some(f) = &self.filtro {
            if !f.cumple(&ctx)? {
                return Ok(None);
            }
        }
        self.expresion
            .clave(&ctx, self.tag.longitud_clave, self.nulos)
            .map(Some)
    }
}

/// Cambio de clave en un tag: (tag, clave vieja, clave nueva). `None`: el
/// registro no está (o no estará) en el tag por su filtro `FOR`.
struct CambioClave {
    tag: usize,
    vieja: Option<Vec<u8>>,
    nueva: Option<Vec<u8>>,
}

/// Un memo que hay que escribir antes que el registro.
struct MemoPendiente {
    /// Índice del campo en la cabecera.
    campo: usize,
    /// Datos del memo; vacío deja el puntero a 0.
    datos: Vec<u8>,
}

impl std::fmt::Debug for Escritor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Escritor")
            .field("tabla", &self.tabla.ruta())
            .field("bloqueo_cambios", &self.bloqueo_cambios)
            .field("bloqueo_bajas", &self.bloqueo_bajas)
            .field("bloqueo_borrar", &self.bloqueo_borrar)
            .field("bloqueo_altas", &self.bloqueo_altas)
            .field("bloqueo_campos", &self.bloqueo_campos)
            .finish()
    }
}

/// Veces que se intenta abrir para escribir si el índice cambia mientras se
/// lee (VFP escribiendo a la vez).
const REINTENTOS_APERTURA: u32 = 5;

impl Escritor {
    /// Abre la tabla en lectura y escritura y calcula qué se puede escribir.
    /// Solo lo usa [`crate::fuentes::Fuente::abrir_escritura`].
    ///
    /// Si otro proceso (VFP) cambia el índice mientras se lee para calcularlo,
    /// se vuelve a abrir: aún no se ha escrito nada. Si sigue cambiando, da
    /// [`Error::ArchivoCambio`], para que quien llama pueda reintentar, en vez
    /// de dar la tabla por no escribible.
    pub(crate) fn abrir(ruta: &std::path::Path, opciones: OpcionesApertura) -> Resultado<Self> {
        let mut intento = 1;
        loop {
            match Self::abrir_una_vez(ruta, opciones.clone()) {
                Err(Error::ArchivoCambio { .. }) if intento < REINTENTOS_APERTURA => {
                    std::thread::sleep(std::time::Duration::from_millis(50 * intento as u64));
                    intento += 1;
                }
                r => return r,
            }
        }
    }

    fn abrir_una_vez(ruta: &std::path::Path, opciones: OpcionesApertura) -> Resultado<Self> {
        let archivo = Arc::new(ArchivoEscritura::abrir(ruta)?);
        let origen: Arc<dyn Origen> = Arc::clone(&archivo) as Arc<dyn Origen>;
        let tabla = Tabla::abrir_sobre(origen, opciones.clone())?;
        let (memo, motivo_memo) = abrir_memo(&tabla);
        let mut e = Self {
            archivo,
            tabla,
            bloqueo_cambios: None,
            bloqueo_bajas: None,
            bloqueo_borrar: None,
            bloqueo_recall: None,
            cascada_bajas: Vec::new(),
            cascada_cambios: Vec::new(),
            opciones: opciones.clone(),
            bloqueo_cambios_dbc: Vec::new(),
            bloqueo_altas: None,
            obligatorios_alta: BTreeMap::new(),
            bloqueo_campos: BTreeMap::new(),
            memo,
            motivo_memo,
            cdx: None,
            espera_bloqueo: bloqueo::ESPERA_POR_OMISION,
            auditoria: None,
            cliente: None,
        };
        e.calcular_bloqueos()?;
        Ok(e)
    }

    pub fn tabla(&self) -> &Tabla {
        &self.tabla
    }

    /// Limita lo que se puede escribir a las operaciones `permitidas` de la
    /// fuente (`permisos` en la configuración). Lo no permitido queda como
    /// un bloqueo más, que se rechaza antes de bloquear nada y que
    /// `escribible` muestra. Las cascadas del RI hacia tablas sin el permiso
    /// correspondiente (`hija_permitida`, por la ruta de la hija) también se
    /// bloquean: una escritura nunca toca una tabla que no esté en la lista.
    pub(crate) fn restringir(
        &mut self,
        fuente: &str,
        permitidas: &[crate::fuentes::Operacion],
        hija_permitida: impl Fn(&std::path::Path, crate::fuentes::Operacion) -> bool,
    ) {
        use crate::fuentes::Operacion;
        fn sumar(bloqueo: &mut Option<String>, motivo: String) {
            *bloqueo = Some(match bloqueo.take() {
                Some(m) => format!("{motivo}; {m}"),
                None => motivo,
            });
        }
        let no = |op: Operacion| {
            format!(
                "la fuente {fuente} no permite {} en esta tabla (permisos)",
                op.nombre()
            )
        };
        if !permitidas.contains(&Operacion::Agregar) {
            sumar(&mut self.bloqueo_altas, no(Operacion::Agregar));
        }
        if !permitidas.contains(&Operacion::Cambiar) {
            sumar(&mut self.bloqueo_cambios, no(Operacion::Cambiar));
        }
        if !permitidas.contains(&Operacion::Borrar) {
            sumar(&mut self.bloqueo_borrar, no(Operacion::Borrar));
        }
        if !permitidas.contains(&Operacion::Recuperar) {
            sumar(&mut self.bloqueo_recall, no(Operacion::Recuperar));
        }
        for (c, ruta) in &self.cascada_bajas {
            if !hija_permitida(ruta, Operacion::Borrar) {
                sumar(
                    &mut self.bloqueo_borrar,
                    format!(
                        "el RI daría de baja en cascada en {}, que la fuente {fuente} no \
                         permite borrar",
                        c.hija
                    ),
                );
            }
        }
        // Una cascada de update solo se dispara al cambiar la clave: se
        // bloquean los campos de la clave del padre.
        let campos: Vec<String> = self
            .tabla
            .esquema()
            .campos()
            .iter()
            .map(|c| c.nombre.to_ascii_uppercase())
            .collect();
        for (c, ruta) in &self.cascada_cambios {
            if hija_permitida(ruta, Operacion::Cambiar) {
                continue;
            }
            let expr = c.expr_padre.to_ascii_uppercase();
            let mut en_clave: Vec<&String> = expr
                .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
                .filter_map(|p| campos.iter().find(|c| *c == p))
                .collect();
            en_clave.dedup();
            if en_clave.is_empty() {
                sumar(
                    &mut self.bloqueo_cambios,
                    format!(
                        "el RI propagaría la clave a {}, que la fuente {fuente} no permite \
                         cambiar",
                        c.hija
                    ),
                );
            }
            for campo in en_clave {
                self.bloqueo_campos.entry(campo.clone()).or_insert_with(|| {
                    format!(
                        "el RI propagaría el cambio a {}, que la fuente {fuente} no permite \
                         cambiar",
                        c.hija
                    )
                });
            }
        }
    }

    /// Anota en `auditoria`, como `nombre`, cada escritura hecha por este
    /// escritor.
    pub(crate) fn auditar_en(&mut self, auditoria: Auditoria, nombre: String) {
        self.auditoria = Some((auditoria, nombre));
    }

    /// Si el propio escritor anota sus escrituras (la fuente declara
    /// `auditoria`). Las superficies no anotan otra vez en ese caso.
    pub fn audita(&self) -> Option<&std::path::Path> {
        self.auditoria.as_ref().map(|(a, _)| a.ruta())
    }

    /// Quién escribe, para la auditoría de la fuente.
    pub fn identificar_cliente(&mut self, cliente: impl Into<String>) {
        self.cliente = Some(cliente.into());
    }

    fn anotar(
        &self,
        informe: impl FnOnce(&str) -> serde_json::Value,
        escrito: bool,
    ) -> Resultado<()> {
        if let (true, Some((a, nombre))) = (escrito, &self.auditoria) {
            a.anotar(&informe(nombre), self.cliente.as_deref())?;
        }
        Ok(())
    }

    /// Cuánto esperar a que FoxPro (u otro proceso) suelte un bloqueo antes
    /// de devolver [`Error::Bloqueado`]. Por omisión,
    /// [`bloqueo::ESPERA_POR_OMISION`].
    pub fn esperar_bloqueos(&mut self, espera: Duration) {
        self.espera_bloqueo = espera;
    }

    /// Bloqueos de VFP para escribir el registro `numero` (o la cabecera, con
    /// `None`), más el índice y los memos si hacen falta. Ver
    /// [`crate::bloqueo`].
    fn bloquear(&self, numero: Option<u32>, indice: bool, memos: bool) -> Resultado<Bloqueos> {
        let mut pedidos = vec![match numero {
            Some(n) => Pedido {
                archivo: Arc::clone(&self.archivo),
                byte: bloqueo::byte_registro(n),
                que: format!("el registro {n}"),
            },
            None => Pedido {
                archivo: Arc::clone(&self.archivo),
                byte: bloqueo::BYTE_CABECERA,
                que: "la cabecera de la tabla".into(),
            },
        }];
        if let (true, Some(cdx)) = (indice, &self.cdx) {
            pedidos.push(Pedido {
                archivo: Arc::clone(&cdx.archivo),
                byte: bloqueo::BYTE_INDICE,
                que: "el índice".into(),
            });
        }
        if let (true, Some(fpt)) = (memos, &self.memo) {
            pedidos.push(Pedido {
                archivo: Arc::clone(fpt),
                byte: bloqueo::BYTE_MEMO,
                que: "el archivo memo".into(),
            });
        }
        let b = bloqueo::tomar(&pedidos, self.espera_bloqueo)?;
        for p in &pedidos {
            p.archivo.asegurar_tamano()?;
        }
        Ok(b)
    }

    /// Con el índice bloqueado: comprueba que las cabeceras de los tags siguen
    /// como al abrir. Si otro reconstruyó el índice (`REINDEX`), las páginas
    /// ya no son las que el motor conoce.
    fn comprobar_tags(&self) -> Resultado<()> {
        let Some(cdx) = &self.cdx else {
            return Ok(());
        };
        for t in &cdx.tags {
            let mut c = [0u8; 16];
            cdx.archivo.leer_exacto(t.cabecera, &mut c)?;
            let raiz = u64::from(u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
            let kl = usize::from(u16::from_le_bytes([c[12], c[13]]));
            if raiz != t.tag.raiz || kl != t.tag.longitud_clave || c[14] != t.opciones {
                return Err(Error::IndiceInvalido {
                    ruta: cdx.archivo.ruta().to_path_buf(),
                    motivo: format!(
                        "el tag {} cambió desde que se abrió la tabla (¿REINDEX?); volver a abrirla",
                        t.tag.nombre
                    ),
                });
            }
        }
        Ok(())
    }

    /// Por qué no se puede cambiar ningún campo, si es el caso.
    pub fn bloqueo_cambios(&self) -> Option<&str> {
        self.bloqueo_cambios.as_deref()
    }

    /// Por qué no se puede dar de baja un registro (`DELETE`), si no se
    /// puede.
    pub fn bloqueo_bajas(&self) -> Option<&str> {
        self.bloqueo_borrar.as_deref()
    }

    /// Por qué no se puede recuperar un registro (`RECALL`), si no se puede.
    pub fn bloqueo_recuperar(&self) -> Option<&str> {
        self.bloqueo_recall.as_deref()
    }

    /// Hijas que da de baja en cascada el trigger de integridad referencial
    /// al dar de baja un registro.
    pub fn cascada_bajas(&self) -> impl Iterator<Item = &crate::ri::Cascada> {
        self.cascada_bajas.iter().map(|(c, _)| c)
    }

    /// Hijas a las que el trigger de integridad referencial propaga la clave
    /// al cambiarla en un registro.
    pub fn cascada_cambios(&self) -> impl Iterator<Item = &crate::ri::Cascada> {
        self.cascada_cambios.iter().map(|(c, _)| c)
    }

    /// Por qué no se pueden añadir registros, si es el caso.
    pub fn bloqueo_altas(&self) -> Option<&str> {
        self.bloqueo_altas.as_deref()
    }

    /// Campos que un alta tiene que dar (su valor por omisión del DBC no lo
    /// calcula el motor) y por qué.
    pub fn obligatorios_alta(&self) -> &BTreeMap<String, String> {
        &self.obligatorios_alta
    }

    /// Campos que no se pueden cambiar y por qué.
    pub fn campos_bloqueados(&self) -> &BTreeMap<String, String> {
        &self.bloqueo_campos
    }

    /// Convierte un valor «suelto» (texto de un formulario, número de JSON,
    /// `float` de Python...) al que pide el tipo del campo:
    ///
    /// - un texto en un campo numérico, fecha, fecha y hora o lógico se
    ///   interpreta como [`crate::indice::valor_desde_texto`]; vacío, en
    ///   blanco;
    /// - un doble en un campo `N`, `F` o `Y` pasa a decimal por su forma más
    ///   corta (`0.1`, no `0.1000000000000000055…`);
    /// - una fecha y hora a medianoche, en un campo fecha, pasa a fecha;
    /// - NULL en un campo que no lo admite, según `nulo`.
    ///
    /// Lo demás se deja como está: si no cabe o no corresponde, lo rechaza la
    /// escritura con [`Error::ValorNoValido`].
    pub fn adaptar(&self, campo: &str, valor: Valor, nulo: TratoNulo) -> Resultado<Valor> {
        use TipoCampo::*;
        let def = self.campo(campo)?;
        let no_valido = |motivo: String| Error::ValorNoValido {
            campo: def.nombre.clone(),
            motivo,
        };
        Ok(match (def.tipo, valor) {
            (_, Valor::Nulo) if !def.admite_nulo() && nulo == TratoNulo::OBlanco => Valor::Vacio,
            (
                Numerico | Flotante | Entero | Doble | Moneda | Fecha | FechaHora | Logico,
                Valor::Texto(t),
            ) if t.trim().is_empty() => Valor::Vacio,
            (Numerico | Flotante | Entero | Doble | Moneda, Valor::Texto(t)) => {
                crate::indice::valor_desde_texto(crate::expr::Tipo::Numerico, &t)
                    .map_err(|_| no_valido(format!("{t:?} no es un número")))?
            }
            (Fecha, Valor::Texto(t)) => {
                crate::indice::valor_desde_texto(crate::expr::Tipo::Fecha, &t)
                    .map_err(|_| no_valido(format!("{t:?} no es una fecha AAAA-MM-DD")))?
            }
            (FechaHora, Valor::Texto(t)) => {
                crate::indice::valor_desde_texto(crate::expr::Tipo::FechaHora, &t)
                    .or_else(|_| crate::indice::valor_desde_texto(crate::expr::Tipo::Fecha, &t))
                    .map_err(|_| {
                        no_valido(format!(
                            "{t:?} no es una fecha y hora AAAA-MM-DDTHH:MM:SS ni una fecha"
                        ))
                    })?
            }
            (Logico, Valor::Texto(t)) => {
                crate::indice::valor_desde_texto(crate::expr::Tipo::Logico, &t)
                    .map_err(|_| no_valido(format!("{t:?} no es un lógico (T o F)")))?
            }
            (Numerico | Flotante | Moneda, Valor::Doble(f)) => {
                if !f.is_finite() {
                    return Err(no_valido(format!("{f} no es un número finito")));
                }
                Valor::Numero(
                    f.to_string()
                        .parse::<rust_decimal::Decimal>()
                        .map_err(|_| no_valido(format!("{f} no cabe en un decimal")))?,
                )
            }
            (Fecha, Valor::FechaHora(fh)) if fh.time() == chrono::NaiveTime::MIN => {
                Valor::Fecha(fh.date())
            }
            (_, v) => v,
        })
    }

    /// Comprueba que el registro `numero` tiene ahora esos valores (los
    /// mismos bytes que escribiría VFP con ellos; NULL solo coincide con NULL)
    /// y lo devuelve entero, para pasarlo como `esperado` a [`Self::cambiar`],
    /// [`Self::borrar`] o [`Self::recuperar`]: así se vuelve a comprobar bajo
    /// los bloqueos que nadie lo tocó entretanto. Si no coincide,
    /// [`Error::RegistroCambio`].
    pub fn coincide(&mut self, numero: u32, campos: &[(&str, Valor)]) -> Resultado<Registro> {
        self.tabla.refrescar()?;
        let crudo = self.leer_crudo(numero)?;
        let registro = self.tabla.decodificar(numero, &crudo)?;
        let cab = self.tabla.cabecera();
        let codepage = self.tabla.codepage();
        for (nombre, valor) in campos {
            let campo = self.campo(nombre)?;
            let clave = campo.nombre.clone();
            let no_valido = |motivo| Error::ValorNoValido {
                campo: clave.clone(),
                motivo,
            };
            let es_nulo = match (campo.bit_nulo, cab.indice_nullflags) {
                (Some(bit), Some(i)) => {
                    let byte = cab.campos[i].desplazamiento + bit / 8;
                    crudo.get(byte).is_some_and(|b| b & (1 << (bit % 8)) != 0)
                }
                _ => false,
            };
            let igual = if matches!(valor, Valor::Nulo) || es_nulo {
                matches!(valor, Valor::Nulo) && es_nulo
            } else if campo.tipo.usa_memo() {
                let datos = datos_memo(campo, valor, codepage).map_err(no_valido)?;
                let actual = self.tabla.memo_crudo(&crudo, &clave)?.unwrap_or_default();
                datos == actual
            } else {
                let cod = codificar(campo, valor, codepage).map_err(no_valido)?;
                cod.bytes[..] == crudo[campo.desplazamiento..campo.desplazamiento + campo.longitud]
            };
            if !igual {
                let actual = registro.valor(&clave).unwrap_or(&Valor::Nulo);
                return Err(Error::RegistroCambio {
                    tabla: self.tabla.ruta().to_path_buf(),
                    numero,
                    motivo: format!("{clave}: se esperaba {valor:?} y hay {actual:?}"),
                });
            }
        }
        Ok(registro)
    }

    /// Campo de usuario (no de sistema) por nombre, sin distinguir mayúsculas.
    fn campo(&self, nombre: &str) -> Resultado<&crate::dbf::Campo> {
        self.tabla
            .cabecera()
            .campos
            .iter()
            .find(|c| c.nombre.eq_ignore_ascii_case(nombre) && !c.es_sistema())
            .ok_or_else(|| {
                Error::BusquedaInvalida(format!(
                    "no existe el campo {}",
                    nombre.to_ascii_uppercase()
                ))
            })
    }

    fn calcular_bloqueos(&mut self) -> Resultado<()> {
        let mut todo: Vec<String> = Vec::new();
        let mut bajas: Vec<String> = Vec::new();
        let mut altas: Vec<String> = Vec::new();
        let cab = self.tabla.cabecera().clone();

        // Un alta escribe todos los campos: los que no se dan, en blanco. El
        // blanco de estos tipos aún no se ha comprobado contra VFP.
        for c in cab.campos.iter().filter(|c| !c.es_sistema()) {
            let motivo = if matches!(c.tipo, TipoCampo::General | TipoCampo::Blob) {
                Some("general o blob")
            } else if c.tipo.es_variable() {
                Some("V o Q")
            } else if matches!(c.tipo, TipoCampo::Desconocido(_)) {
                Some("de tipo desconocido")
            } else if c.tipo == TipoCampo::Memo && c.longitud != 4 {
                Some("memo con puntero de 10 dígitos")
            } else if c.es_autoinc() && (c.tipo != TipoCampo::Entero || c.autoinc_paso == 0) {
                Some("autoincremental que no es entero o tiene paso 0")
            } else {
                None
            };
            if let Some(m) = motivo {
                altas.push(format!("el campo {} es {m}", c.nombre));
            }
        }

        for c in &cab.campos {
            if c.es_sistema() {
                continue;
            }
            let motivo = if c.es_autoinc() {
                Some("es autoincremental")
            } else if matches!(c.tipo, TipoCampo::General | TipoCampo::Blob) {
                Some("es general o blob, pendiente de verificar contra VFP")
            } else if c.tipo == TipoCampo::Memo && c.longitud != 4 {
                Some("memo con puntero de 10 dígitos (dBase o FoxPro 2)")
            } else if c.tipo == TipoCampo::Memo && self.motivo_memo.is_some() {
                self.motivo_memo.as_deref()
            } else if c.tipo.es_variable() {
                Some("es V o Q, pendiente de verificar contra VFP")
            } else if matches!(c.tipo, TipoCampo::Desconocido(_)) {
                Some("tipo de campo desconocido")
            } else {
                None
            };
            if let Some(m) = motivo.map(str::to_string) {
                self.bloquear_campo(&c.nombre, m);
            }
        }

        // Índice estructural.
        let ruta_cdx = self.tabla.diagnostico().ruta_cdx.clone();
        if cab.tiene_cdx() && ruta_cdx.is_none() {
            todo.push("la cabecera indica CDX pero no se encontró el archivo".into());
        }
        if ruta_cdx.is_some() {
            match Indice::abrir(&self.tabla) {
                Err(e @ Error::ArchivoCambio { .. }) => return Err(e),
                Err(e) => todo.push(format!("no se pudo leer el índice: {e}")),
                Ok(None) => {}
                Ok(Some(indice)) => {
                    let archivo = ArchivoEscritura::abrir(indice.archivo().ruta());
                    let mut mantenidos = Vec::new();
                    for t in indice.tags() {
                        if let Some(Err(e)) = &t.filtro {
                            todo.push(format!(
                                "el filtro FOR del tag {} no se entiende ({e})",
                                t.nombre()
                            ));
                        }
                        let x = match &t.expresion {
                            Err(e) => {
                                todo.push(format!(
                                    "la expresión del tag {} no se entiende ({e}); no se sabe qué campos usa",
                                    t.nombre()
                                ));
                                continue;
                            }
                            Ok(x) => x,
                        };
                        match (no_mantenible(t), &archivo) {
                            (None, Ok(_)) => mantenidos.push(TagMantenido {
                                tag: TagEditable::from(&t.tag),
                                cabecera: t.tag.offset_cabecera,
                                opciones: t.tag.opciones,
                                nulos: t.tag.admite_nulos(),
                                expresion: x.clone(),
                                candidato: t.tag.opciones & OPCION_CANDIDATO != 0,
                                unico: t.tag.es_unico(),
                                filtro: t.filtro.as_ref().and_then(|f| f.as_ref().ok()).cloned(),
                            }),
                            (motivo, archivo) => {
                                let motivo = motivo.unwrap_or_else(|| match archivo {
                                    Err(e) => format!("no se pudo abrir el CDX para escribir: {e}"),
                                    Ok(_) => unreachable!(),
                                });
                                // Un alta entra en todos los tags.
                                altas.push(format!("el tag {} {motivo}", t.nombre()));
                                for campo in x.campos_usados(&cab) {
                                    self.bloquear_campo(
                                        campo,
                                        format!(
                                            "lo usa el tag {} ({}), que {motivo}",
                                            t.nombre(),
                                            x.texto()
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    mantenidos.sort_by_key(|t| t.cabecera);
                    if let (Ok(archivo), false) = (archivo, mantenidos.is_empty()) {
                        self.cdx = Some(CdxEscribible {
                            archivo: Arc::new(archivo),
                            tags: mantenidos,
                        });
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
                Ok(Some(dbc)) => self.bloqueos_dbc(&dbc, &mut todo, &mut bajas, &mut altas),
            }
        }

        if !todo.is_empty() {
            bajas.insert(0, todo.join("; "));
        }
        let cambios: Vec<String> = todo
            .iter()
            .chain(&self.bloqueo_cambios_dbc)
            .cloned()
            .collect();
        if !cambios.is_empty() {
            self.bloqueo_cambios = Some(cambios.join("; "));
        }
        let mut vistos = HashSet::new();
        bajas.retain(|m| vistos.insert(m.clone()));
        if !bajas.is_empty() {
            self.bloqueo_bajas = Some(bajas.join("; "));
        }
        // DELETE y RECALL suman sus propios motivos a los comunes.
        let unir = |comun: &Option<String>, propio: &Option<String>| match (comun, propio) {
            (Some(a), Some(b)) => Some(format!("{a}; {b}")),
            (a, b) => a.clone().or_else(|| b.clone()),
        };
        self.bloqueo_borrar = unir(&self.bloqueo_bajas, &self.bloqueo_borrar);
        self.bloqueo_recall = unir(&self.bloqueo_bajas, &self.bloqueo_recall);
        if !todo.is_empty() {
            altas.insert(0, todo.join("; "));
        }
        let mut vistos = HashSet::new();
        altas.retain(|m| vistos.insert(m.clone()));
        if !altas.is_empty() {
            self.bloqueo_altas = Some(altas.join("; "));
        }
        Ok(())
    }

    fn bloqueos_dbc(
        &mut self,
        dbc: &Dbc,
        todo: &mut Vec<String>,
        bajas: &mut Vec<String>,
        altas: &mut Vec<String>,
    ) {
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
        let ri = dbc.procedimientos().map(crate::ri::analizar);
        let tabla_dbc = t.nombre.clone();
        for (id, _) in &t.propiedades {
            match *id {
                propiedad::TRIGGER_UPDATE => {
                    let expr = t.texto(*id).unwrap_or_default();
                    match trigger_ri(&expr, "__ri_update_", &tabla_dbc, ri.as_ref(), |r, n| {
                        r.actualizar(n)
                    }) {
                        // Con la clave igual, el trigger no hace nada; si cambia,
                        // `cambiar` la propaga a las hijas (lección 29).
                        Ok(cascadas) => {
                            let carpeta = self.tabla.ruta().parent().map(Path::to_path_buf);
                            for c in cascadas {
                                match dbc.ruta_tabla(&c.hija) {
                                    Ok(r) if r.parent() == carpeta.as_deref() => {
                                        self.cascada_cambios.push((c, r));
                                    }
                                    Ok(r) => self.bloquear_campo(
                                        &c.expr_padre,
                                        format!(
                                            "cambiarlo propaga el valor a {}, que no está en la \
                                             carpeta de la tabla ({})",
                                            c.hija,
                                            r.display()
                                        ),
                                    ),
                                    Err(e) => self.bloquear_campo(
                                        &c.expr_padre,
                                        format!(
                                            "cambiarlo propaga el valor a {}, que no se \
                                             encuentra: {e}",
                                            c.hija
                                        ),
                                    ),
                                }
                            }
                        }
                        Err(motivo) => {
                            let m = format!(
                                "el DBC tiene trigger de update ({expr}) que VFP ejecutaría y \
                                 el motor no{motivo}"
                            );
                            // Ni DELETE ni RECALL lo disparan (lección 26).
                            cambios.push(m);
                        }
                    }
                }
                propiedad::TRIGGER_INSERT => {
                    let m = format!(
                        "el DBC tiene trigger de insert ({}) que VFP ejecutaría y el motor no",
                        t.texto(*id).unwrap_or_default()
                    );
                    // VFP también lo dispara en RECALL (lección 26).
                    self.bloqueo_recall = Some(m.clone());
                    altas.push(m);
                }
                propiedad::TRIGGER_DELETE => {
                    let expr = t.texto(*id).unwrap_or_default();
                    let ri_borrar =
                        trigger_ri(&expr, "__ri_delete_", &tabla_dbc, ri.as_ref(), |r, n| {
                            r.borrar(n)
                        });
                    let motivo = match ri_borrar {
                        Ok(cascadas) => {
                            let mut faltan = Vec::new();
                            for c in cascadas {
                                let carpeta = self.tabla.ruta().parent();
                                match dbc.ruta_tabla(&c.hija) {
                                    Ok(r) if r.parent() == carpeta => {
                                        self.cascada_bajas.push((c, r));
                                    }
                                    Ok(r) => faltan.push(format!(
                                        "la tabla {} de la cascada ({}) no está en la carpeta \
                                         de la tabla",
                                        c.hija,
                                        r.display()
                                    )),
                                    Err(e) => faltan.push(format!(
                                        "no se encuentra la tabla {} de la cascada: {e}",
                                        c.hija
                                    )),
                                }
                            }
                            if faltan.is_empty() {
                                None
                            } else {
                                self.cascada_bajas.clear();
                                Some(faltan.join("; "))
                            }
                        }
                        Err(motivo) => Some(format!(
                            "el DBC tiene trigger de delete ({expr}) que VFP ejecutaría y el \
                             motor no{motivo}"
                        )),
                    };
                    // Solo el DELETE: RECALL no dispara el trigger de delete.
                    if motivo.is_some() {
                        self.bloqueo_borrar = motivo;
                    }
                }
                propiedad::REGLA => {
                    let m = format!(
                        "el DBC tiene regla de registro ({})",
                        t.texto(*id).unwrap_or_default()
                    );
                    cambios.push(m.clone());
                    // Como antes de las altas: también bloquea las bajas.
                    bajas.push(m.clone());
                    altas.push(m);
                }
                id if PROPIEDADES_TABLA_INOCUAS.contains(&id) => {}
                id => todo.push(format!("propiedad {id} del DBC desconocida en la tabla")),
            }
        }
        // Bloquean los cambios, pero no las altas.
        self.bloqueo_cambios_dbc = cambios;
        for campo in dbc.campos(t) {
            for (id, _) in &campo.propiedades {
                match *id {
                    propiedad::REGLA => {
                        let m = format!(
                            "regla de validación en el DBC ({})",
                            campo.texto(*id).unwrap_or_default()
                        );
                        // VFP la comprueba en un alta aunque no se dé el campo.
                        altas.push(format!("el campo {} tiene {m}", campo.nombre));
                        self.bloquear_campo(&campo.nombre, m);
                    }
                    propiedad::VALOR_POR_OMISION => {
                        self.obligatorios_alta.insert(
                            campo.nombre.to_ascii_uppercase(),
                            format!(
                                "tiene valor por omisión en el DBC ({}) que el motor no calcula",
                                campo.texto(*id).unwrap_or_default()
                            ),
                        );
                    }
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
        let c = self.cambiar_sin_anotar(numero, campos, esperado, ejecucion)?;
        self.anotar(|t| c.informe(t, "cambiar", true), c.escrito)?;
        Ok(c)
    }

    fn cambiar_sin_anotar(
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
        let mut nuevo = antes_crudo.clone();
        let memos = self.poner_campos(&mut nuevo, campos, Some(&antes_crudo), "cambiar")?;
        let claves = self.cambios_de_clave(&antes_crudo, &nuevo)?;
        let cascadas: Vec<(crate::ri::Cascada, std::path::PathBuf)> = self
            .cascada_cambios
            .iter()
            // En un registro borrado VFP cambia la clave sin propagarla
            // (lección 29).
            .filter(|_| antes_crudo.first() != Some(&BANDERA_BORRADO))
            .filter(|(c, _)| self.campo_cambia(&c.expr_padre, &antes_crudo, &nuevo))
            .cloned()
            .collect();
        if cascadas.is_empty() {
            self.terminar(numero, antes_crudo, antes, nuevo, memos, claves, ejecucion)
        } else {
            let p = Pendiente {
                antes_crudo,
                antes,
                nuevo,
                memos,
                claves,
            };
            self.cambiar_en_cascada(numero, p, &cascadas, ejecucion)
        }
    }

    /// Si los bytes de un campo (o su bit NULL) cambian.
    fn campo_cambia(&self, campo: &str, antes: &[u8], nuevo: &[u8]) -> bool {
        let cab = self.tabla.cabecera();
        let Some(c) = cab
            .campos
            .iter()
            .find(|c| c.nombre.eq_ignore_ascii_case(campo))
        else {
            return false;
        };
        let r = c.desplazamiento..c.desplazamiento + c.longitud;
        antes[r.clone()] != nuevo[r] || self.es_nulo(campo, antes) != self.es_nulo(campo, nuevo)
    }

    /// Si un campo está a NULL en unos bytes de registro.
    fn es_nulo(&self, campo: &str, crudo: &[u8]) -> bool {
        let cab = self.tabla.cabecera();
        let Some(c) = cab
            .campos
            .iter()
            .find(|c| c.nombre.eq_ignore_ascii_case(campo))
        else {
            return false;
        };
        match (c.bit_nulo, cab.indice_nullflags) {
            (Some(bit), Some(i)) => {
                let nf = &cab.campos[i];
                crudo
                    .get(nf.desplazamiento + bit / 8)
                    .is_some_and(|b| b & (1 << (bit % 8)) != 0)
            }
            _ => false,
        }
    }

    /// `REPLACE` de la clave con el trigger de update del asistente RI de
    /// VFP (lección 29): el valor nuevo pasa a los hijos vivos que tenían
    /// la clave vieja en cada hija, y luego se escribe el registro. Como la
    /// transacción del trigger, o se escribe todo o nada: todo se prepara
    /// (y se comprueba el índice) antes de escribir, con todos los bloqueos
    /// a la vez.
    fn cambiar_en_cascada(
        &mut self,
        numero: u32,
        p: Pendiente,
        cascadas: &[(crate::ri::Cascada, std::path::PathBuf)],
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        let cab = self.tabla.cabecera().clone();
        let mut hijas: Vec<HijaCambio> = Vec::new();
        for (c, ruta) in cascadas {
            let campo_p = cab
                .campos
                .iter()
                .find(|x| x.nombre.eq_ignore_ascii_case(&c.expr_padre))
                .ok_or_else(|| {
                    self.no_permitida(format!("no existe el campo {} de la cascada", c.expr_padre))
                })?;
            if self.es_nulo(&campo_p.nombre, &p.nuevo)
                || self.es_nulo(&campo_p.nombre, &p.antes_crudo)
            {
                return Err(self.no_permitida(format!(
                    "{} es NULL antes o después del cambio; la cascada a {} con NULL está \
                     pendiente",
                    campo_p.nombre, c.hija
                )));
            }
            let h = Escritor::abrir(ruta, self.opciones.clone())?;
            if let Some(m) = h.bloqueo_cambios() {
                return Err(self.no_permitida(format!(
                    "la cascada de update llega a {}, que no admite cambios: {m}",
                    c.hija
                )));
            }
            let campo_h = h
                .tabla
                .cabecera()
                .campos
                .iter()
                .find(|x| x.nombre.eq_ignore_ascii_case(&c.expr_hija) && !x.es_sistema())
                .cloned()
                .ok_or_else(|| {
                    self.no_permitida(format!(
                        "{} no tiene el campo {} de la cascada",
                        c.hija, c.expr_hija
                    ))
                })?;
            if let Some(m) = h.bloqueo_campos.get(&campo_h.nombre) {
                return Err(self.no_permitida(format!(
                    "la cascada de update llega a {}.{}, que no se puede cambiar: {m}",
                    c.hija, campo_h.nombre
                )));
            }
            if h.cascada_cambios
                .iter()
                .any(|(c2, _)| c2.expr_padre.eq_ignore_ascii_case(&campo_h.nombre))
            {
                return Err(self.no_permitida(format!(
                    "la cascada de update llega a {}.{}, que tiene su propia cascada (pendiente)",
                    c.hija, campo_h.nombre
                )));
            }
            if campo_p.tipo != TipoCampo::Caracter
                || campo_h.tipo != TipoCampo::Caracter
                || campo_p.longitud != campo_h.longitud
                || self.tabla.codepage() != h.tabla.codepage()
            {
                return Err(self.no_permitida(format!(
                    "la cascada de {} a {}.{} solo se admite entre campos de texto de la misma \
                     longitud y codepage (pendiente)",
                    campo_p.nombre, c.hija, campo_h.nombre
                )));
            }
            let rp = campo_p.desplazamiento..campo_p.desplazamiento + campo_p.longitud;
            let vieja = p.antes_crudo[rp.clone()].to_vec();
            let nueva = p.nuevo[rp].to_vec();
            let hijos = hijos_con_clave(&h, &campo_h, &c.expr_hija, &vieja)?;
            let rh = campo_h.desplazamiento..campo_h.desplazamiento + campo_h.longitud;
            let mut cambios = Vec::with_capacity(hijos.len());
            for (n, antes_h) in hijos {
                let mut nuevo_h = antes_h.clone();
                nuevo_h[rh.clone()].copy_from_slice(&nueva);
                let claves_h = h.cambios_de_clave(&antes_h, &nuevo_h)?;
                cambios.push(HijoCambio {
                    numero: n,
                    antes: antes_h,
                    nuevo: nuevo_h,
                    claves: claves_h,
                });
            }
            hijas.push(HijaCambio {
                nombre: c.hija.clone(),
                h,
                campo: campo_h,
                vieja,
                hijos: cambios,
            });
        }
        let Pendiente {
            antes_crudo,
            antes,
            mut nuevo,
            memos,
            claves,
        } = p;
        let despues = self.decodificar_con_memos(numero, &nuevo, &memos)?;
        let cascada: Vec<BajaEnCascada> = hijas
            .iter()
            .flat_map(|hc| {
                hc.hijos.iter().map(|x| BajaEnCascada {
                    tabla: hc.nombre.clone(),
                    numero: x.numero,
                })
            })
            .collect();

        if ejecucion == Ejecucion::Simular {
            // Se prepara el índice en memoria para descubrir ya lo que haría
            // fallar la escritura (claves que no están, candidatos).
            if let Some(cdx) = &self.cdx {
                Self::preparar_cdx(cdx, numero, &claves)?;
            }
            for hc in &hijas {
                if let Some(cdx) = &hc.h.cdx {
                    Self::preparar_cdx_varios(cdx, &hc.claves_por_registro())?;
                }
            }
            return Ok(Cambio {
                numero,
                antes,
                despues,
                escrito: false,
                cascada,
            });
        }

        // Todos los bloqueos a la vez: el registro (con su índice y su memo
        // si hace falta) y los hijos (con el índice de su tabla).
        let mut pedidos = vec![Pedido {
            archivo: Arc::clone(&self.archivo),
            byte: bloqueo::byte_registro(numero),
            que: format!("el registro {numero}"),
        }];
        if let (false, Some(cdx)) = (claves.is_empty(), &self.cdx) {
            pedidos.push(Pedido {
                archivo: Arc::clone(&cdx.archivo),
                byte: bloqueo::BYTE_INDICE,
                que: "el índice".into(),
            });
        }
        if let (false, Some(fpt)) = (memos.is_empty(), &self.memo) {
            pedidos.push(Pedido {
                archivo: Arc::clone(fpt),
                byte: bloqueo::BYTE_MEMO,
                que: "el archivo memo".into(),
            });
        }
        for hc in &hijas {
            for x in &hc.hijos {
                pedidos.push(Pedido {
                    archivo: Arc::clone(&hc.h.archivo),
                    byte: bloqueo::byte_registro(x.numero),
                    que: format!("el registro {} de {}", x.numero, hc.nombre),
                });
            }
            if let (true, Some(cdx)) = (hc.hijos.iter().any(|x| !x.claves.is_empty()), &hc.h.cdx) {
                pedidos.push(Pedido {
                    archivo: Arc::clone(&cdx.archivo),
                    byte: bloqueo::BYTE_INDICE,
                    que: format!("el índice de {}", hc.nombre),
                });
            }
        }
        let _bloqueos = bloqueo::tomar(&pedidos, self.espera_bloqueo)?;
        for x in &pedidos {
            x.archivo.asegurar_tamano()?;
        }
        // Bajo los bloqueos: todo sigue como se leyó.
        if self.releer_crudo(numero)? != antes_crudo {
            return Err(Error::RegistroCambio {
                tabla: self.tabla.ruta().to_path_buf(),
                numero,
                motivo: "otro proceso escribió el registro mientras se preparaba el cambio".into(),
            });
        }
        if !claves.is_empty() {
            self.comprobar_tags()?;
        }
        for hc in &mut hijas {
            hc.h.tabla.refrescar()?;
            let ahora: Vec<(u32, Vec<u8>)> =
                hijos_con_clave(&hc.h, &hc.campo, &hc.campo.nombre, &hc.vieja)?;
            let iguales = ahora.len() == hc.hijos.len()
                && ahora
                    .iter()
                    .zip(&hc.hijos)
                    .all(|((n, b), x)| *n == x.numero && *b == x.antes);
            if !iguales {
                return Err(Error::RegistroCambio {
                    tabla: self.tabla.ruta().to_path_buf(),
                    numero,
                    motivo: format!(
                        "otro proceso cambió los registros hijos de {} mientras se preparaba el \
                         cambio",
                        hc.nombre
                    ),
                });
            }
            if hc.hijos.iter().any(|x| !x.claves.is_empty()) {
                hc.h.comprobar_tags()?;
            }
        }
        // Los índices, en memoria, antes de escribir nada.
        let editor = match &self.cdx {
            // VFP lo cuenta dos veces: el REPLACE y la transacción del
            // trigger (lección 29).
            Some(cdx) => Self::preparar_cdx(cdx, numero, &claves)?.map(|e| e.contar(2)),
            None => None,
        };
        let mut editores = Vec::with_capacity(hijas.len());
        for hc in &hijas {
            editores.push(match &hc.h.cdx {
                // Una vez por hijo, como los REPLACE del trigger.
                Some(cdx) => Self::preparar_cdx_varios(cdx, &hc.claves_por_registro())?.map(|e| {
                    e.contar(hc.hijos.iter().filter(|x| !x.claves.is_empty()).count() as u32)
                }),
                None => None,
            });
        }

        let hoy = Local::now().date_naive();
        // El orden de VFP al cerrar la transacción del trigger (lección 29):
        // los registros de todas las hijas, luego sus índices y, al final,
        // el registro del padre y su índice.
        for hc in &hijas {
            for x in &hc.hijos {
                hc.h.archivo
                    .escribir_en(hc.h.tabla.offset(x.numero), &x.nuevo)?;
            }
            if !hc.hijos.is_empty() {
                hc.h.archivo.sincronizar()?;
            }
        }
        for (hc, ed) in hijas.iter().zip(editores) {
            if let Some(ed) = ed {
                ed.escribir()?;
            }
            if !hc.hijos.is_empty() {
                hc.h.actualizar_fecha(hoy)?;
            }
        }
        for m in &memos {
            let campo = &cab.campos[m.campo];
            let rango = campo.desplazamiento..campo.desplazamiento + campo.longitud;
            let viejo =
                u32::from_le_bytes(nuevo[rango.clone()].try_into().expect("puntero de 4 bytes"));
            let bloque = self.escribir_memo(viejo, &m.datos)?;
            nuevo[rango].copy_from_slice(&bloque.to_le_bytes());
        }
        self.archivo
            .escribir_en(self.tabla.offset(numero), &nuevo)?;
        self.archivo.sincronizar()?;
        if let Some(ed) = editor {
            ed.escribir()?;
        }
        self.actualizar_fecha(hoy)?;
        self.tabla.refrescar()?;
        Ok(Cambio {
            numero,
            antes,
            despues,
            escrito: true,
            cascada,
        })
    }

    /// Pone los campos en los bytes del registro. Los memos quedan pendientes
    /// (se escriben antes que el registro). `antes`: los bytes que tenía el
    /// registro, para no reescribir un memo igual; `None` en un alta.
    fn poner_campos(
        &self,
        nuevo: &mut [u8],
        campos: &[(&str, Valor)],
        antes: Option<&[u8]>,
        verbo: &str,
    ) -> Resultado<Vec<MemoPendiente>> {
        let cab = self.tabla.cabecera();
        let codepage: Codepage = self.tabla.codepage();
        let mut memos = Vec::new();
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
                return Err(self.no_permitida(format!("el campo {clave} no se puede {verbo}: {m}")));
            }
            let no_valido = |motivo| Error::ValorNoValido {
                campo: clave.clone(),
                motivo,
            };
            let cod = if campo.tipo.usa_memo() && !matches!(valor, Valor::Nulo) {
                let datos = datos_memo(campo, valor, codepage).map_err(no_valido)?;
                // Sin cambio de contenido no se toca el FPT. Un memo viejo
                // ilegible cuenta como distinto: se escribe uno nuevo. En un
                // alta no hay memo viejo.
                let viejo = antes
                    .and_then(|a| self.tabla.memo_crudo(a, &clave).ok().flatten())
                    .unwrap_or_default();
                if viejo != datos {
                    let indice = cab
                        .campos
                        .iter()
                        .position(|c| c.nombre == clave)
                        .expect("campo encontrado arriba");
                    memos.push(MemoPendiente {
                        campo: indice,
                        datos,
                    });
                }
                crate::dbf::codificar::Codificado {
                    bytes: Vec::new(),
                    nulo: false,
                }
            } else {
                codificar(campo, valor, codepage).map_err(no_valido)?
            };
            // Con NULL, VFP deja el contenido del campo como estaba; en un
            // memo, el puntero lo pone `terminar`.
            if !cod.nulo && !cod.bytes.is_empty() {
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
        Ok(memos)
    }

    /// Claves que cambian en los tags mantenidos.
    fn cambios_de_clave(&self, antes: &[u8], nuevo: &[u8]) -> Resultado<Vec<CambioClave>> {
        let Some(cdx) = &self.cdx else {
            return Ok(Vec::new());
        };
        let cabecera = self.tabla.cabecera();
        let mut v = Vec::new();
        for (i, t) in cdx.tags.iter().enumerate() {
            let clave = |registro: &[u8]| {
                t.clave(cabecera, registro).map_err(|e| {
                    self.no_permitida(format!(
                        "no se pudo calcular la clave del tag {}: {e}",
                        t.tag.nombre
                    ))
                })
            };
            let (vieja, nueva) = (clave(antes)?, clave(nuevo)?);
            if vieja != nueva {
                v.push(CambioClave {
                    tag: i,
                    vieja,
                    nueva,
                });
            }
        }
        Ok(v)
    }

    /// Aplica los cambios de clave en memoria: comprueba que cada clave vieja
    /// esté en su tag (si no, el motor no calcula la clave como VFP o el índice
    /// está desactualizado, y no se escribe nada) y que un candidato no quede
    /// con claves repetidas.
    fn preparar_cdx<'c>(
        cdx: &'c CdxEscribible,
        numero: u32,
        claves: &[CambioClave],
    ) -> Resultado<Option<EditorCdx<'c>>> {
        Self::preparar_cdx_varios(cdx, &[(numero, claves)])
    }

    /// Como [`Self::preparar_cdx`], para los cambios de clave de varios
    /// registros en un mismo editor.
    fn preparar_cdx_varios<'c>(
        cdx: &'c CdxEscribible,
        cambios: &[(u32, &[CambioClave])],
    ) -> Resultado<Option<EditorCdx<'c>>> {
        if cambios.iter().all(|(_, c)| c.is_empty()) {
            return Ok(None);
        }
        let mut ed = EditorCdx::nuevo(&cdx.archivo)?;
        for &(numero, claves) in cambios {
            Self::aplicar_claves(cdx, &mut ed, numero, claves)?;
        }
        Ok(Some(ed))
    }

    /// Un tag `FOR` saca o mete la clave según el filtro. Un `UNIQUE`, como
    /// VFP (lección 30): quita la entrada del registro si la tiene (sin
    /// poner en su lugar otro registro con la misma clave) y solo mete la
    /// nueva si ningún registro la tiene ya.
    fn aplicar_claves(
        cdx: &CdxEscribible,
        ed: &mut EditorCdx<'_>,
        numero: u32,
        claves: &[CambioClave],
    ) -> Resultado<()> {
        for c in claves {
            let t = &cdx.tags[c.tag];
            if let (true, Some(nueva)) = (t.candidato, &c.nueva) {
                let otros: Vec<u32> = ed
                    .registros_con_clave(&t.tag, nueva)?
                    .into_iter()
                    .filter(|&r| r != numero)
                    .collect();
                if let Some(r) = otros.first() {
                    return Err(Error::ValorNoValido {
                        campo: t.tag.nombre.clone(),
                        motivo: format!(
                            "el tag candidato {} ya tiene esa clave en el registro {r}",
                            t.tag.nombre
                        ),
                    });
                }
            }
            if let Some(vieja) = &c.vieja {
                if !t.unico || ed.registros_con_clave(&t.tag, vieja)?.contains(&numero) {
                    ed.borrar(&t.tag, vieja, numero)?;
                }
            }
            if let Some(nueva) = &c.nueva {
                if !t.unico || ed.registros_con_clave(&t.tag, nueva)?.is_empty() {
                    ed.insertar(&t.tag, nueva, numero)?;
                }
            }
        }
        Ok(())
    }

    /// Decodifica un registro cuyos memos nuevos aún no están en el FPT: su
    /// valor sale de los datos pendientes.
    fn decodificar_con_memos(
        &self,
        numero: u32,
        bytes: &[u8],
        memos: &[MemoPendiente],
    ) -> Resultado<Registro> {
        let mut r = self.tabla.decodificar(numero, bytes)?;
        for m in memos {
            let campo = &self.tabla.cabecera().campos[m.campo];
            if let Some(i) = r.esquema().posicion(&campo.nombre) {
                r.valores[i] = if m.datos.is_empty() {
                    Valor::Vacio
                } else if campo.es_binario() {
                    Valor::Binario(m.datos.clone())
                } else {
                    Valor::Texto(self.tabla.codepage().decodificar(&m.datos))
                };
            }
        }
        Ok(r)
    }

    /// Añade un registro (`INSERT INTO … (campos) VALUES …` con `SET NULL
    /// OFF`): los campos que no se dan quedan en blanco, no NULL; los
    /// autoincrementales toman el siguiente valor de la cabecera; la clave
    /// entra en todos los tags.
    ///
    /// Orden de escritura: los memos, `fsync`; el registro y el `0x1A` final,
    /// `fsync`; la cabecera (autoincrementales, fecha y contador), `fsync`; el
    /// CDX. Si algo falla antes de la cabecera, el registro queda fuera de la
    /// tabla y la siguiente alta lo sobrescribe.
    pub fn agregar(&mut self, campos: &[(&str, Valor)], ejecucion: Ejecucion) -> Resultado<Alta> {
        let a = self.agregar_sin_anotar(campos, ejecucion)?;
        self.anotar(|t| a.informe(t, true), a.escrito)?;
        Ok(a)
    }

    fn agregar_sin_anotar(
        &mut self,
        campos: &[(&str, Valor)],
        ejecucion: Ejecucion,
    ) -> Resultado<Alta> {
        if let Some(m) = &self.bloqueo_altas {
            return Err(self.no_permitida(m.clone()));
        }
        let dados: HashSet<String> = campos.iter().map(|(c, _)| c.to_ascii_uppercase()).collect();
        if let Some((c, m)) = self
            .obligatorios_alta
            .iter()
            .find(|(c, _)| !dados.contains(*c))
        {
            return Err(self.no_permitida(format!("falta el campo {c}: {m}")));
        }
        // Al aplicar, todo se lee ya bajo los bloqueos de VFP para un alta:
        // la cabecera, el índice y, si se da algún memo, el FPT.
        let _bloqueos = if ejecucion == Ejecucion::Aplicar {
            let cab = self.tabla.cabecera();
            let con_memo = campos.iter().any(|(nombre, v)| {
                !matches!(v, Valor::Vacio | Valor::Nulo)
                    && cab
                        .campos
                        .iter()
                        .any(|c| c.nombre.eq_ignore_ascii_case(nombre) && c.tipo.usa_memo())
            });
            let b = self.bloquear(None, true, con_memo)?;
            self.comprobar_tags()?;
            Some(b)
        } else {
            None
        };
        self.tabla.refrescar()?;
        let cab = self.tabla.cabecera().clone();
        // El contador y los autoincrementales, del archivo: la cabecera en
        // memoria es la de la apertura.
        let mut contador = [0u8; 4];
        self.archivo.leer_exacto(4, &mut contador)?;
        let registros = u32::from_le_bytes(contador);
        let numero = registros
            .checked_add(1)
            .ok_or_else(|| self.no_permitida("la tabla llegó al máximo de registros".into()))?;
        let offset = self.tabla.offset(numero);
        let tamano = self.archivo.tamano_actual()?;
        if tamano != offset && tamano != offset + 1 {
            return Err(self.no_permitida(format!(
                "la tabla tiene {tamano} bytes y la cabecera dice {registros} registros: tras el \
                 último se esperaba el final del archivo (offset {offset}, o un 0x1A)"
            )));
        }
        // Límite de VFP: 2 GB por archivo.
        if offset + cab.longitud_registro as u64 + 1 > i32::MAX as u64 {
            return Err(self.no_permitida("la tabla llegaría a 2 GB".into()));
        }

        let mut nuevo = registro_en_blanco(&cab);
        let mut autoinc = Vec::new();
        for (i, c) in cab.campos.iter().enumerate() {
            if !c.es_autoinc() {
                continue;
            }
            if dados.contains(&c.nombre) {
                return Err(self.no_permitida(format!(
                    "el campo {} es autoincremental: no se da en un alta",
                    c.nombre
                )));
            }
            // Descriptor del campo: 32 bytes por campo desde el byte 32.
            let desc = 32 + 32 * i as u64;
            let mut d = [0u8; 32];
            self.archivo.leer_exacto(desc, &mut d)?;
            let nombre = String::from_utf8_lossy(&d[..11]);
            if !nombre
                .trim_end_matches('\0')
                .eq_ignore_ascii_case(&c.nombre)
            {
                return Err(self.no_permitida(format!(
                    "el descriptor del campo {} no está donde se esperaba",
                    c.nombre
                )));
            }
            if d[23] == 0 {
                return Err(
                    self.no_permitida(format!("el autoincremental {} tiene paso 0", c.nombre))
                );
            }
            let valor = u32::from_le_bytes([d[19], d[20], d[21], d[22]]);
            let siguiente = (valor as i32)
                .checked_add(i32::from(d[23]))
                .ok_or_else(|| {
                    self.no_permitida(format!("el autoincremental {} se desborda", c.nombre))
                })?;
            nuevo[c.desplazamiento..c.desplazamiento + 4].copy_from_slice(&valor.to_le_bytes());
            autoinc.push((desc, valor, siguiente as u32));
        }
        let memos = self.poner_campos(&mut nuevo, campos, None, "dar")?;
        let registro = self.decodificar_con_memos(numero, &nuevo, &memos)?;

        let editor = match &self.cdx {
            Some(cdx) => Some(self.preparar_alta_cdx(cdx, numero, &nuevo)?),
            None => None,
        };
        if ejecucion == Ejecucion::Simular {
            return Ok(Alta {
                numero,
                registro,
                escrito: false,
            });
        }

        // Última comprobación: nadie añadió registros mientras tanto.
        let mut ahora = [0u8; 4];
        self.archivo.leer_exacto(4, &mut ahora)?;
        let mut cambiado = ahora != contador || self.archivo.tamano_actual()? != tamano;
        for (desc, valor, _) in &autoinc {
            let mut v = [0u8; 4];
            self.archivo.leer_exacto(desc + 19, &mut v)?;
            cambiado |= u32::from_le_bytes(v) != *valor;
        }
        if cambiado {
            return Err(Error::ArchivoCambio {
                ruta: self.tabla.ruta().to_path_buf(),
            });
        }

        for m in &memos {
            let campo = &cab.campos[m.campo];
            let bloque = self.escribir_memo(0, &m.datos)?;
            nuevo[campo.desplazamiento..campo.desplazamiento + 4]
                .copy_from_slice(&bloque.to_le_bytes());
        }
        let mut bytes = nuevo;
        bytes.push(MARCA_EOF);
        self.archivo.escribir_en(offset, &bytes)?;
        self.archivo.sincronizar()?;

        for (desc, _, siguiente) in &autoinc {
            self.archivo
                .escribir_en(desc + 19, &siguiente.to_le_bytes())?;
        }
        let hoy = Local::now().date_naive();
        let mut cabecera = vec![(hoy.year() % 100) as u8, hoy.month() as u8, hoy.day() as u8];
        cabecera.extend_from_slice(&numero.to_le_bytes());
        self.archivo.escribir_en(1, &cabecera)?;
        self.archivo.sincronizar()?;

        if let Some(ed) = editor {
            ed.escribir()?;
        }
        self.tabla.refrescar()?;
        Ok(Alta {
            numero,
            registro,
            escrito: true,
        })
    }

    /// Inserta la clave del registro nuevo en cada tag mantenido, en memoria.
    /// Un tag candidato no admite una clave que ya tenga.
    fn preparar_alta_cdx<'c>(
        &self,
        cdx: &'c CdxEscribible,
        numero: u32,
        registro: &[u8],
    ) -> Resultado<EditorCdx<'c>> {
        let cabecera = self.tabla.cabecera();
        let mut ed = EditorCdx::nuevo(&cdx.archivo)?;
        for t in &cdx.tags {
            let clave = t.clave(cabecera, registro).map_err(|e| {
                self.no_permitida(format!(
                    "no se pudo calcular la clave del tag {}: {e}",
                    t.tag.nombre
                ))
            })?;
            // Fuera del filtro FOR, o UNIQUE con la clave ya puesta.
            let Some(clave) = clave else { continue };
            if t.unico && !ed.registros_con_clave(&t.tag, &clave)?.is_empty() {
                continue;
            }
            if t.candidato {
                if let Some(r) = ed.registros_con_clave(&t.tag, &clave)?.first() {
                    return Err(Error::ValorNoValido {
                        campo: t.tag.nombre.clone(),
                        motivo: format!(
                            "el tag candidato {} ya tiene esa clave en el registro {r}",
                            t.tag.nombre
                        ),
                    });
                }
            }
            ed.insertar(&t.tag, &clave, numero)?;
        }
        Ok(ed)
    }

    /// Un tag mantenido cuyo filtro `FOR` depende de `DELETED()`.
    fn tag_con_deleted(&self) -> Option<&str> {
        self.cdx.as_ref()?.tags.iter().find_map(|t| {
            t.filtro
                .as_ref()
                .filter(|f| f.texto().to_ascii_uppercase().contains("DELETED"))
                .map(|_| t.tag.nombre.as_str())
        })
    }

    /// Baja lógica (`DELETE`). Si ya estaba borrado no escribe nada.
    pub fn borrar(
        &mut self,
        numero: u32,
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        let c = if self.cascada_bajas.is_empty() {
            self.marcar(numero, BANDERA_BORRADO, esperado, ejecucion)?
        } else {
            self.borrar_en_cascada(numero, esperado, ejecucion)?
        };
        self.anotar(|t| c.informe(t, "borrar", true), c.escrito)?;
        Ok(c)
    }

    /// `DELETE` con el trigger de integridad referencial del asistente de VFP
    /// (lección 26): da de baja los hijos vivos con la misma clave en cada
    /// tabla hija, buscándolos por su tag, y luego el registro. Toma a la vez
    /// los bloqueos del registro y de todos los hijos; escribe los hijos
    /// (tabla por tabla, en el orden del código RI) y el registro al final,
    /// como VFP. El CDX no cambia.
    fn borrar_en_cascada(
        &mut self,
        numero: u32,
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        if let Some(m) = &self.bloqueo_borrar {
            return Err(self.no_permitida(m.clone()));
        }
        let (antes_crudo, antes) = self.leer(numero, esperado)?;
        if antes.borrado {
            return Ok(Cambio {
                numero,
                antes: antes.clone(),
                despues: antes,
                escrito: false,
                cascada: Vec::new(),
            });
        }
        if let Some(t) = self.tag_con_deleted() {
            return Err(self.no_permitida(format!(
                "el filtro del tag {t} depende de DELETED(); la baja en cascada con ese tag \
                 está pendiente"
            )));
        }
        let mut hijas = Vec::new();
        for (c, ruta) in &self.cascada_bajas {
            let h = Escritor::abrir(ruta, self.opciones.clone())?;
            if let Some(m) = h.bloqueo_bajas() {
                return Err(self.no_permitida(format!(
                    "la baja en cascada llega a {}, que no admite bajas: {m}",
                    c.hija
                )));
            }
            if let Some(t) = h.tag_con_deleted() {
                return Err(self.no_permitida(format!(
                    "la baja en cascada llega a {}, cuyo tag {t} depende de DELETED() \
                     (pendiente)",
                    c.hija
                )));
            }
            if !h.cascada_bajas.is_empty() {
                return Err(self.no_permitida(format!(
                    "la baja en cascada llega a {}, que tiene su propia cascada (pendiente)",
                    c.hija
                )));
            }
            let tag = c.tag_hija.clone().unwrap_or_default();
            let expresion = h
                .tabla
                .indice()?
                .and_then(|i| i.tag(&tag).map(|t| t.tag.expresion.clone()));
            if !expresion.is_some_and(|e| e.trim().eq_ignore_ascii_case(&c.expr_hija)) {
                return Err(self.no_permitida(format!(
                    "{} no tiene el tag {tag} sobre {} que usa la cascada",
                    c.hija, c.expr_hija
                )));
            }
            let clave = antes.valor(&c.expr_padre).cloned().ok_or_else(|| {
                self.no_permitida(format!("no existe el campo {} de la cascada", c.expr_padre))
            })?;
            let hijos = hijos_vivos(&h.tabla, &tag, &clave)?;
            hijas.push((c.hija.clone(), h, tag, clave, hijos));
        }
        let mut despues = antes.clone();
        despues.borrado = true;
        let cascada: Vec<BajaEnCascada> = hijas
            .iter()
            .flat_map(|(nombre, _, _, _, hijos)| {
                hijos.iter().map(|n| BajaEnCascada {
                    tabla: nombre.clone(),
                    numero: *n,
                })
            })
            .collect();
        if ejecucion == Ejecucion::Simular {
            return Ok(Cambio {
                numero,
                antes,
                despues,
                escrito: false,
                cascada,
            });
        }

        // Todos los bloqueos a la vez: el registro y los hijos.
        let mut pedidos = vec![Pedido {
            archivo: Arc::clone(&self.archivo),
            byte: bloqueo::byte_registro(numero),
            que: format!("el registro {numero}"),
        }];
        for (nombre, h, _, _, hijos) in &hijas {
            for n in hijos {
                pedidos.push(Pedido {
                    archivo: Arc::clone(&h.archivo),
                    byte: bloqueo::byte_registro(*n),
                    que: format!("el registro {n} de {nombre}"),
                });
            }
        }
        let _bloqueos = bloqueo::tomar(&pedidos, self.espera_bloqueo)?;
        for p in &pedidos {
            p.archivo.asegurar_tamano()?;
        }
        // Bajo los bloqueos: el registro y los hijos siguen como se leyeron.
        if self.releer_crudo(numero)? != antes_crudo {
            return Err(Error::RegistroCambio {
                tabla: self.tabla.ruta().to_path_buf(),
                numero,
                motivo: "otro proceso escribió el registro mientras se preparaba la baja".into(),
            });
        }
        for (nombre, h, tag, clave, hijos) in &mut hijas {
            h.tabla.refrescar()?;
            if hijos_vivos(&h.tabla, tag, clave)? != *hijos {
                return Err(Error::RegistroCambio {
                    tabla: self.tabla.ruta().to_path_buf(),
                    numero,
                    motivo: format!(
                        "otro proceso cambió los registros hijos de {nombre} mientras se \
                         preparaba la baja"
                    ),
                });
            }
        }
        let hoy = Local::now().date_naive();
        for (_, h, _, _, hijos) in &hijas {
            for n in hijos {
                h.archivo
                    .escribir_en(h.tabla.offset(*n), &[BANDERA_BORRADO])?;
            }
            if !hijos.is_empty() {
                h.archivo.sincronizar()?;
                h.actualizar_fecha(hoy)?;
            }
        }
        self.archivo
            .escribir_en(self.tabla.offset(numero), &[BANDERA_BORRADO])?;
        self.archivo.sincronizar()?;
        self.actualizar_fecha(hoy)?;
        self.tabla.refrescar()?;
        Ok(Cambio {
            numero,
            antes,
            despues,
            escrito: true,
            cascada,
        })
    }

    /// Recuperación (`RECALL`). Si no estaba borrado no escribe nada.
    pub fn recuperar(
        &mut self,
        numero: u32,
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        let c = self.marcar(numero, BANDERA_ACTIVO, esperado, ejecucion)?;
        self.anotar(|t| c.informe(t, "recuperar", true), c.escrito)?;
        Ok(c)
    }

    fn marcar(
        &mut self,
        numero: u32,
        bandera: u8,
        esperado: Option<&Registro>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        let bloqueo = if bandera == BANDERA_BORRADO {
            self.bloqueo_bajas()
        } else {
            self.bloqueo_recuperar()
        };
        if let Some(m) = bloqueo {
            return Err(self.no_permitida(m.to_string()));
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
        // Solo cambian los tags con DELETED() en el filtro FOR.
        let claves = self.cambios_de_clave(&antes_crudo, &nuevo)?;
        self.terminar(
            numero,
            antes_crudo,
            antes,
            nuevo,
            Vec::new(),
            claves,
            ejecucion,
        )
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

    /// El registro leído por la apertura de escritura, la que se renueva con
    /// los bloqueos tomados: la de la tabla puede tener una idea vieja del
    /// archivo (`docs/LECCIONES.md`, 20m).
    fn releer_crudo(&self, numero: u32) -> Resultado<Vec<u8>> {
        let mut b = vec![0u8; self.tabla.cabecera().longitud_registro];
        self.archivo
            .leer_exacto(self.tabla.offset(numero), &mut b)?;
        Ok(b)
    }

    #[allow(clippy::too_many_arguments)]
    fn terminar(
        &mut self,
        numero: u32,
        antes_crudo: Vec<u8>,
        antes: Registro,
        mut nuevo: Vec<u8>,
        memos: Vec<MemoPendiente>,
        claves: Vec<CambioClave>,
        ejecucion: Ejecucion,
    ) -> Resultado<Cambio> {
        let despues = self.decodificar_con_memos(numero, &nuevo, &memos)?;
        let hay_cambio = nuevo != antes_crudo || !memos.is_empty();
        let aplicar = ejecucion == Ejecucion::Aplicar && hay_cambio;
        // Los bloqueos de VFP para escribir el registro; desde aquí se relee
        // todo bajo ellos.
        let _bloqueos = if aplicar {
            let b = self.bloquear(Some(numero), !claves.is_empty(), !memos.is_empty())?;
            if !claves.is_empty() {
                self.comprobar_tags()?;
            }
            Some(b)
        } else {
            None
        };
        // Última comprobación antes de preparar el índice: los bytes no
        // cambiaron desde que se leyeron (lección 19).
        if aplicar && self.releer_crudo(numero)? != antes_crudo {
            return Err(Error::RegistroCambio {
                tabla: self.tabla.ruta().to_path_buf(),
                numero,
                motivo: "otro proceso escribió el registro mientras se preparaba el cambio".into(),
            });
        }
        let editor = match &self.cdx {
            Some(cdx) => Self::preparar_cdx(cdx, numero, &claves)?,
            None => None,
        };
        if !aplicar {
            return Ok(Cambio {
                numero,
                antes,
                despues,
                escrito: false,
                cascada: Vec::new(),
            });
        }
        for m in &memos {
            let campo = &self.tabla.cabecera().campos[m.campo];
            let rango = campo.desplazamiento..campo.desplazamiento + campo.longitud;
            let viejo =
                u32::from_le_bytes(nuevo[rango.clone()].try_into().expect("puntero de 4 bytes"));
            let bloque = self.escribir_memo(viejo, &m.datos)?;
            nuevo[rango].copy_from_slice(&bloque.to_le_bytes());
        }
        if nuevo != antes_crudo {
            self.archivo
                .escribir_en(self.tabla.offset(numero), &nuevo)?;
            self.archivo.sincronizar()?;
        }
        // El índice, después del registro: si algo falla a medias, el CDX se
        // arregla con REINDEX; el registro es el dato.
        if let Some(ed) = editor {
            ed.escribir()?;
        }
        self.actualizar_fecha(Local::now().date_naive())?;
        self.tabla.refrescar()?;
        Ok(Cambio {
            numero,
            antes,
            despues,
            escrito: true,
            cascada: Vec::new(),
        })
    }

    /// Escribe un memo y devuelve el bloque al que debe apuntar el registro.
    /// `viejo` es el bloque al que apunta ahora (0 si no tiene memo).
    fn escribir_memo(&self, viejo: u32, datos: &[u8]) -> Resultado<u32> {
        if datos.is_empty() {
            return Ok(0);
        }
        let Some(fpt) = &self.memo else {
            return Err(self.no_permitida("la tabla no tiene un FPT escribible".into()));
        };
        let mut cab = [0u8; 8];
        fpt.leer_exacto(0, &mut cab)?;
        let siguiente = u32::from_be_bytes([cab[0], cab[1], cab[2], cab[3]]);
        let bs = u32::from(u16::from_be_bytes([cab[6], cab[7]]));
        if bs == 0 {
            return Err(self.no_permitida("el FPT tiene tamaño de bloque 0".into()));
        }
        let necesarios = bloques_fpt(datos.len(), bs);
        let bytes = bloque_fpt(TIPO_FPT_TEXTO, datos, bs);

        // En el sitio, si cabe en los bloques del memo viejo.
        if viejo != 0 && viejo < siguiente {
            let mut cv = [0u8; 8];
            if fpt.leer_en(u64::from(viejo) * u64::from(bs), &mut cv)? == 8 {
                let largo_viejo = u32::from_be_bytes([cv[4], cv[5], cv[6], cv[7]]) as usize;
                let ocupados = bloques_fpt(largo_viejo, bs);
                if necesarios <= ocupados && u64::from(viejo) + ocupados <= u64::from(siguiente) {
                    // Como VFP: solo cabecera y datos; lo que sobra del memo
                    // viejo se queda en el archivo (diferencial 5b).
                    fpt.escribir_en(u64::from(viejo) * u64::from(bs), &bytes[..8 + datos.len()])?;
                    fpt.sincronizar()?;
                    return Ok(viejo);
                }
            }
        }

        // Al final: datos, fsync, cabecera, fsync.
        let inicio = u64::from(siguiente) * u64::from(bs);
        // VFP escribe el texto de su memo después de soltar el FPT: lo que
        // haya añadido desde que se bloqueó tiene que verse antes de escribir.
        let tamano = fpt.asegurar_tamano()?;
        if inicio < CABECERA_FPT || tamano > inicio {
            return Err(self.no_permitida(format!(
                "el FPT no es coherente: siguiente bloque libre {siguiente} (offset {inicio}) y {tamano} bytes"
            )));
        }
        let nuevo_siguiente = u32::try_from(u64::from(siguiente) + necesarios)
            .map_err(|_| self.no_permitida("el FPT llegó al máximo de bloques".into()))?;
        fpt.escribir_en(inicio, &bytes)?;
        fpt.sincronizar()?;
        fpt.escribir_en(0, &nuevo_siguiente.to_be_bytes())?;
        fpt.sincronizar()?;
        Ok(siguiente)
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

/// Registro nuevo con todos los campos en blanco, como `APPEND BLANK` de VFP
/// (experimento `docs/vfp/5c_altas.prg`): espacios en C, N, F, D y L; ceros
/// en I, B, Y, T, los punteros de memo y `_NullFlags`.
/// Registros vivos de `tabla` con `clave` en el tag `tag`, en orden del
/// índice: lo que recorre `SEEK` + `SCAN WHILE` con `SET DELETED ON`.
/// Un cambio de un registro ya preparado, a falta de escribirlo.
struct Pendiente {
    antes_crudo: Vec<u8>,
    antes: Registro,
    nuevo: Vec<u8>,
    memos: Vec<MemoPendiente>,
    claves: Vec<CambioClave>,
}

/// Una tabla hija en una cascada de update, con los hijos que cambian.
struct HijaCambio {
    nombre: String,
    h: Escritor,
    campo: crate::dbf::Campo,
    /// Bytes de la clave vieja del padre.
    vieja: Vec<u8>,
    hijos: Vec<HijoCambio>,
}

struct HijoCambio {
    numero: u32,
    antes: Vec<u8>,
    nuevo: Vec<u8>,
    claves: Vec<CambioClave>,
}

impl HijaCambio {
    fn claves_por_registro(&self) -> Vec<(u32, &[CambioClave])> {
        self.hijos
            .iter()
            .map(|x| (x.numero, x.claves.as_slice()))
            .collect()
    }
}

/// Hijos vivos (número y bytes, en orden físico) cuyo campo `campo` es igual
/// a la clave `vieja` con `SET EXACT OFF`, como el `SCAN FOR` del trigger de
/// update del asistente (mismo largo: bytes iguales). Busca por un tag cuya
/// expresión sea el campo o empiece por `campo+` (como `num_bol+cod_ser`);
/// si no hay, recorre la tabla. Lo encontrado se comprueba sobre los bytes.
fn hijos_con_clave(
    h: &Escritor,
    campo: &crate::dbf::Campo,
    expresion: &str,
    vieja: &[u8],
) -> Resultado<Vec<(u32, Vec<u8>)>> {
    let tabla = &h.tabla;
    let normal = |e: &str| e.replace(' ', "").to_ascii_uppercase();
    let expr = normal(expresion);
    let tag = tabla.indice()?.and_then(|i| {
        i.tags()
            .iter()
            .filter(|t| t.tag.filtro.is_none() && t.expresion.is_ok())
            .find(|t| {
                let e = normal(&t.tag.expresion);
                e == expr || e.starts_with(&format!("{expr}+"))
            })
            .map(|t| t.tag.nombre.clone())
    });
    let r = campo.desplazamiento..campo.desplazamiento + campo.longitud;
    let es_hijo = |b: &[u8]| b.first() != Some(&BANDERA_BORRADO) && b[r.clone()] == *vieja;
    let candidatos: Vec<u32> = match tag {
        Some(tag) => {
            let texto = tabla.codepage().decodificar(vieja);
            tabla
                .buscar(
                    crate::indice::Sobre::Tag(&tag),
                    &crate::indice::Criterio::Prefijo(texto),
                    crate::indice::ModoBusqueda::Indice,
                )?
                .registros
                .iter()
                .map(|x| x.numero)
                .collect()
        }
        None => (1..=tabla.len()).collect(),
    };
    let mut v: Vec<(u32, Vec<u8>)> = Vec::new();
    for trozo in candidatos.chunks(4096) {
        v.extend(tabla.crudos(trozo)?.into_iter().filter(|(_, b)| es_hijo(b)));
    }
    v.sort_by_key(|(n, _)| *n);
    Ok(v)
}

fn hijos_vivos(tabla: &Tabla, tag: &str, clave: &Valor) -> Resultado<Vec<u32>> {
    let b = tabla.buscar(
        crate::indice::Sobre::Tag(tag),
        &crate::indice::Criterio::Igual(clave.clone()),
        crate::indice::ModoBusqueda::Indice,
    )?;
    Ok(b.registros
        .iter()
        .filter(|r| !r.borrado)
        .map(|r| r.numero)
        .collect())
}

/// Cascadas de un trigger del DBC si es exactamente `<prefijo><tabla>()` y
/// su código es el del asistente RI de VFP 9; si no, el motivo (con `; `
/// delante) para añadirlo al mensaje de bloqueo.
fn trigger_ri(
    expr: &str,
    prefijo: &str,
    tabla: &str,
    ri: Option<&Result<crate::ri::Ri, String>>,
    buscar: impl for<'r> Fn(&'r crate::ri::Ri, &str) -> Option<&'r crate::ri::Trigger>,
) -> Result<Vec<crate::ri::Cascada>, String> {
    let esperado = format!("{prefijo}{tabla}()");
    if !expr.trim().eq_ignore_ascii_case(&esperado) {
        return Err(String::new());
    }
    match ri {
        None => Err("; el DBC no tiene procedimientos almacenados".into()),
        Some(Err(m)) => Err(format!("; {m}")),
        Some(Ok(r)) => match buscar(r, tabla) {
            None => Err(format!(
                "; no está el procedimiento {}",
                &esperado[..esperado.len() - 2]
            )),
            Some(Err(m)) => Err(format!("; {m}")),
            Some(Ok(c)) => Ok(c.clone()),
        },
    }
}

fn registro_en_blanco(cab: &Cabecera) -> Vec<u8> {
    let mut r = vec![b' '; cab.longitud_registro];
    for c in &cab.campos {
        let cero = matches!(
            c.tipo,
            TipoCampo::Entero
                | TipoCampo::Doble
                | TipoCampo::Moneda
                | TipoCampo::FechaHora
                | TipoCampo::NullFlags
        ) || (c.tipo == TipoCampo::Memo && c.longitud == 4);
        if cero {
            r[c.desplazamiento..c.desplazamiento + c.longitud].fill(0);
        }
    }
    r[0] = BANDERA_ACTIVO;
    r
}

/// Abre el FPT para escribir, o explica por qué sus memos no se pueden
/// cambiar.
/// Por qué el motor no puede mantener un tag, o `None` si puede.
/// Tags que el motor aún no mantiene. Los descendentes, `FOR` y `UNIQUE`
/// sí (lección 30); juntos, `FOR` y `UNIQUE` no se han medido.
fn no_mantenible(t: &TagIndice) -> Option<String> {
    if t.tag.tiene_filtro() && t.tag.es_unico() {
        Some("es UNIQUE con filtro FOR (pendiente de verificar contra VFP)".into())
    } else {
        None
    }
}

fn abrir_memo(tabla: &Tabla) -> (Option<Arc<ArchivoEscritura>>, Option<String>) {
    let hay_memos = tabla
        .cabecera()
        .campos
        .iter()
        .any(|c| c.tipo == TipoCampo::Memo);
    if !hay_memos {
        return (None, None);
    }
    let Some(m) = tabla.archivo_memo() else {
        return (None, Some("no se encontró el archivo memo".into()));
    };
    if m.formato != FormatoMemo::Fpt {
        return (None, Some("el memo es DBT (dBase), no FPT".into()));
    }
    if !m.anomalias.is_empty() {
        return (
            None,
            Some(format!("FPT con anomalías: {}", m.anomalias.join("; "))),
        );
    }
    match ArchivoEscritura::abrir(m.ruta()) {
        Ok(a) => (Some(Arc::new(a)), None),
        Err(e) => (
            None,
            Some(format!("no se pudo abrir el FPT para escribir: {e}")),
        ),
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
