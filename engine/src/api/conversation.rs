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

const NO_SUCH_AGENT: u16 = 4404;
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
        drivers::follow(engine.clone(), agent.id.clone());
        relay(socket, &agent.id, &caller).await;
    })
}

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

enum Frame {
    Pass,
    Refuse(&'static str),
    Drop,
}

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
