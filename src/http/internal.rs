//! Servidor interno (`metrics/internal-server.ts`): cualquier método HTTP.
//! - `/`        → 200 `OK` (siempre, como el original; lo usan liveness/readiness).
//! - `/metrics` → 200 exposición Prometheus.
//! - resto      → 404 `{"error":"Not Found"}`.

use axum::Router;
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::any;

use super::responses::plain_text;
use crate::error::AppError;
use crate::metrics::metrics;

pub fn internal_router() -> Router {
    Router::new()
        .route("/", any(health))
        .route("/metrics", any(metrics_handler))
        .fallback(any(|| async { AppError::NotFound }))
}

async fn health() -> Response {
    plain_text(StatusCode::OK, "OK".to_string())
}

async fn metrics_handler() -> Response {
    // Mismo Content-Type que devolvía Bun para un string; Prometheus lo acepta.
    plain_text(StatusCode::OK, metrics().render())
}
