//! The folders on this computer what the person typed could become (`/v1/folders`), as `folders.rs` finds them: for
//! choosing where a new agent works, on whichever machine it will run.

use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use axum::routing::get;
use serde::Deserialize;

use super::{Answer, Engine, INVALID_REQUEST, Params, Refusal, ok};
use crate::folders;

/// The longest text asked about, in bytes.
const TYPED_LIMIT: usize = 4096;

pub fn routes() -> Router<Arc<Engine>> {
    Router::new().route("/v1/folders", get(find))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindQuery {
    q: Option<String>,
}

async fn find(Params(query): Params<FindQuery>) -> Answer {
    let typed = query.q.unwrap_or_default();
    if typed.len() > TYPED_LIMIT || typed.contains('\0') {
        return Err(INVALID_REQUEST);
    }
    let found = tokio::task::spawn_blocking(move || folders::find(&typed))
        .await
        .map_err(|_| Refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal_error"))?;
    ok(StatusCode::OK, serde_json::to_value(found).unwrap_or_default())
}
