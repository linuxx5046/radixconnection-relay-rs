//! Lógica de las APIs v1 y v2 (equivalente a `controller.ts` + el `switch` de `router/index.ts`).

pub mod v1;
pub mod v2;
pub mod validate;

/// Resultado de un método: código HTTP y cuerpo JSON opcional ya serializado.
/// `body: None` → respuesta sin cuerpo (las 201 del original).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiReply {
    pub status: u16,
    pub body: Option<String>,
}

impl ApiReply {
    pub fn created() -> Self {
        ApiReply { status: 201, body: None }
    }

    pub fn ok(body: String) -> Self {
        ApiReply { status: 200, body: Some(body) }
    }
}
