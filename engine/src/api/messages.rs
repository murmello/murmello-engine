use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Extension, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, agent_of, ok};
use crate::drivers;
use crate::ids;
use crate::model::{AgentRecord, AgentState};
use crate::tokens::Caller;

const DELIVERED_WITHIN: Duration = Duration::from_secs(10);
const MOST_TEXT: usize = 100_000;

const AGENT_ENDED: Refusal = Refusal(StatusCode::CONFLICT, "agent_ended");
const AGENT_UNAVAILABLE: Refusal = Refusal(StatusCode::CONFLICT, "agent_unavailable");

pub fn routes() -> Router<Arc<Engine>> {
    Router::new().route("/v1/agents/{id}/messages", post(send_message))
}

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

pub(super) fn text_valid(text: &str) -> Result<(), Refusal> {
    let length = text.chars().count();
    if length == 0 || length > MOST_TEXT {
        return Err(INVALID_REQUEST);
    }
    Ok(())
}

fn id_valid(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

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
    if agent.command.is_some() {
        if agent.state == AgentState::Created {
            return Err(AGENT_UNAVAILABLE);
        }
        let waits = matches!(when, When::Idle);
        let working =
            super::terminals::typed(engine, &agent.id, crate::terminal_agents::NAME, text, true, waits).await?;
        return Ok(if working { "handed" } else { "turn" }.to_owned());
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
