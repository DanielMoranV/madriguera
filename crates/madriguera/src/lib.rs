//! # Madriguera
//!
//! Motor para leer y manipular tablas Visual FoxPro (DBF, FPT, CDX, DBC)
//! en disco local o en una carpeta compartida de la red local, desde Windows
//! o Linux.
//!
//! Estado: fase 1, lectura de tablas DBF y memos FPT/DBT, y configuración
//! de varias fuentes. Los índices CDX llegan en la fase siguiente. Ver
//! `docs/DISENO.md`.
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

pub mod codepage;
pub mod dbf;
pub mod error;
pub mod es;
pub mod fuentes;
pub mod memo;

pub use codepage::Codepage;
pub use dbf::{OpcionesApertura, Registro, Tabla, Valor};
pub use error::{Error, Resultado};
pub use fuentes::Configuracion;
