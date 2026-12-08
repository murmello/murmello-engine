//! The Workspace agent: the person's side chat, an agent on the engine's own profile (`profiles::WORKSPACE`) that sees
//! and directs the other agents on this machine. An app asks for it (`POST /v1/workspace-agent`), and the engine
//! answers the one there is or makes one: every agent on that profile is one of these, and the newest that hasn't
//! ended is the chat. It works in a folder of its own in the engine's data, since it belongs to no project.
//!
//! What it does to the other agents it does through tools its driver gives it, which call the routes under
//! `/v1/agents/{id}/workspace/` with the driver's own token (`peer`), `{id}` being the Workspace agent itself: the
//! agents listed, one read with the latest of its conversation, a message sent to one, a new one started on a first
//! message, and a turn stopped. An agent on any other profile is refused `forbidden` there, and none of them reaches
//! another Workspace agent.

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

/// The handle a message of the Workspace agent's is from (the contract's `PromptSender.handle`).
const HANDLE: &str = "workspace";
/// How many of a conversation's latest entries are read when the query doesn't say, and the most.
const ENTRIES: usize = 30;
const MOST_ENTRIES: usize = 200;
/// The most characters of one entry that are read.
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

/// The Workspace agent there is: the newest on its profile that hasn't ended.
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

/// The Workspace agent a path names: any other agent's driver is refused.
fn workspace_agent(engine: &Engine, id: &str) -> Result<AgentRecord, Refusal> {
    let agent = agent_of(engine, id)?;
    if !on_workspace(&agent) {
        return Err(FORBIDDEN);
    }
    Ok(agent)
}

/// Another agent, as the Workspace agent reaches it: never one of its own kind.
fn other_agent(engine: &Engine, id: &str) -> Result<AgentRecord, Refusal> {
    let agent = agent_of(engine, id)?;
    if on_workspace(&agent) {
        return Err(AGENT_NOT_FOUND);
    }
    Ok(agent)
}

/// Who a message the Workspace agent sends is from, as the conversation it goes to says it.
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

/// How the log writes the kinds of entry that are read: what was said to the agent, what it replied, and each tool it
/// used. The rest of a conversation's log is passed over as text, never built into a value.
const TOLD: [&str; 3] = ["\"kind\":\"user\"", "\"kind\":\"message\"", "\"kind\":\"tool\""];

/// The latest `limit` of those entries in a conversation's log, the oldest first, each cut to `MOST_SAID` characters.
/// The whole log is gone through once, as `history` reads it; one that isn't there has none.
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

/// A logged event as the Workspace agent reads it: its kind, when, and its words (a tool's title).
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
    /// Its first message, which starts it working.
    text: String,
    name: Option<String>,
    /// In a worktree of the folder's repository, on a branch of its own, rather than in the folder itself.
    worktree: Option<bool>,
    /// The profile it is made on; absent for the person's own.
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
    // Made even when its first message didn't reach it: it is there to be sent to again.
    let agent = engine.store.agent(&agent.id).unwrap_or(agent);
    ok(StatusCode::CREATED, json!({ "agent": agent, "delivery": delivery.ok() }))
}

/// The turn another agent is in stopped, as the person's Stop does. `inTurn` says whether it was in one; `stopped`,
/// whether its conversation went idle in time.
async fn stop(State(engine): Shared, Param((id, other)): Param<(String, String)>) -> Answer {
    workspace_agent(&engine, &id)?;
    let agent = other_agent(&engine, &other)?;
    let in_turn = matches!(agent.state, AgentState::Running | AgentState::WaitingUser);
    let stopped = in_turn && drivers::answers(&agent.id).await && drivers::cancel_turn(&engine, &agent.id).await;
    ok(StatusCode::OK, json!({ "inTurn": in_turn, "stopped": stopped }))
}
