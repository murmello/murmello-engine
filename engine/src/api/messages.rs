//! Messages without a connection: one sent to an agent (`POST /v1/agents/{id}/messages`), one an agent sends to another
//! on its board along the board's lines (`POST /v1/agents/{id}/send`), and the agents it may send to
//! (`GET /v1/agents/{id}/peers`).
//!
//! A message is delivered to the agent's conversation host on a connection of the engine's own: the caller is named
//! (`caller`), then the message (`deliver`), and the host answers at once what became of it (`delivered`): a turn
//! started for it, handed to the running turn, held until the conversation is idle, or a duplicate. The host keeps what
//! it holds across its own restarts, so whoever sent the message needn't stay. Sending wakes an agent: its host is
//! started when it isn't running, and a message to an idle agent starts a turn, which starts its coding agent.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::{AGENT_NOT_FOUND, Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, agent_of, ok};
use crate::drivers;
use crate::ids;
use crate::model::{AgentRecord, AgentState, Board, LinePermission};
use crate::tokens::Caller;

/// How long the host is waited for to say what became of a message, once it answers on its socket.
const DELIVERED_WITHIN: Duration = Duration::from_secs(10);
/// The longest message, in characters, as a conversation's prompt is.
const MOST_TEXT: usize = 100_000;
/// The longest handle (the contract's `PromptSender.handle`).
const MOST_HANDLE: usize = 48;

const AGENT_ENDED: Refusal = Refusal(StatusCode::CONFLICT, "agent_ended");
const AGENT_UNAVAILABLE: Refusal = Refusal(StatusCode::CONFLICT, "agent_unavailable");
const NO_LINE: Refusal = Refusal(StatusCode::FORBIDDEN, "no_line");

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/agents/{id}/messages", post(send_message))
        .route("/v1/agents/{id}/send", post(send_as_agent))
        .route("/v1/agents/{id}/peers", get(peers))
}

/// When a message may go in: handed to the running turn where it can be, or only once the conversation is idle.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum When {
    #[default]
    Now,
    Idle,
}

