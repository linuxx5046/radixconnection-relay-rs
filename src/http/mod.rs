//! Servidores HTTP: API pública (`/api/v1`, `/api/v2`) e interno (`/`, `/metrics`).
//!
//! La API pública replica `router/index.ts`:
//! 1. Solo `POST` y solo `pathname` `/api/v1` o `/api/v2` (la query se ignora).
//!    Extensión respecto al original: también se aceptan con barra final (`/api/v1/`,
//!    `/api/v2/`), porque la wallet Android envía a la URL configurada tal cual y una
//!    barra final en el ajuste del relay hacía que el original respondiera 404.
//!    Todo lo demás, incluido `OPTIONS`, → 404 `{"error":"Not Found"}`.
//! 2. El cuerpo se parsea como JSON sin mirar `Content-Type`
//!    (los navegadores envían peticiones "simples" sin preflight).
//! 3. JSON inválido o validación fallida → 400 `{"error":"Invalid request"}`.
//!
//! Añadidos de seguridad (configurables):
//! - Cuerpo mayor que `MAX_BODY_BYTES` → 413 (en prod ya lo hacía nginx).
//! - Tiempo máximo por petición `REQUEST_TIMEOUT_MS` → 408 (evita slowloris).

mod access_log;
mod internal;
mod ratelimit;
pub mod responses;

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use tower_http::timeout::TimeoutLayer;

use crate::api::validate::{ExtraLimits, parse_v1, parse_v2};
use crate::api::{v1, v2};
use crate::config::Config;
use crate::error::AppError;
use crate::metrics::metrics;
use crate::store::Store;

pub use internal::internal_router;

struct AppState {
    store: Store,
    max_body_bytes: usize,
    extra: ExtraLimits,
}

#[derive(Clone, Copy)]
enum Api {
    V1,
    V2,
}

pub fn public_router(config: &Config, store: Store) -> Router {
    let state = Arc::new(AppState {
        store,
        max_body_bytes: config.limits.max_body_bytes,
        extra: ExtraLimits {
            max_session_id_len: config.limits.max_session_id_len,
        },
    });

    let mut router = Router::new()
        // Un único handler para todo: así controlamos método y ruta exactamente
        // como el original (axum, por ejemplo, devolvería 405 en vez de 404).
        .fallback(handle)
        .with_state(state)
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            config.http.request_timeout,
        ));

    // MAX_CONCURRENT_REQUESTS (0 = sin límite): las peticiones de más esperan turno,
    // dentro del REQUEST_TIMEOUT_MS de arriba.
    if config.http.max_concurrent_requests > 0 {
        router = router.layer(tower::limit::ConcurrencyLimitLayer::new(
            config.http.max_concurrent_requests,
        ));
    }

    // Rate limit por IP (RATE_LIMIT_PER_SEC, 0 = desactivado). Va por fuera del
    // timeout y la concurrencia para rechazar pronto, y por dentro del log de acceso
    // para que los 429 queden registrados.
    if let Some(limiter) = ratelimit::RateLimiter::new(
        config.limits.rate_limit_per_sec,
        config.limits.rate_limit_burst,
        config.limits.trust_proxy_headers,
    ) {
        router = router.layer(axum::middleware::from_fn(move |req, next| {
            ratelimit::rate_limit(limiter.clone(), req, next)
        }));
    }

    // Siempre activo: con ACCESS_LOG=true registra todas las peticiones (INFO);
    // sin él, solo las respuestas de error 4xx/5xx (WARN), para que nunca pasen inadvertidas.
    let all = config.http.access_log;
    router.layer(axum::middleware::from_fn(move |req, next| {
        access_log::access_log(all, req, next)
    }))
}

async fn handle(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let api = match (req.method(), req.uri().path()) {
        (&Method::POST, "/api/v1" | "/api/v1/") => Api::V1,
        (&Method::POST, "/api/v2" | "/api/v2/") => Api::V2,
        _ => return AppError::NotFound.into_response(),
    };
    let path = req.uri().path().to_owned();

    match process(&state, api, req.into_body()).await {
        Ok(res) => res,
        Err(e) => {
            tracing::debug!(path, status = e.status().as_u16(), "petición rechazada");
            e.into_response()
        }
    }
}

async fn process(state: &AppState, api: Api, body: Body) -> Result<Response, AppError> {
    let bytes = read_body(body, state.max_body_bytes).await?;

    // requestSizeHistogram (bytes reales del cuerpo).
    metrics().request_size.observe(bytes.len() as f64);

    let json = parse_json(&bytes).ok_or(AppError::InvalidRequest)?;

    let (method, reply) = match api {
        Api::V1 => {
            let req = parse_v1(&json, state.extra).ok_or(AppError::InvalidRequest)?;
            let method = req.method();
            (method, v1::handle(&state.store, req).await?)
        }
        Api::V2 => {
            let req = parse_v2(&json).ok_or(AppError::InvalidRequest)?;
            let method = req.method();
            (method, v2::handle(&state.store, req).await?)
        }
    };

    tracing::debug!(
        path = match api { Api::V1 => "/api/v1", Api::V2 => "/api/v2" },
        method,
        status = reply.status,
        "petición atendida"
    );
    let mut res = responses::api_reply(reply);
    res.extensions_mut().insert(access_log::RpcMethod(method));
    Ok(res)
}

/// Lee el cuerpo completo con tope de tamaño.
async fn read_body(body: Body, limit: usize) -> Result<axum::body::Bytes, AppError> {
    let limit = if limit == 0 { usize::MAX } else { limit };
    axum::body::to_bytes(body, limit).await.map_err(|e| {
        if is_length_limit(&e) {
            AppError::PayloadTooLarge
        } else {
            // Conexión cortada a mitad de cuerpo: igual que un JSON inválido en el original.
            AppError::InvalidRequest
        }
    })
}

fn is_length_limit(e: &axum::Error) -> bool {
    let mut src: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = src {
        if err.is::<http_body_util::LengthLimitError>() {
            return true;
        }
        src = err.source();
    }
    false
}

/// Equivalente a `await request.json()`:
/// - Bytes UTF-8 inválidos se sustituyen por U+FFFD (como TextDecoder), no dan error.
/// - Se ignora un BOM inicial.
/// - Se acepta cualquier valor JSON de nivel superior; la validación decide después.
fn parse_json(bytes: &[u8]) -> Option<serde_json::Value> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    serde_json::from_str(text).ok()
}
