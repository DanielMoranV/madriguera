//! Protocolo PostgreSQL: consultas SQL sobre las fuentes y escritura en las
//! de pruebas (`INSERT`, `UPDATE`, `DELETE`),
//! con DataFusion, desde psql, DBeaver, Power BI, Laravel (`pgsql`)…
//!
//! Usuario: el nombre del cliente; contraseña: su token. Mismos permisos
//! por fuente y campos ocultos que la API HTTP.

mod conexion;
mod escritura;
mod proveedor;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use datafusion_postgres::pgwire::tokio::process_socket;
use tokio::net::TcpListener;

use crate::bitacora;
use crate::estado::Estado;

pub use conexion::{sesion, CATALOGO};

/// Acepta conexiones PostgreSQL hasta que se aborte la tarea.
pub async fn servir(
    estado: Arc<Estado>,
    direccion: SocketAddr,
    tls: Option<(&Path, &Path)>,
) -> Result<(), String> {
    let aceptador = match tls {
        Some((cert, clave)) => Some(aceptador_tls(cert, clave)?),
        None => None,
    };
    let manejadores = Arc::new(conexion::Manejadores::nuevos(estado, aceptador.is_some()));
    let escucha = TcpListener::bind(direccion)
        .await
        .map_err(|e| format!("no se pudo escuchar en {direccion}: {e}"))?;
    bitacora::escribir(format_args!(
        "protocolo PostgreSQL en {direccion}{}",
        if aceptador.is_some() {
            " (SSL obligatorio)"
        } else {
            ""
        }
    ));
    loop {
        let (socket, _) = match escucha.accept().await {
            Ok(x) => x,
            Err(e) => {
                bitacora::escribir(format_args!("sql: error al aceptar: {e}"));
                continue;
            }
        };
        let m = Arc::clone(&manejadores);
        let a = aceptador.clone();
        tokio::spawn(async move {
            let _ = process_socket(socket, a, m).await;
        });
    }
}

fn aceptador_tls(
    cert: &Path,
    clave: &Path,
) -> Result<datafusion_postgres::pgwire::tokio::TlsAcceptor, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let certs = CertificateDer::pem_file_iter(cert)
        .and_then(|i| i.collect::<Result<Vec<_>, _>>())
        .map_err(|e| format!("certificado {}: {e}", cert.display()))?;
    let clave = PrivateKeyDer::from_pem_file(clave)
        .map_err(|e| format!("clave {}: {e}", clave.display()))?;
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .and_then(|b| b.with_no_client_auth().with_single_cert(certs, clave))
    .map_err(|e| format!("TLS: {e}"))?;
    Ok(datafusion_postgres::pgwire::tokio::TlsAcceptor::from(
        Arc::new(config),
    ))
}
