//! Índices compuestos `.cdx`.

mod archivo;
pub mod clave;
pub(crate) mod escritura;

pub use archivo::{ArchivoCdx, Control, TagCdx, OPCION_FOR, OPCION_NULOS, OPCION_UNICO};
