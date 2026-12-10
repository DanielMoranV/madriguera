//! Servidor HTTP/JSON de Madriguera para la red local.
//!
//! Solo lectura. Cada cliente se identifica con un token y solo ve las
//! fuentes que tiene permitidas. Ver `docs/SERVIDOR.md`.

mod api;
pub mod bitacora;
pub mod config;
pub mod error;
pub mod estado;
mod exportar;
#[cfg(feature = "sql")]
pub mod sql;
mod vista;

use std::sync::Arc;
use std::time::Duration;

pub use api::app;
pub use estado::Estado;

/// Tarea que cierra periódicamente las tablas sin uso.
pub async fn cerrar_inactivas_periodicamente(estado: Arc<Estado>) {
    let cada = Duration::from_secs(estado.servidor.cerrar_inactivas_segundos.clamp(1, 15));
    let mut intervalo = tokio::time::interval(cada);
    loop {
        intervalo.tick().await;
        estado.cerrar_inactivas();
    }
}
