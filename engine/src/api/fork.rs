use std::path::{Path, PathBuf};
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

use super::agents::{MOST_NAME, given_name, save};
use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, agent_of, ok};
use crate::drivers;
use crate::ids;
use crate::model::{AgentRecord, AgentState};
use crate::tokens::Caller;

const FORKED_WITHIN: Duration = Duration::from_secs(60);
const FORK_SUFFIX: &str = " fork";

const AGENT_ENDED: Refusal = Refusal(StatusCode::CONFLICT, "agent_ended");
const AGENT_UNAVAILABLE: Refusal = Refusal(StatusCode::CONFLICT, "agent_unavailable");
const FORK_UNAVAILABLE: Refusal = Refusal(StatusCode::CONFLICT, "fork_unavailable");
const INTERNAL_ERROR: Refusal = Refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");

pub fn routes() -> Router<Arc<Engine>> {
    Router::new().route("/v1/agents/{id}/fork", post(fork))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ForkRequest {
    event: u64,
    name: Option<String>,
}

struct Forked {
    last: u64,
    draft: Option<String>,
}

struct Made {
    path: PathBuf,
    kept: bool,
}

impl Drop for Made {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn fork_name(source: &str) -> String {
    let room = MOST_NAME - FORK_SUFFIX.chars().count();
    let cut: String = source.chars().take(room).collect();
    format!("{}{FORK_SUFFIX}", cut.trim_end())
}

async fn fork(
    State(engine): Shared,
    Extension(caller): Extension<Caller>,
    Param(id): Param<String>,
    Body(request): Body<ForkRequest>,
) -> Answer {
    if request.event == 0 {
        return Err(INVALID_REQUEST);
    }
    let name = request.name.as_deref().map(given_name).transpose()?;
    let source = agent_of(&engine, &id)?;
    if source.command.is_some() {
        return Err(AGENT_UNAVAILABLE);
    }
    if source.state == AgentState::Ended {
        return Err(AGENT_ENDED);
    }
    if source.profile.as_deref() == Some(crate::profiles::WORKSPACE) {
        return Err(FORK_UNAVAILABLE);
    }
    let new_id = ids::agent();
    let mut made = make_folder(&drivers::folder(&engine, &new_id))?;
    if let Err(why) = drivers::ensure(&engine, &source).await {
        eprintln!("murmello-engine: {} couldn't be forked: {why}", source.id);
        return Err(AGENT_UNAVAILABLE);
    }
    if source.state == AgentState::Created {
        super::conversation::started(&engine, &source.id);
    }
    drivers::follow(engine.clone(), source.id.clone());
    let forked = ask(&source.id, &caller, request.event, &made.path.join("conversation")).await?;
    made.kept = true;

    let now = crate::now();
    let mut agent = AgentRecord {
        id: new_id,
        named: name.is_some(),
        name: name.unwrap_or_else(|| fork_name(&source.name)),
        runtime: source.runtime.clone(),
        state: AgentState::Created,
        revision: 0,
        created_at: now.clone(),
        updated_at: now,
        reason: None,
        folder: drivers::launch_folder(&source).to_string_lossy().into_owned(),
        worktree: None,
        directory: None,
        activity: None,
        waiting: None,
        waiting_terminals: Vec::new(),
        notices: Vec::new(),
        sandbox: source.sandbox,
        command: None,
        profile: source.profile.clone(),
        ended_at: None,
        unlanded: None,
        computer: None,
    };
    save(&engine, &mut agent);
    engine.store.put_agent_start(&agent.id, &engine.store.agent_start(&source.id).unwrap_or_default());
    engine.store.put_agent_seen(&agent.id, forked.last);
    let mut answer = json!({ "agent": agent });
    if let Some(draft) = forked.draft {
        answer["draft"] = json!(draft);
    }
    ok(StatusCode::CREATED, answer)
}

fn make_folder(folder: &Path) -> Result<Made, Refusal> {
    use std::os::unix::fs::DirBuilderExt as _;
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent).map_err(|_| INTERNAL_ERROR)?;
    }
    let path = std::path::absolute(folder).map_err(|_| INTERNAL_ERROR)?;
    std::fs::DirBuilder::new().mode(0o700).create(&path).map_err(|_| INTERNAL_ERROR)?;
    Ok(Made { path, kept: false })
}

async fn ask(agent: &str, caller: &Caller, event: u64, directory: &Path) -> Result<Forked, Refusal> {
    let named = json!({ "type": "caller", "name": caller.name });
    let fork = json!({ "type": "fork", "event": event, "directory": directory });
    let said = async {
        let stream = UnixStream::connect(drivers::socket(agent)).await.map_err(|_| AGENT_UNAVAILABLE)?;
        let (reader, mut writer) = stream.into_split();
        writer.write_all(format!("{named}\n{fork}\n").as_bytes()).await.map_err(|_| AGENT_UNAVAILABLE)?;
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(frame) = serde_json::from_str::<Value>(&line) else { continue };
            match frame["type"].as_str() {
                Some("forked") => {
                    let last = frame["last"].as_u64().ok_or(AGENT_UNAVAILABLE)?;
                    let draft = frame["draft"].as_str().map(str::to_owned);
                    return Ok(Forked { last, draft });
                }
                Some("refused") if frame["reason"] == "fork_unavailable" => return Err(FORK_UNAVAILABLE),
                Some("refused") => return Err(AGENT_UNAVAILABLE),
                _ => {}
            }
        }
        Err(AGENT_UNAVAILABLE)
    };
    tokio::time::timeout(FORKED_WITHIN, said).await.unwrap_or(Err(AGENT_UNAVAILABLE))
}
