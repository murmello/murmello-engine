use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::agents::{self, CreateRequest};
use super::messages::{self, When};
use super::{AGENT_NOT_FOUND, Answer, Body, Engine, INVALID_REQUEST, Params, Refusal, Shared, agent_of, ok};
use crate::drivers;
use crate::model::{AgentRecord, AgentState};
use crate::profiles::{self, RUNTIME, WORKSPACE, WORKSPACE_NAME};
use crate::tokens::Caller;

const FORBIDDEN: Refusal = Refusal(StatusCode::FORBIDDEN, "forbidden");
const PROFILE_FAILED: Refusal = Refusal(StatusCode::CONFLICT, "profile_failed");

const PROGRAM_INSTRUCTIONS: &str = include_str!("../workspace-terminal.md");
const INSTRUCTIONS_IN: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
const TOOL_SERVERS_IN: &str = ".mcp.json";
const TOOL_SERVER: &str = "murmello";

static OPENING: Mutex<()> = Mutex::const_new(());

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

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenRequest {
    command: Option<Vec<String>>,
}

async fn open(State(engine): Shared, body: axum::body::Bytes) -> Answer {
    let asked: OpenRequest = if body.is_empty() {
        OpenRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| INVALID_REQUEST)?
    };
    let _alone = OPENING.lock().await;
    match asked.command {
        Some(command) => open_program(&engine, command).await,
        None => open_conversation(&engine).await,
    }
}

async fn own_folder(engine: &Engine) -> Result<PathBuf, Refusal> {
    let folder = std::path::absolute(engine.data.join("workspace")).map_err(|_| PROFILE_FAILED)?;
    tokio::fs::create_dir_all(&folder).await.map_err(|_| PROFILE_FAILED)?;
    Ok(folder)
}

async fn open_conversation(engine: &Arc<Engine>) -> Answer {
    if let Some(agent) = current(engine) {
        return ok(StatusCode::OK, json!({ "agent": agent }));
    }
    profiles::keep_workspace(&engine.store, &engine.data).ok_or(PROFILE_FAILED)?;
    let folder = own_folder(engine).await?;
    let asked = json!({ "runtime": RUNTIME, "folder": folder, "name": WORKSPACE_NAME, "profile": WORKSPACE });
    let asked: CreateRequest = serde_json::from_value(asked).map_err(|_| INVALID_REQUEST)?;
    let agent = agents::make(engine, asked).await?;
    ok(StatusCode::CREATED, json!({ "agent": agent }))
}

async fn open_program(engine: &Arc<Engine>, command: Vec<String>) -> Answer {
    let folder = own_folder(engine).await?;
    furnish(engine, &folder).await?;
    if let Some(other) = current(engine).filter(|agent| agent.command.as_ref() != Some(&command)) {
        agents::ended_now(engine, &other.id).await?;
    }
    let kept = engine
        .store
        .agents()
        .into_iter()
        .filter(|agent| on_workspace(agent) && agent.command.as_ref() == Some(&command))
        .max_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    let (status, agent) = if let Some(agent) = kept {
        (StatusCode::OK, agent)
    } else {
        let asked = json!({
            "runtime": crate::runtimes::TERMINAL,
            "folder": folder,
            "name": WORKSPACE_NAME,
            "command": command,
        });
        let asked: CreateRequest = serde_json::from_value(asked).map_err(|_| INVALID_REQUEST)?;
        (StatusCode::CREATED, agents::make_on(engine, asked, Some(WORKSPACE.to_owned())).await?)
    };
    if matches!(agent.state, AgentState::Created | AgentState::Ended | AgentState::Failed) {
        agents::start_program(engine, &agent.id).await?;
    }
    let agent = engine.store.agent(&agent.id).unwrap_or(agent);
    ok(status, json!({ "agent": agent }))
}

async fn furnish(engine: &Engine, folder: &Path) -> Result<(), Refusal> {
    let program = crate::places::program().map_err(|_| PROFILE_FAILED)?;
    let data = std::path::absolute(&engine.data).map_err(|_| PROFILE_FAILED)?;
    let servers = json!({
        "mcpServers": {
            TOOL_SERVER: { "command": program, "args": ["mcp"], "env": { "MURMELLO_ENGINE_DATA": data } },
        },
    });
    let servers = serde_json::to_vec_pretty(&servers).map_err(|_| PROFILE_FAILED)?;
    tokio::fs::write(folder.join(TOOL_SERVERS_IN), servers).await.map_err(|_| PROFILE_FAILED)?;
    for name in INSTRUCTIONS_IN {
        tokio::fs::write(folder.join(name), PROGRAM_INSTRUCTIONS).await.map_err(|_| PROFILE_FAILED)?;
    }
    Ok(())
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
    json!({ "agent": agent.id, "name": agent.name, "workspace": true })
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
