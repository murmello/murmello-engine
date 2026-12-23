use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as Param, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;

use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, ok};
use crate::model::AgentRecord;
use crate::tokens::{Caller, Scope};
use crate::{ids, terminal_agents, terminals};

const AGENT_NOT_FOUND: Refusal = Refusal(StatusCode::NOT_FOUND, "agent_not_found");
const TERMINAL_NOT_FOUND: Refusal = Refusal(StatusCode::NOT_FOUND, "terminal_not_found");
const TERMINAL_IS_AGENT: Refusal = Refusal(StatusCode::CONFLICT, "terminal_is_agent");
const TERMINAL_WAITING: Refusal = Refusal(StatusCode::CONFLICT, "terminal_waiting");
const TERMINAL_UNAVAILABLE: Refusal = Refusal(StatusCode::CONFLICT, "terminal_unavailable");
const MOST_TYPED: usize = 256 << 10;
const READY_WITHIN: Duration = Duration::from_secs(6);
const READY_LOOK: Duration = Duration::from_millis(250);
const NO_SUCH_AGENT: u16 = 4404;

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/agents/{id}/terminals", get(list))
        .route("/v1/agents/{id}/terminals/{name}", get(open).delete(close))
        .route("/v1/agents/{id}/terminals/{name}/output", get(read))
        .route("/v1/agents/{id}/terminals/{name}/commands", get(commands))
        .route("/v1/agents/{id}/terminals/{name}/input", post(type_in))
}

fn is_name(name: &str) -> bool {
    name == "shell"
        || name == terminal_agents::NAME
        || name.strip_prefix("shell-").is_some_and(|number| {
            number.parse::<u16>().is_ok_and(|n| (2..=999).contains(&n)) && !number.starts_with('0')
        })
}

fn agent_of(engine: &Engine, id: &str) -> Result<AgentRecord, Refusal> {
    if !ids::is_agent(id) {
        return Err(INVALID_REQUEST);
    }
    engine.store.agent(id).ok_or(AGENT_NOT_FOUND)
}

fn folder_of(agent: &AgentRecord) -> PathBuf {
    agent.worktree.as_ref().map_or_else(|| PathBuf::from(&agent.folder), |worktree| PathBuf::from(&worktree.path))
}

