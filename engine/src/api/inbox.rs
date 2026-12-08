//! What waits for the person on this computer (`GET /v1/inbox`), as `inbox.rs` gathers it.

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use serde_json::json;

use super::{Answer, Engine, Shared, ok};

pub fn routes() -> Router<Arc<Engine>> {
    Router::new().route("/v1/inbox", get(read))
}

async fn read(State(engine): Shared) -> Answer {
    ok(StatusCode::OK, json!({ "items": crate::inbox::items(&engine).await }))
}
