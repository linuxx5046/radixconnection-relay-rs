//! Validación equivalente a los esquemas zod de `src/schemas.ts`.
//!
//! Reglas de zod que se replican:
//! - `z.object` exige un objeto JSON (no array, no null, no escalar).
//! - Las claves desconocidas se descartan sin error (zod no es `.strict()`).
//! - `z.string()` exige un string JSON: `null`, números, etc. fallan.
//! - `.optional()` acepta que la clave falte, pero si está debe ser string
//!   (`null` falla).
//! - `z.union` prueba las ramas en orden; la primera que encaja gana
//!   (relevante en `sendResponse`).
//! - Claves duplicadas: gana la última (como `JSON.parse`); `serde_json::Value` ya lo hace.

use serde_json::{Map, Value};

/// Petición v1 ya validada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V1Request {
    SendRequest { session_id: String, data: String },
    GetRequests { session_id: String },
    SendResponse { session_id: String, payload: ResponsePayload },
    GetResponses { session_id: String },
    SendHandshakeRequest { session_id: String, data: String },
    GetHandshakeRequest { session_id: String },
    SendHandshakeResponse { session_id: String, data: String },
    GetHandshakeResponse { session_id: String },
}

impl V1Request {
    pub fn method(&self) -> &'static str {
        match self {
            V1Request::SendRequest { .. } => "sendRequest",
            V1Request::GetRequests { .. } => "getRequests",
            V1Request::SendResponse { .. } => "sendResponse",
            V1Request::GetResponses { .. } => "getResponses",
            V1Request::SendHandshakeRequest { .. } => "sendHandshakeRequest",
            V1Request::GetHandshakeRequest { .. } => "getHandshakeRequest",
            V1Request::SendHandshakeResponse { .. } => "sendHandshakeResponse",
            V1Request::GetHandshakeResponse { .. } => "getHandshakeResponse",
        }
    }
}

/// Las dos ramas de `SendResponseBody`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResponsePayload {
    /// `SendSuccessResponseBody`: `publicKey` + `data` (un `error` extra se descarta).
    Success { public_key: String, data: String },
    /// `SendErrorResponseBody`: `error` (un `data` extra se descarta).
    Error { error: String },
}

/// Petición v2 ya validada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum V2Request {
    Set { channel_id: String, data: String },
    Get { channel_ids: Vec<String> },
}

impl V2Request {
    pub fn method(&self) -> &'static str {
        match self {
            V2Request::Set { .. } => "set",
            V2Request::Get { .. } => "get",
        }
    }
}

/// `GetRequestBody.channelIds: z.array(...).max(100)`
pub const MAX_CHANNEL_IDS: usize = 100;

/// `channelIdRegex = /^[0-9a-fA-F-]{32,64}$/`
pub fn is_valid_channel_id(s: &str) -> bool {
    (32..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// Límites adicionales (no existen en el original; 0 = desactivado).
#[derive(Debug, Clone, Copy, Default)]
pub struct ExtraLimits {
    pub max_session_id_len: usize,
}

/// Valida el cuerpo de `POST /api/v1`. `None` → 400 `Invalid request`.
pub fn parse_v1(body: &Value, limits: ExtraLimits) -> Option<V1Request> {
    let obj = body.as_object()?;
    let method = obj.get("method")?.as_str()?;
    let session_id = req_str(obj, "sessionId")?;

    if limits.max_session_id_len > 0 && session_id.len() > limits.max_session_id_len {
        return None;
    }
    let session_id = session_id.to_string();

    let req = match method {
        "sendRequest" => V1Request::SendRequest {
            session_id,
            data: req_str(obj, "data")?.to_string(),
        },
        "getRequests" => V1Request::GetRequests { session_id },
        "sendResponse" => {
            // Orden de la unión: primero la rama de éxito, luego la de error.
            let payload = match (req_str(obj, "publicKey"), req_str(obj, "data")) {
                (Some(pk), Some(data)) => ResponsePayload::Success {
                    public_key: pk.to_string(),
                    data: data.to_string(),
                },
                _ => ResponsePayload::Error {
                    error: req_str(obj, "error")?.to_string(),
                },
            };
            V1Request::SendResponse { session_id, payload }
        }
        "getResponses" => V1Request::GetResponses { session_id },
        "sendHandshakeRequest" => V1Request::SendHandshakeRequest {
            session_id,
            data: req_str(obj, "data")?.to_string(),
        },
        "getHandshakeRequest" => {
            opt_str_ok(obj, "data")?;
            V1Request::GetHandshakeRequest { session_id }
        }
        "sendHandshakeResponse" => V1Request::SendHandshakeResponse {
            session_id,
            data: req_str(obj, "data")?.to_string(),
        },
        "getHandshakeResponse" => {
            opt_str_ok(obj, "data")?;
            V1Request::GetHandshakeResponse { session_id }
        }
        _ => return None,
    };
    Some(req)
}

/// Valida el cuerpo de `POST /api/v2`. `None` → 400 `Invalid request`.
pub fn parse_v2(body: &Value) -> Option<V2Request> {
    let obj = body.as_object()?;
    match obj.get("method")?.as_str()? {
        "get" => {
            let arr = obj.get("channelIds")?.as_array()?;
            if arr.len() > MAX_CHANNEL_IDS {
                return None;
            }
            let channel_ids = arr
                .iter()
                .map(|v| v.as_str().filter(|s| is_valid_channel_id(s)).map(str::to_string))
                .collect::<Option<Vec<_>>>()?;
            Some(V2Request::Get { channel_ids })
        }
        "set" => {
            let channel_id = req_str(obj, "channelId").filter(|s| is_valid_channel_id(s))?;
            let data = req_str(obj, "data")?;
            Some(V2Request::Set {
                channel_id: channel_id.to_string(),
                data: data.to_string(),
            })
        }
        _ => None,
    }
}

/// `z.string()` obligatorio.
fn req_str<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)?.as_str()
}