async fn list(State(engine): Shared, Param(id): Param<String>) -> Answer {
    agent_of(&engine, &id)?;
    let terminals: Vec<_> = terminals::list(&engine.terminals, &id)
        .await
        .into_iter()
        .filter(|terminal| terminal.alive && terminal.exit.is_none())
        .map(|terminal| {
            json!({
                "name": terminal.name,
                "folder": terminal.spec.cwd,
                "startedAt": terminal.spec.started_at,
                "status": terminal.status.status,
            })
        })
        .collect();
    ok(StatusCode::OK, json!({ "terminals": terminals }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputQuery {
    lines: Option<usize>,
}

async fn read(
    State(engine): Shared,
    Param((id, name)): Param<(String, String)>,
    Query(query): Query<OutputQuery>,
) -> Answer {
    agent_of(&engine, &id)?;
    if !is_name(&name) {
        return Err(INVALID_REQUEST);
    }
    let lines = query.lines.unwrap_or(200).clamp(1, 10_000);
    let (text, truncated) =
        terminals::read_text(&engine.terminals, &id, &name, lines).await.ok_or(TERMINAL_NOT_FOUND)?;
    ok(StatusCode::OK, json!({ "name": name, "text": text, "truncated": truncated }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandsQuery {
    last: Option<u16>,
    lines: Option<u32>,
}

async fn commands(
    State(engine): Shared,
    Param((id, name)): Param<(String, String)>,
    Query(query): Query<CommandsQuery>,
) -> Answer {
    agent_of(&engine, &id)?;
    if !is_name(&name) {
        return Err(INVALID_REQUEST);
    }
    let last = query.last.unwrap_or(10).clamp(1, terminals::commands::KEPT);
    let lines = query.lines.unwrap_or(200).clamp(1, 10_000);
    let (marked, commands) =
        terminals::read_commands(&engine.terminals, &id, &name, last, lines).await.ok_or(TERMINAL_NOT_FOUND)?;
    ok(StatusCode::OK, json!({ "name": name, "marked": marked, "commands": commands }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct TypeRequest {
    text: String,
    #[serde(default)]
    submit: bool,
    #[serde(default)]
    when_ready: bool,
}

async fn type_in(
    State(engine): Shared,
    Param((id, name)): Param<(String, String)>,
    Body(request): Body<TypeRequest>,
) -> Answer {
    agent_of(&engine, &id)?;
    if !is_name(&name) {
        return Err(INVALID_REQUEST);
    }
    typed(&engine, &id, &name, &request.text, request.submit, request.when_ready).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

pub(super) async fn typed(
    engine: &Engine,
    id: &str,
    name: &str,
    text: &str,
    submit: bool,
    when_ready: bool,
) -> Result<bool, Refusal> {
    use terminals::status::State as Says;
    if text.is_empty() || text.len() > MOST_TYPED || text.contains('\0') {
        return Err(INVALID_REQUEST);
    }
    let folder = engine.terminals.folders.join(id).join(name);
    let says = || terminals::status::Statuses::read(&folder).status.map(|status| status.state);
    if when_ready {
        let until = tokio::time::Instant::now() + READY_WITHIN;
        while !matches!(says(), Some(Says::Idle | Says::Done)) && tokio::time::Instant::now() < until {
            tokio::time::sleep(READY_LOOK).await;
        }
    }
    let said = says();
    if said == Some(Says::Blocked) {
        return Err(TERMINAL_WAITING);
    }
    match terminals::type_into(&engine.terminals, id, name, text, submit).await {
        None => Err(TERMINAL_NOT_FOUND),
        Some(false) => Err(TERMINAL_UNAVAILABLE),
        Some(true) => Ok(said == Some(Says::Working)),
    }
}

async fn close(State(engine): Shared, Param((id, name)): Param<(String, String)>) -> Answer {
    agent_of(&engine, &id)?;
    if !is_name(&name) {
        return Err(INVALID_REQUEST);
    }
    if name == terminal_agents::NAME {
        return Err(TERMINAL_IS_AGENT);
    }
    if terminals::socket_of(&engine.terminals, &id, &name).await.is_none() {
        return Err(TERMINAL_NOT_FOUND);
    }
    terminals::close(&engine.terminals, &id, &name).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct OpenQuery {
    cols: Option<String>,
    rows: Option<String>,
    status: Option<String>,
}

fn size(text: Option<&str>, default: u16) -> u16 {
    text.and_then(|text| text.parse::<u16>().ok()).filter(|n| (1..=1000).contains(n)).unwrap_or(default)
}

async fn open(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param((id, name)): Param<(String, String)>,
    Query(query): Query<OpenQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let cols = size(query.cols.as_deref(), 80);
    let rows = size(query.rows.as_deref(), 24);
    let with_status = query.status.as_deref() == Some("1");
    let agent = if ids::is_agent(&id) && is_name(&name) { engine.store.agent(&id) } else { None };
    let program = if agent.is_some() && name == terminal_agents::NAME {
        match terminals::socket_of(&engine.terminals, &id, &name).await {
            Some(socket) => Some(socket),
            None => return TERMINAL_NOT_FOUND.into_response(),
        }
    } else {
        None
    };
    upgrade.on_upgrade(move |mut socket| async move {
        let Some(agent) = agent else {
            let _ = socket
                .send(Message::Close(Some(CloseFrame { code: NO_SUCH_AGENT, reason: "agent_not_found".into() })))
                .await;
            return;
        };
        let opened = match program {
            Some(holder) => Ok(holder),
            None => terminals::ensure(&engine.terminals, &id, &name, &folder_of(&agent), None, cols, rows).await,
        };
        let Ok(holder) = opened else {
            let refused = json!({ "type": "refused", "code": "agent_unavailable", "reason": "terminal_failed" });
            let _ = socket.send(Message::text(refused.to_string())).await;
            let _ = socket.send(Message::Close(Some(CloseFrame { code: 1000, reason: "".into() }))).await;
            return;
        };
        let status_folder = with_status.then(|| engine.terminals.folders.join(&id).join(&name));
        let person = (name == terminal_agents::NAME).then_some((&engine, id.as_str()));
        relay(socket, &caller, &holder, cols, rows, status_folder, person).await;
    })
}

#[derive(Deserialize)]
struct Resize {
    #[serde(rename = "type")]
    kind: String,
    cols: u16,
    rows: u16,
}

fn status_message(folder: &Path, last: &mut Option<terminals::status::Statuses>) -> Option<String> {
    let now = terminals::status::Statuses::read(folder);
    if last.as_ref() == Some(&now) {
        return None;
    }
    let message = json!({ "type": "status", "status": now.status, "records": now.records }).to_string();
    *last = Some(now);
    Some(message)
}

async fn relay(
    mut socket: WebSocket,
    caller: &Caller,
    holder: &Path,
    cols: u16,
    rows: u16,
    status_folder: Option<PathBuf>,
    person: Option<(&Arc<Engine>, &str)>,
) {
    let Ok(stream) = UnixStream::connect(holder).await else { return };
    let (mut from_holder, mut to_holder) = stream.into_split();
    if to_holder.write_all(&terminals::resize_frame(cols, rows)).await.is_err() {
        return;
    }
    let mut last_status = None;
    let mut look = tokio::time::interval(Duration::from_secs(1));
    let lost = caller.loses(Scope::Terminal);
    tokio::pin!(lost);
    loop {
        tokio::select! {
            () = &mut lost => {
                super::engine::cut(&mut socket).await;
                return;
            }
            frame = terminals::read_frame(&mut from_holder) => match frame {
                Ok(Some((terminals::kind::OUTPUT, bytes))) => {
                    if socket.send(Message::binary(bytes)).await.is_err() {
                        return;
                    }
                }
                Ok(Some((terminals::kind::EXIT, code))) => {
                    let code = <[u8; 4]>::try_from(code.as_slice()).ok().map(i32::from_be_bytes);
                    let _ = socket.send(Message::text(json!({ "type": "exit", "code": code }).to_string())).await;
                    let _ = socket.send(Message::Close(Some(CloseFrame { code: 1000, reason: "".into() }))).await;
                    return;
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return,
            },
            received = socket.recv() => match received {
                Some(Ok(Message::Binary(bytes))) => {
                    if let Some((engine, agent)) = person.filter(|_| bytes.contains(&b'\r')) {
                        crate::computer::go_on(engine, agent).await;
                    }
                    if to_holder.write_all(&terminals::input_frame(&bytes)).await.is_err() {
                        return;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if let Ok(resize) = serde_json::from_str::<Resize>(&text)
                        && resize.kind == "resize"
                        && (1..=1000).contains(&resize.cols)
                        && (1..=1000).contains(&resize.rows)
                        && to_holder.write_all(&terminals::resize_frame(resize.cols, resize.rows)).await.is_err()
                    {
                        return;
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return,
            },
            _ = look.tick(), if status_folder.is_some() => {
                if let Some(message) = status_folder.as_deref().and_then(|folder| status_message(folder, &mut last_status))
                    && socket.send(Message::text(message)).await.is_err()
                {
                    return;
                }
            }
        }
    }
}
