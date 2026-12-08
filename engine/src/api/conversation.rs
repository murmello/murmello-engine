//! An agent's conversation (`GET /v1/agents/{id}/conversation`): the app's WebSocket relayed to the agent's
//! conversation host, one JSON message per text frame each way, as the contract's conversation protocol says. The host
//! is started when it isn't running; opening the conversation never starts the coding agent itself, which the first
//! prompt does.
//!
//! Opening it needs `read`, and, for an agent never started, that the caller may bring it up (`Caller::may_bring_up`);
//! each frame an app sends is let through by its `type` and what the caller may do as it comes (`judged`), and the host
//! is told the caller's name first, which it writes as who answered an approval. The connection ends once the caller
//! may no longer read (another computer's, when this machine's level is lowered).

use axum::Extension;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::{Refusal, Shared};
use crate::drivers;
use crate::ids;
use crate::model::AgentState;
use crate::tokens::{Caller, Scope};

/// The close code for an agent this engine doesn't have.
const NO_SUCH_AGENT: u16 = 4404;
/// The largest frame an app may send.
const MOST_FRAME: usize = 1 << 20;

pub async fn open(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param(id): Param<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let agent = if ids::is_agent(&id) { engine.store.agent(&id) } else { None };
    if agent.as_ref().is_some_and(|agent| agent.state == AgentState::Created) && !caller.may_bring_up() {
        return Refusal(StatusCode::FORBIDDEN, "forbidden").into_response();
    }
    upgrade.max_message_size(MOST_FRAME).on_upgrade(move |mut socket| async move {
        let Some(agent) = agent else {
            close(&mut socket, NO_SUCH_AGENT, "agent_not_found").await;
            return;
        };
        let refused =
            |reason: &str| json!({ "type": "refused", "code": "agent_unavailable", "reason": reason }).to_string();
        // A terminal agent has no conversation: its program is reached in its terminal.
        if agent.command.is_some() {
            let _ = socket.send(Message::text(refused("terminal"))).await;
            close(&mut socket, 1000, "").await;
            return;
        }
        if agent.state == AgentState::Ended {
            let _ = socket.send(Message::text(refused("ended"))).await;
            close(&mut socket, 1000, "").await;
            return;
        }
        if let Err(why) = drivers::ensure(&engine, &agent).await {
            let _ = socket.send(Message::text(refused(&why))).await;
            close(&mut socket, 1000, "").await;
            return;
        }
        if agent.state == AgentState::Created {
            started(&engine, &agent.id);
        }
        // The engine follows every driver that runs, started now by this app or left unfollowed at the engine's start.
        drivers::follow(engine.clone(), agent.id.clone());
        relay(socket, &agent.id, &caller).await;
    })
}

/// An agent made and never started, started by an app opening its conversation (or a message sent to it): idle from
/// now on.
pub(super) fn started(engine: &super::Engine, id: &str) {
    if let Some(mut agent) = engine.store.agent(id) {
        agent.state = AgentState::Idle;
        agent.revision = engine.store.next_revision();
        agent.updated_at = crate::now();
        engine.store.put_agent(&agent);
        engine.events.agent(&agent);
    }
}

async fn close(socket: &mut WebSocket, code: u16, reason: &str) {
    let _ = socket.send(Message::Close(Some(CloseFrame { code, reason: reason.to_owned().into() }))).await;
}

/// What becomes of a frame an app sends.
enum Frame {
    /// Passed on to the host.
    Pass,
    /// Answered on the socket with that refusal, and not passed on.
    Refuse(&'static str),
    /// Dropped: a message only the engine sends to a host.
    Drop,
}

/// A frame by its `type` and what the caller may do. It is read here as the host will read it, so one this can't read
/// is refused rather than passed on unread. A type not named here needs `send`: a message the protocol adds later
/// reaches a caller that only reads once it is named here.
fn judged(caller: &Caller, text: &str) -> Frame {
    let Ok(frame) = serde_json::from_str::<serde_json::Value>(text) else {
        return Frame::Refuse("invalid_message");
    };
    let needs = match frame.get("type").and_then(serde_json::Value::as_str) {
        Some("list-models" | "caller" | "deliver" | "fork") => return Frame::Drop,
        Some("hello") => Scope::Read,
        Some("answer") => Scope::Answer,
        _ => Scope::Send,
    };
    if caller.may(needs) { Frame::Pass } else { Frame::Refuse("forbidden") }
}

/// Frames both ways until either side ends. The engine restarting closes the app's side with 1012, so it connects again
/// at once; the host and its conversation carry on.
async fn relay(mut socket: WebSocket, agent: &str, caller: &Caller) {
    let Ok(stream) = UnixStream::connect(drivers::socket(agent)).await else {
        close(&mut socket, 1012, "").await;
        return;
    };
    let (reader, mut writer) = stream.into_split();
    let named = json!({ "type": "caller", "name": caller.name });
    if writer.write_all(format!("{named}\n").as_bytes()).await.is_err() {
        close(&mut socket, 1012, "").await;
        return;
    }
    let mut lines = BufReader::new(reader).lines();
    let lost = caller.loses(Scope::Read);
    tokio::pin!(lost);
    loop {
        tokio::select! {
            () = &mut lost => {
                super::engine::cut(&mut socket).await;
                return;
            }
            line = lines.next_line() => {
                // The host went (the agent ended, or its driver stopped): the app connects again and is told why.
                let Ok(Some(line)) = line else {
                    close(&mut socket, 1012, "").await;
                    return;
                };
                if socket.send(Message::text(line)).await.is_err() {
                    return;
                }
            }
            received = socket.recv() => match received {
                Some(Ok(Message::Text(text))) => {
                    match judged(caller, &text) {
                        Frame::Pass => {}
                        Frame::Refuse(code) => {
                            let refused = json!({ "type": "refused", "code": code }).to_string();
                            if socket.send(Message::text(refused)).await.is_err() {
                                return;
                            }
                            continue;
                        }
                        Frame::Drop => continue,
                    }
                    // One message a line: a line break inside one would be read as two.
                    let line = text.replace('\n', " ");
                    if writer.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                        return;
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
        }
    }
}
