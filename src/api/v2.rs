//! API v2 (`POST /api/v2`).
//!
//! - `set`: SADD `{channelId}` + EXPIRE → 201 vacío.
//! - `get`: por cada `channelId` (≤ 100), lectura destructiva → 200
//!   `[{"channelId":"..","data":[..]}]`, en el orden pedido y omitiendo los vacíos.

use serde::Serialize;

use super::ApiReply;
use super::validate::V2Request;
use crate::error::{AppError, AppResult};
use crate::metrics::metrics;
use crate::store::Store;

#[derive(Serialize)]
struct ChannelData<'a> {
    #[serde(rename = "channelId")]
    channel_id: &'a str,
    data: &'a [String],
}

pub async fn handle(store: &Store, req: V2Request) -> AppResult<ApiReply> {
    let m = metrics();
    match req {
        V2Request::Set { channel_id, data } => {
            m.set_data.inc();
            store.add_item(&channel_id, &data).await?;
            Ok(ApiReply::created())
        }
        V2Request::Get { channel_ids } => {
            m.get_data.inc();
            let results = store.take_items_many(&channel_ids).await?;
            let out: Vec<ChannelData<'_>> = channel_ids
                .iter()
                .zip(results.iter())
                .filter(|(_, data)| !data.is_empty())
                .map(|(id, data)| ChannelData { channel_id: id, data })
                .collect();
            let body = serde_json::to_string(&out)
                .map_err(|e| AppError::Internal(format!("serializando JSON: {e}")))?;
            Ok(ApiReply::ok(body))
        }
    }
}
