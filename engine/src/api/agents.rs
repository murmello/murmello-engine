use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post, put};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, ok};
use crate::model::{AgentRecord, AgentRuntime, AgentState, BaseWord, RuntimeType, Start, WorktreeBase};
use crate::{drivers, ended, ids, runtimes, terminal_agents, worktree};

const AGENT_NOT_FOUND: Refusal = Refusal(StatusCode::NOT_FOUND, "agent_not_found");
const BOARD_NOT_FOUND: Refusal = Refusal(StatusCode::NOT_FOUND, "board_not_found");

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/agents", get(list).post(create))
        .route("/v1/agents/{id}", get(read).delete(end))
        .route("/v1/agents/{id}/purge", post(delete))
        .route("/v1/agents/{id}/name", put(rename))
        .route("/v1/agents/{id}/title", put(title))
        .route("/v1/agents/{id}/board", post(set_board))
        .route("/v1/agents/{id}/start", post(start))
        .route("/v1/agents/{id}/restart", post(restart))
        .route("/v1/agents/{id}/conversation", get(super::conversation::open))
}

pub(super) fn agent_answer(status: StatusCode, agent: &AgentRecord) -> Answer {
    ok(status, json!({ "agent": agent }))
}

fn found(engine: &Engine, id: &str) -> Result<AgentRecord, Refusal> {
    if !ids::is_agent(id) {
        return Err(INVALID_REQUEST);
    }
    engine.store.agent(id).ok_or(AGENT_NOT_FOUND)
}

pub(super) fn save(engine: &Engine, agent: &mut AgentRecord) {
    agent.revision = engine.store.next_revision();
    agent.updated_at = crate::now();
    engine.store.put_agent(agent);
    engine.events.agent(agent);
}

async fn list(State(engine): Shared) -> Answer {
    ok(StatusCode::OK, json!({ "agents": engine.store.agents() }))
}

