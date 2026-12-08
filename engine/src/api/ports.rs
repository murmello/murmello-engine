//! An agent's ports (`/v1/agents/{id}/ports`): those its processes listen on, and a connection to one of them over a
//! WebSocket, its bytes both ways in binary frames, closed after 10 minutes with nothing either way, or once the caller
//! may no longer reach terminals.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use axum::{Extension, Router};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::{Answer, Engine, Refusal, Shared, agent_of, ok};
use crate::model::AgentState;
use crate::tokens::{Caller, Scope};

const IDLE: Duration = Duration::from_secs(600);
/// The WebSocket close code for an agent this engine doesn't have.
const NO_SUCH_AGENT: u16 = 4404;

pub fn routes() -> Router<Arc<Engine>> {
    Router::new().route("/v1/agents/{id}/ports", get(list)).route("/v1/agents/{id}/ports/{port}/stream", get(stream))
}

fn running(state: AgentState) -> bool {
    !matches!(state, AgentState::Created | AgentState::Ended | AgentState::Failed)
}

async fn list(State(engine): Shared, Param(id): Param<String>) -> Answer {
    let agent = agent_of(&engine, &id)?;
    if !running(agent.state) {
        return Err(Refusal(StatusCode::CONFLICT, "agent_not_running"));
    }
    let ports = crate::ports::list(&engine.data, &id).await;
    ok(StatusCode::OK, json!({ "ports": ports }))
}

async fn close(socket: &mut WebSocket, code: u16) {
    let _ = socket.send(Message::Close(Some(CloseFrame { code, reason: "".into() }))).await;
}

async fn stream(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param((id, port)): Param<(String, String)>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let agent = agent_of(&engine, &id).ok();
    let port = port.parse::<u16>().ok().filter(|port| *port > 0 && !port.to_string().starts_with('0'));
    upgrade.on_upgrade(move |mut socket| async move {
        let Some(agent) = agent else {
            close(&mut socket, NO_SUCH_AGENT).await;
            return;
        };
        let refuse =
            |reason: &str| json!({ "type": "refused", "code": "agent_unavailable", "reason": reason }).to_string();
        if !running(agent.state) {
            let _ = socket.send(Message::text(refuse("not running"))).await;
            close(&mut socket, 1000).await;
            return;
        }
        // Only a port one of its own processes listens on.
        let listening = crate::ports::list(&engine.data, &agent.id).await;
        let Some(port) = port.filter(|port| listening.iter().any(|each| each.port == *port)) else {
            let _ = socket.send(Message::text(refuse("not one of its ports"))).await;
            close(&mut socket, 1000).await;
            return;
        };
        let Ok(tcp) = TcpStream::connect(("127.0.0.1", port)).await else {
            close(&mut socket, 1011).await;
            return;
        };
        if socket.send(Message::text(json!({ "type": "connected" }).to_string())).await.is_err() {
            return;
        }
        relay(socket, &caller, tcp).await;
    })
}

async fn relay(mut socket: WebSocket, caller: &Caller, tcp: TcpStream) {
    let (mut reader, mut writer) = tcp.into_split();
    let mut buffer = vec![0u8; 64 * 1024];
    let lost = caller.loses(Scope::Terminal);
    tokio::pin!(lost);
    loop {
        tokio::select! {
            () = &mut lost => {
                super::engine::cut(&mut socket).await;
                return;
            }
            read = reader.read(&mut buffer) => match read {
                Ok(0) | Err(_) => {
                    close(&mut socket, 1000).await;
                    return;
                }
                Ok(n) => {
                    if socket.send(Message::Binary(buffer[..n].to_vec().into())).await.is_err() {
                        return;
                    }
                }
            },
            received = socket.recv() => match received {
                Some(Ok(Message::Binary(bytes))) => {
                    if writer.write_all(&bytes).await.is_err() {
                        close(&mut socket, 1011).await;
                        return;
                    }
                }
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                Some(Ok(_)) => {}
            },
            () = tokio::time::sleep(IDLE) => {
                close(&mut socket, 1000).await;
                return;
            }
        }
    }
}
