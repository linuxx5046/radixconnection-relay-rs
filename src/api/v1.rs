//! API v1 (`POST /api/v1`). Mismas claves de Redis y mismos cuerpos que el original.
//!
//! | method                  | clave Redis                      | respuesta                     |
//! |-------------------------|----------------------------------|-------------------------------|
//! | `sendRequest`           | `{sessionId}:requests` (set)     | 201 vacío                     |
//! | `getRequests`           | `{sessionId}:requests`           | 200 `string[]`                |
//! | `sendResponse`          | `{sessionId}:responses` (set)    | 201 vacío                     |
//! | `getResponses`          | `{sessionId}:responses`          | 200 array de objetos          |
//! | `sendHandshakeRequest`  | `{sessionId}:handshake:request`  | 201 vacío                     |
//! | `getHandshakeRequest`   | `{sessionId}:handshake:request`  | 200 `{"publicKey":..}` o `{}` |
//! | `sendHandshakeResponse` | `{sessionId}:handshake:response` | 201 vacío                     |
//! | `getHandshakeResponse`  | `{sessionId}:handshake:response` | 200 `{"publicKey":..}` o `{}` |

use serde::Serialize;

use super::ApiReply;
use super::validate::{ResponsePayload, V1Request};
use crate::error::{AppError, AppResult};
use crate::metrics::metrics;
use crate::store::Store;

/// Valor guardado en `{sessionId}:responses`.
/// Es exactamente `JSON.stringify({ sessionId, data, publicKey, error })` del original:
/// mismo orden de claves y sin las que son `undefined`.
#[derive(Serialize)]
struct StoredResponse<'a> {
    #[serde(rename = "sessionId")]
    session_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<&'a str>,
    #[serde(rename = "publicKey", skip_serializing_if = "Option::is_none")]
    public_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

/// Cuerpo de `getHandshake*`: `{"publicKey":"..."}` o `{}` si no hay valor.
#[derive(Serialize)]
struct HandshakeBody<'a> {
    #[serde(rename = "publicKey", skip_serializing_if = "Option::is_none")]
    public_key: Option<&'a str>,
}

pub async fn handle(store: &Store, req: V1Request) -> AppResult<ApiReply> {
    let m = metrics();
    match req {
        V1Request::SendRequest { session_id, data } => {
            m.add_request.inc();
            store.add_item(&format!("{session_id}:requests"), &data).await?;
            Ok(ApiReply::created())
        }

        V1Request::GetRequests { session_id } => {
            m.get_requests.inc();
            let items = store.take_items(&format!("{session_id}:requests")).await?;
            Ok(ApiReply::ok(to_json(&items)?))
        }

        V1Request::SendResponse { session_id, payload } => {
            m.add_response.inc();
            let stored = match &payload {
                ResponsePayload::Success { public_key, data } => StoredResponse {
                    session_id: &session_id,
                    data: Some(data),
                    public_key: Some(public_key),
                    error: None,
                },
                ResponsePayload::Error { error } => StoredResponse {
                    session_id: &session_id,
                    data: None,
                    public_key: None,
                    error: Some(error),
                },
            };
            store
                .add_item(&format!("{session_id}:responses"), &to_json(&stored)?)
                .await?;
            Ok(ApiReply::created())
        }

        V1Request::GetResponses { session_id } => {
            m.get_responses.inc();
            let items = store.take_items(&format!("{session_id}:responses")).await?;
            Ok(ApiReply::ok(join_json_values(&items)?))
        }

        V1Request::SendHandshakeRequest { session_id, data } => {
            m.add_handshake_request.inc();
            store
                .set_value(&format!("{session_id}:handshake:request"), &data)
                .await?;
            Ok(ApiReply::created())
        }

        V1Request::GetHandshakeRequest { session_id } => {
            m.get_handshake_request.inc();
            let v = store
                .take_value(&format!("{session_id}:handshake:request"))
                .await?;
            Ok(ApiReply::ok(to_json(&HandshakeBody { public_key: v.as_deref() })?))
        }

        V1Request::SendHandshakeResponse { session_id, data } => {
            m.add_handshake_response.inc();
            store
                .set_value(&format!("{session_id}:handshake:response"), &data)
                .await?;
            Ok(ApiReply::created())
        }

        V1Request::GetHandshakeResponse { session_id } => {
            m.get_handshake_response.inc();
            let v = store
                .take_value(&format!("{session_id}:handshake:response"))
                .await?;
            Ok(ApiReply::ok(to_json(&HandshakeBody { public_key: v.as_deref() })?))
        }
    }
}

fn to_json<T: Serialize + ?Sized>(v: &T) -> AppResult<String> {
    serde_json::to_string(v).map_err(|e| AppError::Internal(format!("serializando JSON: {e}")))
}

/// Equivalente a `JSON.stringify(data.map(d => JSON.parse(d)))`.
///
/// Los valores guardados ya son salida de `JSON.stringify` (del original o nuestra),
/// así que re-serializarlos daría los mismos bytes: se unen tal cual, tras comprobar
/// que cada uno es JSON válido (si no, 500, igual que el `JSON.parse` del original).
fn join_json_values(items: &[String]) -> AppResult<String> {
    let mut out = String::with_capacity(items.iter().map(|s| s.len() + 1).sum::<usize>() + 2);
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        serde_json::from_str::<serde::de::IgnoredAny>(item)
            .map_err(|e| AppError::Internal(format!("respuesta guardada no es JSON: {e}")))?;
        if i > 0 {
            out.push(',');
        }
        out.push_str(item.trim());
    }
    out.push(']');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_response_matches_js() {
        let ok = StoredResponse {
            session_id: "s",
            data: Some("d"),
            public_key: Some("p"),
            error: None,
        };
        assert_eq!(to_json(&ok).unwrap(), r#"{"sessionId":"s","data":"d","publicKey":"p"}"#);
        let err = StoredResponse {
            session_id: "s",
            data: None,
            public_key: None,
            error: Some("e"),
        };
        assert_eq!(to_json(&err).unwrap(), r#"{"sessionId":"s","error":"e"}"#);
    }

    #[test]
    fn handshake_body() {
        assert_eq!(to_json(&HandshakeBody { public_key: None }).unwrap(), "{}");
        assert_eq!(
            to_json(&HandshakeBody { public_key: Some("k") }).unwrap(),
            r#"{"publicKey":"k"}"#
        );
    }

    #[test]
    fn join_values() {
        assert_eq!(join_json_values(&[]).unwrap(), "[]");
        assert_eq!(
            join_json_values(&[r#"{"a":1}"#.into(), r#"{"b":2}"#.into()]).unwrap(),
            r#"[{"a":1},{"b":2}]"#
        );
        assert!(join_json_values(&["no json".into()]).is_err());
    }
}
