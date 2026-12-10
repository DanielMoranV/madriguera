//! Errores del motor.

use std::path::PathBuf;

/// Resultado con el error del motor.
pub type Resultado<T> = std::result::Result<T, Error>;

/// Errores que puede devolver el motor.
///
/// Los datos dañados dentro de un campo **no** producen un error: se devuelven
/// como [`crate::Valor::Invalido`] para que una sola fecha corrupta no tumbe la
/// lectura de una tabla entera. Los errores de este tipo son estructurales:
/// archivos que no se pueden abrir o cuya cabecera no tiene sentido.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("error de E/S en {ruta}: {fuente}")]
    Es {
        ruta: PathBuf,
        #[source]
        fuente: std::io::Error,
    },

    /// SMB aplica los bloqueos de forma obligatoria: un rango bloqueado por
    /// otro proceso puede hacer fallar incluso una lectura con `EACCES`/`EPERM`.
    /// No es un problema de permisos del usuario: hay que reintentar.
    #[error("{ruta} está ocupado por otro proceso (bloqueo SMB); reintentar")]
    Ocupado { ruta: PathBuf },

    #[error("{ruta}: lectura incompleta en offset {offset} (esperados {esperados} bytes, leídos {leidos})")]
    LecturaIncompleta {
        ruta: PathBuf,
        offset: u64,
        esperados: usize,
        leidos: usize,
    },

    #[error("{ruta}: cabecera DBF inválida: {motivo}")]
    CabeceraInvalida { ruta: PathBuf, motivo: String },

    #[error("{ruta}: archivo memo inválido: {motivo}")]
    MemoInvalido { ruta: PathBuf, motivo: String },

    #[error("{ruta} cambió mientras se leía")]
    ArchivoCambio { ruta: PathBuf },

    #[error("no existe {nombre} en {carpeta}")]
    NoEncontrado { carpeta: PathBuf, nombre: String },

    /// En un sistema de archivos que distingue mayúsculas pueden coexistir
    /// `X.FPT` y `X.fpt`. Elegir uno al azar haría que dos procesos lean
    /// archivos distintos, así que se rechaza.
    #[error("{nombre} es ambiguo en {carpeta}: {candidatos:?}")]
    Ambiguo {
        carpeta: PathBuf,
        nombre: String,
        candidatos: Vec<String>,
    },

    #[error("registro {numero} fuera de rango (la tabla tiene {total})")]
    RegistroFueraDeRango { numero: u32, total: u32 },

    /// La estructura del índice no tiene sentido (página fuera del archivo,
    /// compresión imposible, ciclo en el árbol...). El índice no se usa.
    #[error("{ruta}: índice CDX inválido: {motivo}")]
    IndiceInvalido { ruta: PathBuf, motivo: String },

    /// El índice es legible pero no corresponde a los datos: una entrada
    /// apunta a un registro cuya clave no coincide. Puede ser un índice
    /// desactualizado o corrupto, o una colación/codificación que el motor
    /// aún no reproduce. Nunca se devuelven resultados en este caso.
    #[error("{ruta}: el índice no coincide con los datos: {motivo}")]
    IndiceInconsistente { ruta: PathBuf, motivo: String },

    /// La expresión de un índice o filtro usa algo que el evaluador no
    /// soporta todavía.
    #[error("expresión no soportada {expresion:?}: {motivo}")]
    ExpresionNoSoportada { expresion: String, motivo: String },

    /// Petición de búsqueda imposible (campo inexistente, tipo incompatible...).
    #[error("búsqueda no válida: {0}")]
    BusquedaInvalida(String),

    #[error("codepage no soportada: {0}")]
    CodepageNoSoportada(String),

    #[error("configuración inválida: {0}")]
    Configuracion(String),
}

impl Error {
    /// Error al abrir o listar: un `EACCES` aquí sí es un problema de permisos.
    pub(crate) fn de_es(ruta: impl Into<PathBuf>, fuente: std::io::Error) -> Self {
        let ruta = ruta.into();
        if es_violacion_compartida(&fuente) {
            Error::Ocupado { ruta }
        } else {
            Error::Es { ruta, fuente }
        }
    }

    /// Error al leer un archivo ya abierto: sobre SMB, `EACCES`/`EPERM`
    /// significa que otro proceso tiene bloqueado ese rango de bytes.
    pub(crate) fn de_es_lectura(ruta: impl Into<PathBuf>, fuente: std::io::Error) -> Self {
        let ruta = ruta.into();
        let bloqueo_unix = cfg!(unix) && matches!(fuente.raw_os_error(), Some(1) | Some(13));
        if bloqueo_unix || es_violacion_compartida(&fuente) {
            Error::Ocupado { ruta }
        } else {
            Error::Es { ruta, fuente }
        }
    }
}

/// Windows: `ERROR_SHARING_VIOLATION` (32) y `ERROR_LOCK_VIOLATION` (33).
fn es_violacion_compartida(e: &std::io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(32) | Some(33))
}
