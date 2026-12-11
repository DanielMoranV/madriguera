//! Errores de la API: código HTTP y cuerpo JSON `{"error", "mensaje"}`.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use madriguera::Error;
use serde_json::json;

#[derive(Debug)]
pub struct ErrorApi {
    pub estado: StatusCode,
    /// Identificador estable para que el cliente decida qué hacer.
    pub codigo: &'static str,
    pub mensaje: String,
}

impl ErrorApi {
    pub fn nuevo(estado: StatusCode, codigo: &'static str, mensaje: impl Into<String>) -> Self {
        Self {
            estado,
            codigo,
            mensaje: mensaje.into(),
        }
    }
    pub fn peticion(mensaje: impl Into<String>) -> Self {
        Self::nuevo(StatusCode::BAD_REQUEST, "peticion_invalida", mensaje)
    }
    pub fn interno(mensaje: impl Into<String>) -> Self {
        Self::nuevo(StatusCode::INTERNAL_SERVER_ERROR, "interno", mensaje)
    }
}

impl From<Error> for ErrorApi {
    fn from(e: Error) -> Self {
        let m = e.to_string();
        let (estado, codigo) = match e {
            Error::NoEncontrado { .. } => (StatusCode::NOT_FOUND, "no_encontrado"),
            Error::Es { ref fuente, .. } if fuente.kind() == std::io::ErrorKind::NotFound => {
                (StatusCode::NOT_FOUND, "no_encontrado")
            }
            Error::RegistroFueraDeRango { .. } => (StatusCode::NOT_FOUND, "registro_inexistente"),
            Error::Ambiguo { .. } => (StatusCode::CONFLICT, "nombre_ambiguo"),
            Error::Ocupado { .. } => (StatusCode::SERVICE_UNAVAILABLE, "ocupado"),
            Error::ArchivoCambio { .. } => (StatusCode::SERVICE_UNAVAILABLE, "archivo_cambio"),
            Error::BusquedaInvalida(_) => (StatusCode::BAD_REQUEST, "busqueda_invalida"),
            Error::ExpresionNoSoportada { .. } => {
                (StatusCode::BAD_REQUEST, "expresion_no_soportada")
            }
            Error::IndiceInvalido { .. } => (StatusCode::INTERNAL_SERVER_ERROR, "indice_invalido"),
            Error::IndiceInconsistente { .. } => {
                (StatusCode::INTERNAL_SERVER_ERROR, "indice_inconsistente")
            }
            Error::CabeceraInvalida { .. }
            | Error::MemoInvalido { .. }
            | Error::LecturaIncompleta { .. } => {
                (StatusCode::INTERNAL_SERVER_ERROR, "datos_invalidos")
            }
            Error::Configuracion(_) => (StatusCode::NOT_FOUND, "no_encontrado"),
            Error::Bloqueado { .. } => (StatusCode::SERVICE_UNAVAILABLE, "bloqueado"),
            Error::RegistroCambio { .. } => (StatusCode::CONFLICT, "registro_cambio"),
            Error::EscrituraNoPermitida { .. } => {
                (StatusCode::UNPROCESSABLE_ENTITY, "escritura_no_permitida")
            }
            Error::ValorNoValido { .. } => (StatusCode::BAD_REQUEST, "valor_no_valido"),
            Error::Auditoria { .. } => (StatusCode::INTERNAL_SERVER_ERROR, "auditoria"),
            Error::Relacion(_) => (StatusCode::BAD_REQUEST, "relacion_invalida"),
            _ => (StatusCode::INTERNAL_SERVER_ERROR, "interno"),
        };
        Self::nuevo(estado, codigo, m)
    }
}

impl IntoResponse for ErrorApi {
    fn into_response(self) -> Response {
        let mut r = (
            self.estado,
            Json(json!({ "error": self.codigo, "mensaje": self.mensaje })),
        )
            .into_response();
        if self.estado == StatusCode::SERVICE_UNAVAILABLE {
            // Bloqueos y cambios de archivo son momentáneos.
            r.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
        }
        r
    }
}
