use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::Arc;

use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::agents::{self, CreateRequest};
use super::messages::{self, When};
use super::{AGENT_NOT_FOUND, Answer, Body, Engine, INVALID_REQUEST, Params, Refusal, Shared, agent_of, ok};
use crate::drivers;
use crate::model::{AgentRecord, AgentState};
use crate::profiles::{self, RUNTIME, WORKSPACE, WORKSPACE_NAME};
use crate::tokens::Caller;

const FORBIDDEN: Refusal = Refusal(StatusCode::FORBIDDEN, "forbidden");
const PROFILE_FAILED: Refusal = Refusal(StatusCode::CONFLICT, "profile_failed");

const HANDLE: &str = "workspace";
const ENTRIES: usize = 30;
const MOST_ENTRIES: usize = 200;
const MOST_SAID: usize = 4000;

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/workspace-agent", post(open))
        .route("/v1/agents/{id}/workspace/agents", get(list).post(start))
        .route("/v1/agents/{id}/workspace/agents/{other}", get(read))
        .route("/v1/agents/{id}/workspace/agents/{other}/messages", post(send))
        .route("/v1/agents/{id}/workspace/agents/{other}/stop", post(stop))
}

fn on_workspace(agent: &AgentRecord) -> bool {
    agent.profile.as_deref() == Some(WORKSPACE)
}

fn current(engine: &Engine) -> Option<AgentRecord> {
    engine
        .store
        .agents()
        .into_iter()
        .filter(|agent| on_workspace(agent) && agent.state != AgentState::Ended)
        .max_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)))
}

async fn open(State(engine): Shared) -> Answer {
    if let Some(agent) = current(&engine) {
        return ok(StatusCode::OK, json!({ "agent": agent }));
    }
    profiles::keep_workspace(&engine.store, &engine.data).ok_or(PROFILE_FAILED)?;
    let folder = std::path::absolute(engine.data.join("workspace")).map_err(|_| PROFILE_FAILED)?;
    tokio::fs::create_dir_all(&folder).await.map_err(|_| PROFILE_FAILED)?;
    let asked = json!({ "runtime": RUNTIME, "folder": folder, "name": WORKSPACE_NAME, "profile": WORKSPACE });
    let asked: CreateRequest = serde_json::from_value(asked).map_err(|_| INVALID_REQUEST)?;
    let agent = agents::make(&engine, asked).await?;
    ok(StatusCode::CREATED, json!({ "agent": agent }))
}

fn workspace_agent(engine: &Engine, id: &str) -> Result<AgentRecord, Refusal> {
    let agent = agent_of(engine, id)?;
    if !on_workspace(&agent) {
        return Err(FORBIDDEN);
    }
    Ok(agent)
}

fn other_agent(engine: &Engine, id: &str) -> Result<AgentRecord, Refusal> {
    let agent = agent_of(engine, id)?;
    if on_workspace(&agent) {
        return Err(AGENT_NOT_FOUND);
    }
    Ok(agent)
}

fn sender(agent: &AgentRecord) -> Value {
    json!({ "agent": agent.id, "name": agent.name, "handle": HANDLE, "workspace": true })
}

