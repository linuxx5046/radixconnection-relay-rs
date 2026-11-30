//! Errores de la aplicación y su traducción EXACTA a respuestas HTTP.
//!
//! Compatibilidad con el original:
//! - 404 → `{"error":"Not Found"}` + `Content-Type: application/json`, sin CORS.
//! - 400 → `{"error":"Invalid request"}` + `Content-Type: application/json`, sin CORS.
//!
//! Respuestas nuevas (solo aparecen cuando se supera un límite configurable
//! o falla Redis; el original devolvía 413 desde nginx o un 500 de Bun):
//! - 413 → `{"error":"Payload Too Large"}`
//! - 429 → `{"error":"Too Many Requests"}`
//! - 500 → `{"error":"Internal Server Error"}` (nunca se filtran detalles internos)

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use thiserror::Error;

/// Cuerpos exactos. Son `&'static str` para que sean byte a byte los del original.
pub const BODY_NOT_FOUND: &str = r#"{"error":"Not Found"}"#;
pub const BODY_INVALID_REQUEST: &str = r#"{"error":"Invalid request"}"#;
pub const BODY_PAYLOAD_TOO_LARGE: &str = r#"{"error":"Payload Too Large"}"#;
pub const BODY_TOO_MANY_REQUESTS: &str = r#"{"error":"Too Many Requests"}"#;
pub const BODY_INTERNAL: &str = r#"{"error":"Internal Server Error"}"#;

#[derive(Debug, Error)]
pub enum AppError {
    /// Ruta o método HTTP no permitido.
    #[error("not found")]
    NotFound,
    /// JSON inválido, validación fallida o `method` desconocido.
    #[error("invalid request")]
    InvalidRequest,
    /// Cuerpo mayor que `MAX_BODY_BYTES`.
    #[error("payload too large")]
    PayloadTooLarge,
    /// Rate limit o tope de elementos por clave superado.
    #[error("too many requests: {0}")]
    TooManyRequests(&'static str),
    /// Error de Redis.
    #[error("redis: {0}")]
    Redis(#[from] redis::RedisError),
    /// Operación de Redis que superó `REDIS_COMMAND_TIMEOUT_MS`.
    #[error("redis timeout")]
    RedisTimeout,
    /// Cualquier otro fallo interno.
    #[error("internal: {0}")]
    Internal(String),
}

impl AppError {
    pub fn status(&self) -> StatusCode {
        match self {
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::InvalidRequest => StatusCode::BAD_REQUEST,
            AppError::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            AppError::TooManyRequests(_) => StatusCode::TOO_MANY_REQUESTS,
            AppError::Redis(_) | AppError::RedisTimeout | AppError::Internal(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        }
    }

    fn body(&self) -> &'static str {
        match self {
            AppError::NotFound => BODY_NOT_FOUND,
            AppError::InvalidRequest => BODY_INVALID_REQUEST,
            AppError::PayloadTooLarge => BODY_PAYLOAD_TOO_LARGE,
            AppError::TooManyRequests(_) => BODY_TOO_MANY_REQUESTS,
            AppError::Redis(_) | AppError::RedisTimeout | AppError::Internal(_) => BODY_INTERNAL,
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        // Los errores internos se registran con detalle; al cliente solo le llega el cuerpo genérico.
        match &self {
            AppError::Redis(_) | AppError::RedisTimeout | AppError::Internal(_) => {
                tracing::error!(error = %self, "error interno");
            }
            AppError::TooManyRequests(reason) => {
                tracing::debug!(reason, "petición limitada");
            }
            _ => {}
        }

        // Respuesta nueva en cada petición (el original reutilizaba el mismo objeto Response).
        let mut res = (self.status(), self.body()).into_response();
        res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        res
    }
}

pub type AppResult<T> = Result<T, AppError>;
