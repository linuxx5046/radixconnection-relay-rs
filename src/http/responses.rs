//! Construcción exacta de las respuestas OK del original (`routeHandler.ts`).

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;

use crate::api::ApiReply;
use crate::metrics::metrics;

/// Respuesta de un método válido: JSON (o vacía en las 201) con las cabeceras CORS del original.
pub fn api_reply(reply: ApiReply) -> Response {
    // responseSizeHistogram.observe(stringifiedData?.length || 0)
    metrics()
        .response_size
        .observe(reply.body.as_ref().map_or(0, String::len) as f64);

    let status = StatusCode::from_u16(reply.status).unwrap_or(StatusCode::OK);
    let body = match reply.body {
        Some(b) => Body::from(b),
        None => Body::empty(),
    };

    let mut res = Response::new(body);
    *res.status_mut() = status;
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("POST, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type"),
    );
    res
}

/// Texto plano como lo devuelve Bun para `new Response("...")`.
pub fn plain_text(status: StatusCode, body: String) -> Response {
    let mut res = Response::new(Body::from(body));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain;charset=utf-8"),
    );
    res
}
