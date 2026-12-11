//! # Madriguera
//!
//! Motor para leer y manipular tablas Visual FoxPro (DBF, FPT, CDX, DBC)
//! en disco local o en una carpeta compartida de la red local, desde Windows
//! o Linux.
//!
//! Estado: lectura de tablas DBF, memos FPT/DBT e índices CDX (búsqueda
//! exacta, por rango y por prefijo, verificada contra los datos), y
//! configuración de varias fuentes. Ver `docs/DISENO.md`.
//!
//! ```no_run
//! use madriguera::Tabla;
//!
//! let tabla = Tabla::abrir("/datos/clientes.dbf")?;
//! for registro in tabla.recorrer().sin_borrados() {
//!     let registro = registro?;
//!     println!("{} {:?}", registro.numero, registro.valor("NOMBRE"));
//! }
//! # Ok::<(), madriguera::Error>(())
//! ```

#[cfg(feature = "arrow")]
pub mod arrow;
pub mod auditoria;
pub mod bloqueo;
pub mod cdx;
pub mod codepage;
pub mod dbc;
pub mod dbf;
pub mod error;
pub mod es;
pub mod escritura;
pub mod expr;
pub mod fuentes;
pub mod indice;
pub mod memo;
pub mod relaciones;
pub mod ri;

pub use auditoria::Auditoria;
pub use cdx::Control;
pub use codepage::Codepage;
pub use dbc::Dbc;
pub use dbf::{OpcionesApertura, Registro, Tabla, Valor};
pub use error::{Error, Resultado};
pub use escritura::{Alta, BajaEnCascada, Cambio, Ejecucion, Escritor, TratoNulo};
pub use fuentes::Configuracion;
pub use indice::{Busqueda, Criterio, Indice, ModoBusqueda, Sobre, Via};
pub use relaciones::{Direccion, Relacion};
