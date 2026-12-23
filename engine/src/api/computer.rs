use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, agent_of, ok};
use crate::computer::{self, Permission};
use crate::tokens::{Caller, Scope};

const PING_EVERY: Duration = Duration::from_secs(25);
const UNAVAILABLE: Refusal = Refusal(StatusCode::CONFLICT, "computer_unavailable");

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/computer", get(read).put(set))
        .route("/v1/computer/permissions", post(ask))
        .route("/v1/computer/apps/{app}", delete(disallow))
        .route("/v1/agents/{id}/computer", get(watch).put(set_for))
        .route("/v1/agents/{id}/computer/answer", post(answer))
        .route("/v1/agents/{id}/computer/{act}", post(act))
}

fn now(engine: &Engine, permissions: Option<&computer::Permissions>) -> Answer {
    ok(
        StatusCode::OK,
        json!({
            "on": engine.computer.on(),
            "available": computer::program().is_some(),
            "permissions": permissions,
            "apps": computer::apps(engine),
            "without": engine.computer.without(),
        }),
    )
}

async fn read(State(engine): Shared) -> Answer {
    now(&engine, computer::permissions(None).await.as_ref())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    on: bool,
}

async fn set(State(engine): Shared, Body(choice): Body<Choice>) -> Answer {
    if choice.on && computer::program().is_none() {
        return Err(UNAVAILABLE);
    }
    computer::set(&engine, choice.on).await;
    now(&engine, computer::permissions(None).await.as_ref())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Asked {
    permission: Permission,
}

async fn ask(State(engine): Shared, Body(asked): Body<Asked>) -> Answer {
    let permissions = computer::permissions(Some(asked.permission)).await.ok_or(UNAVAILABLE)?;
    now(&engine, Some(&permissions))
}

async fn disallow(State(engine): Shared, Param(app): Param<String>) -> Answer {
    computer::disallow(&engine, &app);
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn set_for(State(engine): Shared, Param(id): Param<String>, Body(choice): Body<Choice>) -> Answer {
    let agent = agent_of(&engine, &id)?;
    computer::set_for(&engine, &agent, choice.on).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answered {
    id: u64,
    answer: computer::Answer,
}

async fn answer(State(engine): Shared, Param(id): Param<String>, Body(said): Body<Answered>) -> Answer {
    agent_of(&engine, &id)?;
    if !engine.computer.answers(&id, said.id, said.answer) {
        return Err(Refusal(StatusCode::CONFLICT, "question_answered"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn act(State(engine): Shared, Param((id, act)): Param<(String, String)>) -> Answer {
    let agent = agent_of(&engine, &id)?;
    match act.as_str() {
        "stop" => computer::stop(&engine, &agent).await,
        "pause" => computer::pause(&engine, &agent, true).await,
        "resume" => computer::pause(&engine, &agent, false).await,
        "continue" => computer::go_on(&engine, &id).await,
        "show" => engine.computer.shows(&id),
        _ => return Err(INVALID_REQUEST),
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn watch(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param(id): Param<String>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, Refusal> {
    agent_of(&engine, &id)?;
    Ok(upgrade.on_upgrade(move |mut socket| async move {
        follow(&engine, &caller, &id, &mut socket).await;
        engine.computer.unwatch(&id);
    }))
}

async fn say(socket: &mut WebSocket, words: &Value) -> bool {
    socket.send(Message::text(words.to_string())).await.is_ok()
}

async fn follow(engine: &Engine, caller: &Caller, id: &str, socket: &mut WebSocket) {
    let mut watching = engine.computer.watch(id);
    for words in &watching.first {
        if !say(socket, words).await {
            return;
        }
    }
    watching.picture.mark_changed();
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
    let lost = caller.loses(Scope::Read);
    tokio::pin!(lost);
    loop {
        tokio::select! {
            () = &mut lost => {
                super::engine::cut(socket).await;
                return;
            }
            words = watching.said.recv() => match words {
                Ok(words) => {
                    if !say(socket, &words).await {
                        return;
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    if !say(socket, &engine.computer.now(id)).await {
                        return;
                    }
                }
                Err(RecvError::Closed) => return,
            },
            changed = watching.picture.changed() => {
                if changed.is_err() {
                    return;
                }
                let picture = watching.picture.borrow_and_update().clone();
                if let Some(picture) = picture
                    && socket.send(Message::binary(picture.to_vec())).await.is_err()
                {
                    return;
                }
            }
            _ = ping.tick() => {
                if !say(socket, &json!({ "type": "ping" })).await {
                    return;
                }
            }
            received = socket.recv() => match received {
                Some(Ok(_)) => {}
                _ => return,
            },
        }
    }
}
