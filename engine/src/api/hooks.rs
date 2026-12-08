//! The person's hooks (`hooks`): read whole, and replaced whole.

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;

use super::{Answer, Body, INVALID_REQUEST, Refusal, Shared, ok};
use crate::hooks::{Hook, Refused};

pub fn routes() -> Router<std::sync::Arc<super::Engine>> {
    Router::new().route("/v1/hooks", get(list).put(replace))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HookList {
    hooks: Vec<Hook>,
}

async fn list(State(engine): Shared) -> Answer {
    ok(StatusCode::OK, json!({ "hooks": engine.events.hooks().list() }))
}

async fn replace(State(engine): Shared, Body(body): Body<HookList>) -> Answer {
    match engine.events.hooks().replace(body.hooks).await {
        Ok(hooks) => ok(StatusCode::OK, json!({ "hooks": hooks })),
        Err(Refused::Invalid) => Err(INVALID_REQUEST),
        Err(Refused::Unwritten(why)) => {
            eprintln!("murmello-engine: the hooks couldn't be kept: {why}");
            Err(Refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal_error"))
        }
    }
}