/// `z.string().optional()`: `Some(())` si falta o es string; `None` si es otro tipo.
fn opt_str_ok(obj: &Map<String, Value>, key: &str) -> Option<()> {
    match obj.get(key) {
        None => Some(()),
        Some(Value::String(_)) => Some(()),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const L: ExtraLimits = ExtraLimits { max_session_id_len: 0 };

    #[test]
    fn channel_id_regex() {
        assert!(is_valid_channel_id(&"a".repeat(32)));
        assert!(is_valid_channel_id(&"A-".repeat(32)));
        assert!(is_valid_channel_id("123e4567-e89b-12d3-a456-426614174000"));
        assert!(!is_valid_channel_id(&"a".repeat(31)));
        assert!(!is_valid_channel_id(&"a".repeat(65)));
        assert!(!is_valid_channel_id(&format!("{}g", "a".repeat(32))));
        assert!(!is_valid_channel_id(&format!("{}\n", "a".repeat(32))));
    }

    #[test]
    fn v1_basic() {
        assert_eq!(
            parse_v1(&json!({"method":"sendRequest","sessionId":"","data":"x","extra":1}), L),
            Some(V1Request::SendRequest { session_id: "".into(), data: "x".into() })
        );
        assert_eq!(parse_v1(&json!({"method":"sendRequest","sessionId":"s"}), L), None);
        assert_eq!(parse_v1(&json!({"method":"sendRequest","sessionId":1,"data":"x"}), L), None);
        assert_eq!(parse_v1(&json!({"method":"random","sessionId":"s"}), L), None);
        assert_eq!(parse_v1(&json!([1]), L), None);
        assert_eq!(parse_v1(&json!(null), L), None);
    }

    #[test]
    fn v1_send_response_union_order() {
        // Éxito gana aunque también venga `error`.
        assert_eq!(
            parse_v1(&json!({"method":"sendResponse","sessionId":"s","publicKey":"p","data":"d","error":"e"}), L),
            Some(V1Request::SendResponse {
                session_id: "s".into(),
                payload: ResponsePayload::Success { public_key: "p".into(), data: "d".into() }
            })
        );
        // Sin publicKey → rama error, `data` descartado.
        assert_eq!(
            parse_v1(&json!({"method":"sendResponse","sessionId":"s","data":"d","error":"e"}), L),
            Some(V1Request::SendResponse {
                session_id: "s".into(),
                payload: ResponsePayload::Error { error: "e".into() }
            })
        );
        assert_eq!(parse_v1(&json!({"method":"sendResponse","sessionId":"s","data":"d"}), L), None);
    }

    #[test]
    fn v1_optional_data() {
        assert!(parse_v1(&json!({"method":"getHandshakeRequest","sessionId":"s"}), L).is_some());
        assert!(parse_v1(&json!({"method":"getHandshakeRequest","sessionId":"s","data":"x"}), L).is_some());
        assert!(parse_v1(&json!({"method":"getHandshakeRequest","sessionId":"s","data":null}), L).is_none());
    }

    #[test]
    fn v1_session_id_limit() {
        let l = ExtraLimits { max_session_id_len: 4 };
        assert!(parse_v1(&json!({"method":"getRequests","sessionId":"abcd"}), l).is_some());
        assert!(parse_v1(&json!({"method":"getRequests","sessionId":"abcde"}), l).is_none());
    }

    #[test]
    fn v2_rules() {
        let id = "0123456789abcdef0123456789abcdef";
        assert!(parse_v2(&json!({"method":"set","channelId":id,"data":"x"})).is_some());
        assert!(parse_v2(&json!({"method":"set","channelId":"short","data":"x"})).is_none());
        assert_eq!(
            parse_v2(&json!({"method":"get","channelIds":[]})),
            Some(V2Request::Get { channel_ids: vec![] })
        );
        let ok: Vec<_> = (0..100).map(|_| id).collect();
        assert!(parse_v2(&json!({"method":"get","channelIds":ok})).is_some());
        let too_many: Vec<_> = (0..101).map(|_| id).collect();
        assert!(parse_v2(&json!({"method":"get","channelIds":too_many})).is_none());
        assert!(parse_v2(&json!({"method":"get","channelIds":[id, "bad"]})).is_none());
        assert!(parse_v2(&json!({"method":"get","channelIds":id})).is_none());
    }
}