impl When {
    fn as_str(self) -> &'static str {
        match self {
            When::Now => "now",
            When::Idle => "idle",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageRequest {
    text: String,
    id: Option<String>,
    when: Option<When>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SendRequest {
    to: String,
    text: String,
    when: Option<When>,
}

/// A message's words: 1 to 100,000 characters.
pub(super) fn text_valid(text: &str) -> Result<(), Refusal> {
    let length = text.chars().count();
    if length == 0 || length > MOST_TEXT {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

/// A message's id, as the contract's `messageId` says: 1 to 64 of A-Z, a-z, 0-9, `_` and `-`.
fn id_valid(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// An id for a message its sender gave none.
pub(super) fn message_id() -> String {
    format!("msg-{}", ids::random_hex(12))
}

async fn send_message(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param(id): Param<String>,
    Body(request): Body<MessageRequest>,
) -> Answer {
    text_valid(&request.text)?;
    if request.id.as_deref().is_some_and(|id| !id_valid(id)) {
        return Err(INVALID_REQUEST);
    }
    let agent = agent_of(&engine, &id)?;
    let message = request.id.unwrap_or_else(message_id);
    let delivery =
        deliver(&engine, &agent, &caller, &message, &request.text, request.when.unwrap_or_default(), None).await?;
    ok(StatusCode::ACCEPTED, json!({ "id": message, "delivery": delivery }))
}

async fn send_as_agent(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param(id): Param<String>,
    Body(request): Body<SendRequest>,
) -> Answer {
    text_valid(&request.text)?;
    let sender = agent_of(&engine, &id)?;
    let board = sender.board.as_deref().and_then(|board| engine.store.board(board));
    let named = board.as_ref().map(|board| handles(&engine, &board.id)).unwrap_or_default();
    // By its id, wherever it is; by its handle, among the agents on the sender's board.
    let to = if ids::is_agent(&request.to) {
        engine.store.agent(&request.to).ok_or(AGENT_NOT_FOUND)?
    } else {
        named.iter().find(|(_, handle)| *handle == request.to).map(|(agent, _)| agent.clone()).ok_or(AGENT_NOT_FOUND)?
    };
    let Some(board) = board.filter(|board| to.board.as_deref() == Some(board.id.as_str())) else {
        return Err(NO_LINE);
    };
    if !reach(&board, &sender.id, &to.id).contains(&LinePermission::SendMessage) {
        return Err(NO_LINE);
    }
    let handle = named.iter().find(|(agent, _)| agent.id == sender.id).map(|(_, handle)| handle.clone());
    let from = json!({ "agent": sender.id, "name": sender.name, "handle": handle });
    let message = message_id();
    let delivery =
        deliver(&engine, &to, &caller, &message, &request.text, request.when.unwrap_or_default(), Some(from)).await?;
    ok(StatusCode::ACCEPTED, json!({ "id": message, "delivery": delivery }))
}

async fn peers(State(engine): Shared, Param(id): Param<String>) -> Answer {
    let agent = agent_of(&engine, &id)?;
    let Some(board) = agent.board.as_deref().and_then(|board| engine.store.board(board)) else {
        return ok(StatusCode::OK, json!({ "peers": [] }));
    };
    let peers: Vec<Value> = handles(&engine, &board.id)
        .into_iter()
        // An agent that is a program in a terminal has no conversation to take a message.
        .filter(|(other, _)| other.state != AgentState::Ended && other.command.is_none())
        .filter_map(|(other, handle)| {
            let may = reach(&board, &agent.id, &other.id);
            may.contains(&LinePermission::SendMessage).then(
                || json!({ "agent": other.id, "name": other.name, "handle": handle, "state": other.state, "may": may }),
            )
        })
        .collect();
    ok(StatusCode::OK, json!({ "peers": peers }))
}

/// What agent `from` may do to agent `to` on their board: everything when `from` leads it; what a line from `from` to
/// `to` carries; and a message where a line from `to` carries one back or `to` leads the board, since an answer goes
/// back without a line of its own. Nothing to itself.
fn reach(board: &Board, from: &str, to: &str) -> Vec<LinePermission> {
    if from == to {
        return Vec::new();
    }
    let mut may = HashSet::new();
    if board.lead.as_deref() == Some(from) {
        may.extend([LinePermission::DelegateTask, LinePermission::SendMessage]);
    }
    for edge in &board.edges {
        if edge.from == from && edge.to == to {
            may.extend(edge.may.iter().copied());
        }
        if edge.from == to && edge.to == from && edge.may.contains(&LinePermission::SendMessage) {
            may.insert(LinePermission::SendMessage);
        }
    }
    if board.lead.as_deref() == Some(to) {
        may.insert(LinePermission::SendMessage);
    }
    [LinePermission::DelegateTask, LinePermission::SendMessage].into_iter().filter(|each| may.contains(each)).collect()
}

/// Every agent on a board with its handle there, in the order they were made (the contract's `PromptSender.handle`):
/// its name lowercased, each run of characters other than a-z and 0-9 one `-`, none at either end, cut to 48 (`agent`
/// when nothing is left); a handle an agent made earlier has is followed by `-2`, `-3` … in its place, cut to fit.
pub fn handles(engine: &Engine, board: &str) -> Vec<(AgentRecord, String)> {
    let mut agents: Vec<AgentRecord> =
        engine.store.agents().into_iter().filter(|agent| agent.board.as_deref() == Some(board)).collect();
    agents.sort_by(|a, b| (&a.created_at, &a.id).cmp(&(&b.created_at, &b.id)));
    let mut used = HashSet::new();
    agents
        .into_iter()
        .map(|agent| {
            let handle = unique(&handle_base(&agent.name), &mut used);
            (agent, handle)
        })
        .collect()
}

/// A name as a handle, before it is made unique.
fn handle_base(name: &str) -> String {
    let mut handle = String::new();
    let mut gap = false;
    for character in name.chars().map(|character| character.to_ascii_lowercase()) {
        if character.is_ascii_lowercase() || character.is_ascii_digit() {
            if gap && !handle.is_empty() {
                handle.push('-');
            }
            handle.push(character);
            gap = false;
        } else {
            gap = true;
        }
    }
    if handle.is_empty() { "agent".to_owned() } else { handle }
}

/// The base cut to `most` bytes (it is ASCII), without a `-` left at its end.
fn cut(base: &str, most: usize) -> &str {
    base[..base.len().min(most)].trim_end_matches('-')
}

/// The base, or the base with the first `-2`, `-3` … not used yet, cut to fit; marked used.
fn unique(base: &str, used: &mut HashSet<String>) -> String {
    let plain = cut(base, MOST_HANDLE).to_owned();
    if used.insert(plain.clone()) {
        return plain;
    }
    // A board holds far fewer agents than there are numbers: one not used yet is always found.
    let mut n = 2u32;
    loop {
        let suffix = format!("-{n}");
        let handle = format!("{}{suffix}", cut(base, MOST_HANDLE - suffix.len()));
        if used.insert(handle.clone()) {
            return handle;
        }
        n += 1;
    }
}

/// The message delivered to the agent's conversation, its host started when it isn't running and followed: what became
/// of it, as the host says (`delivered`). An agent that ended is refused `agent_ended`; one never started, `forbidden`
/// to a caller that may not bring it up; one whose host can't be started, or doesn't say in time, `agent_unavailable`.
pub(super) async fn deliver(
    engine: &Arc<Engine>,
    agent: &AgentRecord,
    caller: &Caller,
    id: &str,
    text: &str,
    when: When,
    from: Option<Value>,
) -> Result<String, Refusal> {
    if agent.state == AgentState::Created && !caller.may_bring_up() {
        return Err(Refusal(StatusCode::FORBIDDEN, "forbidden"));
    }
    if agent.state == AgentState::Ended {
        return Err(AGENT_ENDED);
    }
    // An agent that is a program in a terminal has no conversation, and no host to start for one.
    if agent.command.is_some() {
        return Err(AGENT_UNAVAILABLE);
    }
    if let Err(why) = drivers::ensure(engine, agent).await {
        eprintln!("murmello-engine: a message for {} wasn't delivered: {why}", agent.id);
        return Err(AGENT_UNAVAILABLE);
    }
    if agent.state == AgentState::Created {
        super::conversation::started(engine, &agent.id);
    }
    drivers::follow(engine.clone(), agent.id.clone());
    let mut deliver = json!({ "type": "deliver", "id": id, "text": text, "when": when.as_str() });
    if let Some(from) = from {
        deliver["from"] = from;
    }
    let named = json!({ "type": "caller", "name": caller.name });
    let said = async {
        let stream = UnixStream::connect(drivers::socket(&agent.id)).await.ok()?;
        let (reader, mut writer) = stream.into_split();
        writer.write_all(format!("{named}\n{deliver}\n").as_bytes()).await.ok()?;
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(frame) = serde_json::from_str::<Value>(&line) else { continue };
            match frame["type"].as_str() {
                Some("delivered") if frame["id"] == id => return frame["how"].as_str().map(str::to_owned),
                Some("refused") => return None,
                _ => {}
            }
        }
        None
    };
    tokio::time::timeout(DELIVERED_WITHIN, said).await.ok().flatten().ok_or(AGENT_UNAVAILABLE)
}
