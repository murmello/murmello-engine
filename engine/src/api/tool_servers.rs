//! The tool servers the engine gives its agents (`tool_servers`): replaced whole by the app on this computer, listed
//! without their keys, and taken with them by an agent's own driver.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::json;

use super::{Answer, Body, INVALID_REQUEST, Refusal, Shared, agent_of, ok};
use crate::tokens::Caller;
use crate::tool_servers::ToolServer;

pub fn routes() -> Router<std::sync::Arc<super::Engine>> {
    Router::new().route("/v1/tool-servers", get(list).put(replace)).route("/v1/agents/{id}/tool-servers", get(take))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolServerList {
    servers: Vec<ToolServer>,
}

/// Where each is, and nothing it is reached with.
fn named(servers: Option<&[ToolServer]>) -> serde_json::Value {
    match servers {
        Some(servers) => {
            servers.iter().map(|server| json!({ "name": server.name, "url": server.url })).collect::<Vec<_>>().into()
        }
        None => serde_json::Value::Null,
    }
}

async fn list(State(engine): Shared) -> Answer {
    ok(StatusCode::OK, json!({ "servers": named(engine.tool_servers.given().as_deref()) }))
}

async fn replace(State(engine): Shared, Body(body): Body<ToolServerList>) -> Answer {
    if !engine.tool_servers.replace(body.servers) {
        return Err(INVALID_REQUEST);
    }
    ok(StatusCode::OK, json!({ "servers": named(engine.tool_servers.given().as_deref()) }))
}

/// Answered to the agent's own driver alone. The owner holds every scope, and the app's page asks as the owner: the
/// keys are not for it to read back.
async fn take(State(engine): Shared, Extension(caller): Extension<Caller>, Path(id): Path<String>) -> Answer {
    if caller.agent.as_deref() != Some(id.as_str()) {
        return Err(Refusal(StatusCode::FORBIDDEN, "forbidden"));
    }
    agent_of(&engine, &id)?;
    ok(StatusCode::OK, json!({ "servers": engine.tool_servers.given() }))
}
