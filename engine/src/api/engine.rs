use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use super::{Answer, Body, Params, Refusal, Shared, ok};
use crate::events::Said;
use crate::model::RuntimeType;
use crate::runtimes;
use crate::tokens::{Caller, Remote, Scope};

const PING_EVERY: Duration = Duration::from_secs(25);

pub fn routes() -> Router<Arc<super::Engine>> {
    Router::new()
        .route("/v1/engine", get(describe))
        .route("/v1/runtimes", get(list_runtimes))
        .route("/v1/runtimes/{type}/update", put(set_update).post(look_for_update))
        .route("/v1/events", get(open_events))
        .route("/v1/remote", get(read_remote).put(set_remote))
}

async fn describe(Extension(caller): Extension<Caller>) -> Answer {
    let (generation, revision) = crate::contract_version();
    ok(
        StatusCode::OK,
        json!({
            "version": crate::VERSION,
            "contract": { "generation": generation, "revision": revision },
            "conversationFeatures": ["subagent", "starting"],
            "endedKeptDays": crate::ended::KEPT_DAYS,
            "caller": caller,
        }),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoteAccess {
    level: Remote,
}

async fn read_remote(State(engine): Shared) -> Answer {
    ok(StatusCode::OK, json!({ "level": *engine.level.borrow() }))
}

async fn set_remote(State(engine): Shared, Body(request): Body<RemoteAccess>) -> Answer {
    crate::tokens::set_remote(&engine.store, request.level);
    engine.level.send_replace(request.level);
    ok(StatusCode::OK, json!({ "level": request.level }))
}

async fn list_runtimes() -> Answer {
    let listed = runtimes::list().await;
    if listed.iter().any(|runtime| runtime.usable() && runtime.models.is_empty()) {
        crate::drivers::ask_models();
    }
    ok(StatusCode::OK, json!({ "runtimes": listed }))
}

fn held(kind: &str) -> Result<&'static runtimes::Known, Refusal> {
    let unknown = Refusal(StatusCode::NOT_FOUND, "runtime_not_found");
    let Some(known) = RuntimeType::new(kind).and_then(|kind| runtimes::known(&kind)) else { return Err(unknown) };
    if known.own_copy { Ok(known) } else { Err(Refusal(StatusCode::CONFLICT, "updates_unavailable")) }
}

async fn runtime_answer(status: StatusCode, known: &runtimes::Known) -> Answer {
    ok(status, json!({ "runtime": runtimes::get(&known.kind).await }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRequest {
    auto: bool,
}

async fn set_update(Param(kind): Param<String>, Body(request): Body<UpdateRequest>) -> Answer {
    let known = held(&kind)?;
    crate::updates::set_auto(known, request.auto);
    runtime_answer(StatusCode::OK, known).await
}

async fn look_for_update(Param(kind): Param<String>) -> Answer {
    let known = held(&kind)?;
    crate::updates::look_soon(known, true);
    runtime_answer(StatusCode::ACCEPTED, known).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventsQuery {
    since: Option<u64>,
}

async fn open_events(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Params(query): Params<EventsQuery>,
    upgrade: WebSocketUpgrade,
) -> Answer {
    let events = engine.events.subscribe();
    let latest = engine.events.latest();
    let missed = match query.since {
        None => Vec::new(),
        Some(since) => engine.events.replay(since, latest).unwrap_or_else(|| vec![json!({ "type": "resync" })]),
    };
    Ok(upgrade.on_upgrade(move |socket| follow(socket, caller, events, latest, missed)))
}

async fn say(socket: &mut WebSocket, frame: &serde_json::Value) -> bool {
    socket.send(Message::text(frame.to_string())).await.is_ok()
}

pub const NO_LONGER_ALLOWED: u16 = 4403;

pub async fn cut(socket: &mut WebSocket) {
    let close = CloseFrame { code: NO_LONGER_ALLOWED, reason: "forbidden".into() };
    let _ = socket.send(Message::Close(Some(close))).await;
}

async fn follow(
    mut socket: WebSocket,
    caller: Caller,
    mut events: tokio::sync::broadcast::Receiver<Said>,
    latest: u64,
    missed: Vec<serde_json::Value>,
) {
    if !say(&mut socket, &json!({ "type": "hello", "seq": latest })).await {
        return;
    }
    for frame in &missed {
        if !say(&mut socket, frame).await {
            return;
        }
    }
    let mut ping = tokio::time::interval_at(tokio::time::Instant::now() + PING_EVERY, PING_EVERY);
    let lost = caller.loses(Scope::Read);
    tokio::pin!(lost);
    loop {
        let frame = tokio::select! {
            () = &mut lost => {
                cut(&mut socket).await;
                return;
            }
            event = events.recv() => match event {
                Ok(said) if said.seq <= latest => continue,
                Ok(said) => said.frame,
                Err(RecvError::Lagged(_)) => Arc::new(json!({ "type": "resync" })),
                Err(RecvError::Closed) => return,
            },
            _ = ping.tick() => Arc::new(json!({ "type": "ping" })),
            received = socket.recv() => match received {
                Some(Ok(_)) => continue,
                _ => return,
            },
        };
        if !say(&mut socket, &frame).await {
            return;
        }
    }
}
