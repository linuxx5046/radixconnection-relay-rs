//! Log de acceso: una línea por petición a la API pública, incluidos 404 y 400.
//!
//! Con `ACCESS_LOG=true` registra todas las peticiones en nivel INFO.
//! Sin él, registra igualmente en WARN las respuestas 4xx/5xx (incluidos 404 y 400).
//! Sirve para ver exactamente qué ruta y qué `method` usan la wallet y el dApp,
//! y desde dónde llegan (cabeceras de Cloudflare o del proxy).
//!
//! No registra cuerpos ni ids de sesión o canal: solo metadatos.

use std::net::SocketAddr;
use std::time::Instant;

use axum::extract::{ConnectInfo, Request};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;

/// Método RPC atendido (`sendRequest`, `get`, …), lo añade el handler a la respuesta.
#[derive(Clone, Copy)]
pub struct RpcMethod(pub &'static str);

pub async fn access_log(all: bool, req: Request, next: Next) -> Response {
    let start = Instant::now();
    let http_method = req.method().clone();
    let path = req.uri().path().to_owned();
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_string());
    let headers = req.headers();
    let client_ip = header(headers, "cf-connecting-ip")
        .or_else(|| {
            header(headers, "x-forwarded-for")
                .map(|v| v.split(',').next().unwrap_or("").trim().to_string())
        })
        .or(peer)
        .unwrap_or_default();
    let user_agent = header(headers, "user-agent").unwrap_or_default();
    let origin = header(headers, "origin").unwrap_or_default();
    let content_length = header(headers, "content-length").unwrap_or_default();

    let res = next.run(req).await;

    let status = res.status();
    let is_error = status.is_client_error() || status.is_server_error();
    if !all && !is_error {
        return res;
    }

    let rpc = res.extensions().get::<RpcMethod>().map_or("-", |m| m.0);
    let ms = (start.elapsed().as_secs_f64() * 1000.0 * 10.0).round() / 10.0;
    macro_rules! log_at {
        ($lvl:ident) => {
            tracing::$lvl!(
                target: "access",
                http_method = %http_method,
                path,
                rpc,
                status = status.as_u16(),
                ms,
                client_ip,
                origin,
                user_agent,
                content_length,
                "petición"
            )
        };
    }
    if is_error {
        log_at!(warn);
    } else {
        log_at!(info);
    }
    res
}

fn header(h: &HeaderMap, name: &str) -> Option<String> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.chars().take(256).collect())
}