async fn read(State(engine): Shared, Param(id): Param<String>) -> Answer {
    agent_answer(StatusCode::OK, &found(&engine, &id)?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorktreeRequest {
    base: Option<WorktreeBase>,
    branch: Option<String>,
    finish: Option<String>,
    method: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelRequest {
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CreateRequest {
    runtime: RuntimeType,
    folder: String,
    #[serde(default)]
    worktree: Option<Value>,
    name: Option<String>,
    title: Option<String>,
    mode: Option<String>,
    model: Option<ModelRequest>,
    board: Option<String>,
    command: Option<Vec<String>>,
    sandbox: Option<bool>,
    profile: Option<String>,
}

fn profile_of(engine: &Engine, request: &CreateRequest) -> Result<Option<String>, Refusal> {
    match request.profile.as_deref() {
        None | Some(crate::profiles::OWN) => Ok(None),
        Some(id) if request.runtime.as_str() != crate::profiles::RUNTIME || !ids::is_profile(id) => {
            Err(INVALID_REQUEST)
        }
        Some(id) => engine.store.profile(id).map(|profile| Some(profile.id)).ok_or(super::profiles::PROFILE_NOT_FOUND),
    }
}

const COMMAND_WORDS: usize = 64;

fn command_of(request: &CreateRequest) -> Result<Option<Vec<String>>, Refusal> {
    if !request.runtime.is_terminal() {
        return if request.command.is_some() { Err(INVALID_REQUEST) } else { Ok(None) };
    }
    let Some(command) = &request.command else { return Err(INVALID_REQUEST) };
    let sound = (1..=COMMAND_WORDS).contains(&command.len())
        && command.first().is_some_and(|program| !program.is_empty())
        && command.iter().all(|word| !word.contains('\0'));
    if !sound || request.mode.is_some() || request.model.is_some() || request.sandbox == Some(true) {
        return Err(INVALID_REQUEST);
    }
    Ok(Some(command.clone()))
}

fn folder_of(named: &str) -> Option<PathBuf> {
    crate::folders::path_of(named).filter(|path| path.is_dir())
}

pub(super) const MOST_NAME: usize = 80;

pub(super) fn given_name(name: &str) -> Result<String, Refusal> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MOST_NAME || trimmed.contains('\0') {
        return Err(INVALID_REQUEST);
    }
    Ok(trimmed.to_owned())
}

fn name_for(
    given: Option<String>,
    title: Option<String>,
    folder: &Path,
    runtime: &str,
) -> Result<(String, bool), Refusal> {
    match (given, title) {
        (Some(name), _) => Ok((given_name(&name)?, true)),
        (None, Some(title)) => Ok((given_name(&title)?, false)),
        (None, None) => {
            let folder = folder.file_name().map(|name| name.to_string_lossy().into_owned());
            Ok((folder.unwrap_or_else(|| runtime.to_owned()), false))
        }
    }
}

async fn create(State(engine): Shared, Body(request): Body<CreateRequest>) -> Answer {
    if request.on_workspace_profile() {
        return Err(INVALID_REQUEST);
    }
    agent_answer(StatusCode::CREATED, &make(&engine, request).await?)
}

impl CreateRequest {
    pub(super) fn on_workspace_profile(&self) -> bool {
        self.profile.as_deref() == Some(crate::profiles::WORKSPACE)
    }
}

pub(super) async fn make(engine: &Engine, request: CreateRequest) -> Result<AgentRecord, Refusal> {
    let command = command_of(&request)?;
    let profile = profile_of(engine, &request)?;
    let folder = folder_of(&request.folder).ok_or(Refusal(StatusCode::NOT_FOUND, "folder_not_found"))?;
    if let Some(board) = &request.board
        && engine.store.board(board).is_none()
    {
        return Err(BOARD_NOT_FOUND);
    }
    let runtime = runtimes::get(&request.runtime).await.ok_or(Refusal(StatusCode::CONFLICT, "runtime_missing"))?;
    let Some(version) = runtime.installed.clone() else {
        return Err(Refusal(StatusCode::CONFLICT, "runtime_missing"));
    };
    if !runtime.usable() && command.is_none() {
        return Err(Refusal(StatusCode::CONFLICT, "runtime_too_old"));
    }
    let sandbox = request.sandbox == Some(true);
    if sandbox && !runtime.sandbox {
        return Err(Refusal(StatusCode::CONFLICT, "sandbox_unavailable"));
    }
    let (name, named) = name_for(request.name, request.title, &folder, runtime.name)?;
    let id = ids::agent();
    let worktree = match request.worktree {
        None | Some(Value::Bool(false)) => None,
        Some(asked @ Value::Object(_)) => {
            let asked: WorktreeRequest = serde_json::from_value(asked).map_err(|_| INVALID_REQUEST)?;
            let base = asked.base.unwrap_or(WorktreeBase::Named(BaseWord::Current));
            let named = asked.branch.is_some();
            let branch = asked.branch.unwrap_or_else(|| worktree::branch_for(&name));
            let finish = asked.finish.filter(|finish| ["ask", "turn", "keep"].contains(&finish.as_str()));
            let method = asked.method.filter(|method| ["merge", "squash"].contains(&method.as_str()));
            let choices = worktree::Choices { finish, method };
            let kept = drivers::folder(engine, &id).join("worktree.json");
            let made =
                worktree::make(&folder, &engine.data.join("worktrees"), &id, base, branch, named, choices, &kept).await;
            Some(made.map_err(|refused| match refused {
                worktree::Refused::NotARepository => Refusal(StatusCode::CONFLICT, "not_a_repository"),
                worktree::Refused::BranchExists => Refusal(StatusCode::CONFLICT, "git_branch_exists"),
                worktree::Refused::Failed(_) => Refusal(StatusCode::CONFLICT, "worktree_failed"),
            })?)
        }
        Some(_) => return Err(INVALID_REQUEST),
    };
    let now = crate::now();
    let mut agent = AgentRecord {
        id,
        name,
        named,
        runtime: AgentRuntime { kind: request.runtime, version },
        state: AgentState::Created,
        revision: 0,
        created_at: now.clone(),
        updated_at: now,
        reason: None,
        folder: folder.to_string_lossy().into_owned(),
        worktree,
        directory: None,
        board: request.board,
        activity: None,
        waiting: None,
        waiting_terminals: Vec::new(),
        notices: Vec::new(),
        sandbox,
        command,
        ended_at: None,
        unlanded: None,
        profile,
    };
    save(engine, &mut agent);
    if agent.command.is_none() {
        let model = request.model.unwrap_or(ModelRequest { model: None, effort: None });
        engine
            .store
            .put_agent_start(&agent.id, &Start { mode: request.mode, model: model.model, effort: model.effort });
    }
    Ok(agent)
}

async fn start(State(engine): Shared, Param(id): Param<String>) -> Answer {
    if found(&engine, &id)?.command.is_some() {
        return start_program(&engine, &id).await;
    }
    let mut agent = found(&engine, &id)?;
    if !matches!(agent.state, AgentState::Created | AgentState::Ended | AgentState::Failed)
        || drivers::answers(&id).await
    {
        return Err(Refusal(StatusCode::CONFLICT, "agent_state_conflict"));
    }
    if !Path::new(&drivers::workplace(&agent)).is_dir() {
        return Err(Refusal(StatusCode::NOT_FOUND, "folder_not_found"));
    }
    agent.state = AgentState::Starting;
    agent.reason = None;
    agent.ended_at = None;
    agent.unlanded = None;
    save(&engine, &mut agent);
    match drivers::ensure(&engine, &agent).await {
        Ok(()) => {
            agent.state = AgentState::Idle;
            save(&engine, &mut agent);
            drivers::follow(engine.clone(), id);
        }
        Err(why) => {
            agent.state = AgentState::Failed;
            agent.reason = Some(why);
            save(&engine, &mut agent);
        }
    }
    agent_answer(StatusCode::ACCEPTED, &agent)
}

async fn start_program(engine: &Engine, id: &str) -> Answer {
    let _alone = terminal_agents::lock().await;
    let mut agent = found(engine, id)?;
    if !matches!(agent.state, AgentState::Created | AgentState::Ended | AgentState::Failed) {
        return Err(Refusal(StatusCode::CONFLICT, "agent_state_conflict"));
    }
    if !Path::new(&drivers::workplace(&agent)).is_dir() {
        return Err(Refusal(StatusCode::NOT_FOUND, "folder_not_found"));
    }
    agent.state = AgentState::Starting;
    agent.reason = None;
    agent.ended_at = None;
    agent.unlanded = None;
    save(engine, &mut agent);
    match terminal_agents::start(engine, &agent).await {
        Ok(()) => agent.state = AgentState::Idle,
        Err(why) => {
            agent.state = AgentState::Failed;
            agent.reason = Some(why);
        }
    }
    save(engine, &mut agent);
    agent_answer(StatusCode::ACCEPTED, &agent)
}

async fn restart(State(engine): Shared, Param(id): Param<String>) -> Answer {
    if found(&engine, &id)?.command.is_some() {
        return restart_program(&engine, &id).await;
    }
    let mut agent = found(&engine, &id)?;
    if matches!(agent.state, AgentState::Created | AgentState::Ended) {
        return Err(Refusal(StatusCode::CONFLICT, "agent_state_conflict"));
    }
    drivers::stop(&engine, &id).await;
    match drivers::ensure(&engine, &agent).await {
        Ok(()) => drivers::follow(engine.clone(), id),
        Err(why) => {
            agent.state = AgentState::Failed;
            agent.reason = Some(why);
            save(&engine, &mut agent);
        }
    }
    ok(StatusCode::ACCEPTED, json!({ "agent": agent, "when": "now" }))
}

async fn restart_program(engine: &Engine, id: &str) -> Answer {
    let _alone = terminal_agents::lock().await;
    let mut agent = found(engine, id)?;
    if matches!(agent.state, AgentState::Created | AgentState::Ended) {
        return Err(Refusal(StatusCode::CONFLICT, "agent_state_conflict"));
    }
    terminal_agents::stop(engine, id).await;
    match terminal_agents::start(engine, &agent).await {
        Ok(()) => {
            agent.state = AgentState::Idle;
            agent.reason = None;
        }
        Err(why) => {
            agent.state = AgentState::Failed;
            agent.reason = Some(why);
        }
    }
    agent.activity = None;
    agent.waiting_terminals.retain(|waiting| waiting.session != terminal_agents::NAME);
    save(engine, &mut agent);
    ok(StatusCode::ACCEPTED, json!({ "agent": agent, "when": "now" }))
}

async fn end(State(engine): Shared, Param(id): Param<String>) -> Answer {
    let _alone = if found(&engine, &id)?.command.is_some() { Some(terminal_agents::lock().await) } else { None };
    let mut agent = found(&engine, &id)?;
    if agent.state != AgentState::Ended {
        if matches!(agent.state, AgentState::Running | AgentState::WaitingUser)
            && drivers::answers(&id).await
            && !drivers::cancel_turn(&engine, &id).await
        {
            eprintln!("murmello-engine: {id}'s turn didn't stop in time; its driver is stopped anyway");
        }
        drivers::stop(&engine, &id).await;
        crate::terminals::close_all(&engine.terminals, &id).await;
        agent.state = AgentState::Ended;
        agent.activity = None;
        agent.waiting = None;
        agent.waiting_terminals.clear();
        agent.ended_at = Some(crate::now());
        agent.unlanded = ended::held(&engine, &agent).await;
        save(&engine, &mut agent);
    }
    agent_answer(StatusCode::OK, &agent)
}

async fn delete(State(engine): Shared, Param(id): Param<String>) -> Answer {
    if !ids::is_agent(&id) {
        return Err(INVALID_REQUEST);
    }
    let Some(agent) = engine.store.agent(&id) else {
        return Ok(StatusCode::NO_CONTENT.into_response());
    };
    if agent.state != AgentState::Ended {
        return Err(Refusal(StatusCode::CONFLICT, "agent_not_ended"));
    }
    ended::remove(&engine, &agent).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameRequest {
    name: String,
}

async fn rename(State(engine): Shared, Param(id): Param<String>, Body(request): Body<NameRequest>) -> Answer {
    let mut agent = found(&engine, &id)?;
    let name = given_name(&request.name)?;
    if agent.name != name || !agent.named {
        agent.name = name;
        agent.named = true;
        save(&engine, &mut agent);
    }
    agent_answer(StatusCode::OK, &agent)
}

const MOST_TITLE: usize = 200;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TitleRequest {
    title: String,
}

async fn title(State(engine): Shared, Param(id): Param<String>, Body(said): Body<TitleRequest>) -> Answer {
    let mut agent = found(&engine, &id)?;
    let line = said.title.split_whitespace().collect::<Vec<_>>().join(" ");
    if agent.command.is_some() || line.is_empty() || said.title.chars().count() > MOST_TITLE {
        return Err(INVALID_REQUEST);
    }
    let name: String = line.chars().take(MOST_NAME).collect();
    if !agent.named && agent.name != name {
        agent.name = name;
        save(&engine, &mut agent);
    }
    agent_answer(StatusCode::OK, &agent)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoardRequest {
    board: Option<String>,
}

async fn set_board(State(engine): Shared, Param(id): Param<String>, Body(request): Body<Value>) -> Answer {
    let mut agent = found(&engine, &id)?;
    if request.get("board").is_none() {
        return Err(INVALID_REQUEST);
    }
    let request: BoardRequest = serde_json::from_value(request).map_err(|_| INVALID_REQUEST)?;
    if let Some(board) = &request.board
        && engine.store.board(board).is_none()
    {
        return Err(BOARD_NOT_FOUND);
    }
    if agent.board != request.board {
        agent.board = request.board;
        save(&engine, &mut agent);
    }
    agent_answer(StatusCode::OK, &agent)
}