async fn list(State(engine): Shared, Param(id): Param<String>) -> Answer {
    workspace_agent(&engine, &id)?;
    let (ended, agents): (Vec<AgentRecord>, Vec<AgentRecord>) = engine
        .store
        .agents()
        .into_iter()
        .filter(|agent| !on_workspace(agent))
        .partition(|agent| agent.state == AgentState::Ended);
    let profiles: Vec<Value> = engine
        .store
        .profiles()
        .into_iter()
        .filter(|profile| profile.id != WORKSPACE)
        .map(|profile| json!({ "id": profile.id, "name": profile.name }))
        .collect();
    ok(StatusCode::OK, json!({ "agents": agents, "ended": ended.len(), "profiles": profiles }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadQuery {
    limit: Option<usize>,
}

async fn read(
    State(engine): Shared,
    Param((id, other)): Param<(String, String)>,
    Params(query): Params<ReadQuery>,
) -> Answer {
    workspace_agent(&engine, &id)?;
    let agent = other_agent(&engine, &other)?;
    let limit = query.limit.unwrap_or(ENTRIES);
    if !(1..=MOST_ENTRIES).contains(&limit) {
        return Err(INVALID_REQUEST);
    }
    let log = drivers::folder(&engine, &agent.id).join("conversation").join("events.jsonl");
    let entries = tokio::task::spawn_blocking(move || latest(&log, limit)).await.unwrap_or_default();
    ok(StatusCode::OK, json!({ "agent": agent, "entries": entries }))
}

const TOLD: [&str; 3] = ["\"kind\":\"user\"", "\"kind\":\"message\"", "\"kind\":\"tool\""];

fn latest(log: &Path, limit: usize) -> Vec<Value> {
    let Ok(file) = std::fs::File::open(log) else { return Vec::new() };
    let mut kept: VecDeque<Value> = VecDeque::with_capacity(limit);
    for line in BufReader::new(file).split(b'\n').map_while(Result::ok) {
        let text = String::from_utf8_lossy(&line);
        if !TOLD.iter().any(|kind| text.contains(kind)) {
            continue;
        }
        let Some(entry) = serde_json::from_str::<Value>(&text).ok().as_ref().and_then(told) else { continue };
        if kept.len() == limit {
            kept.pop_front();
        }
        kept.push_back(entry);
    }
    kept.into()
}

fn told(event: &Value) -> Option<Value> {
    let (kind, text) = match event["kind"].as_str()? {
        "user" => ("user", event["text"].as_str()?),
        "message" => ("message", event["text"].as_str()?),
        "tool" => ("tool", event["title"].as_str()?),
        _ => return None,
    };
    let text = match text.char_indices().nth(MOST_SAID) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    };
    Some(json!({ "kind": kind, "at": event["at"], "text": text, "from": event["from"]["name"] }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendRequest {
    text: String,
    when: Option<When>,
}

async fn send(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param((id, other)): Param<(String, String)>,
    Body(request): Body<SendRequest>,
) -> Answer {
    messages::text_valid(&request.text)?;
    let from = workspace_agent(&engine, &id)?;
    let to = other_agent(&engine, &other)?;
    let message = messages::message_id();
    let when = request.when.unwrap_or_default();
    let delivery = messages::deliver(&engine, &to, &caller, &message, &request.text, when, Some(sender(&from))).await?;
    ok(StatusCode::ACCEPTED, json!({ "id": message, "delivery": delivery }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StartRequest {
    folder: String,
    text: String,
    name: Option<String>,
    worktree: Option<bool>,
    profile: Option<String>,
}

async fn start(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param(id): Param<String>,
    Body(request): Body<StartRequest>,
) -> Answer {
    messages::text_valid(&request.text)?;
    let from = workspace_agent(&engine, &id)?;
    let mut asked = json!({ "runtime": RUNTIME, "folder": request.folder });
    if let Some(name) = request.name {
        asked["name"] = json!(name);
    }
    if request.worktree == Some(true) {
        asked["worktree"] = json!({});
    }
    if let Some(profile) = request.profile {
        asked["profile"] = json!(profile);
    }
    let asked: CreateRequest = serde_json::from_value(asked).map_err(|_| INVALID_REQUEST)?;
    if asked.on_workspace_profile() {
        return Err(INVALID_REQUEST);
    }
    let agent = agents::make(&engine, asked).await?;
    let message = messages::message_id();
    let delivery =
        messages::deliver(&engine, &agent, &caller, &message, &request.text, When::default(), Some(sender(&from)))
            .await;
    let agent = engine.store.agent(&agent.id).unwrap_or(agent);
    ok(StatusCode::CREATED, json!({ "agent": agent, "delivery": delivery.ok() }))
}

async fn stop(State(engine): Shared, Param((id, other)): Param<(String, String)>) -> Answer {
    workspace_agent(&engine, &id)?;
    let agent = other_agent(&engine, &other)?;
    let in_turn = matches!(agent.state, AgentState::Running | AgentState::WaitingUser);
    let stopped = in_turn && drivers::answers(&agent.id).await && drivers::cancel_turn(&engine, &agent.id).await;
    ok(StatusCode::OK, json!({ "inTurn": in_turn, "stopped": stopped }))
}
