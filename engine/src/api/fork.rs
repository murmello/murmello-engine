//! An agent's conversation forked into a new agent (`POST /v1/agents/{id}/fork`), up to one of its events.
//!
//! The engine makes the new agent's own folder, empty, and asks the source's conversation host, on a connection of the
//! engine's own (`caller`, then `fork`), to copy the conversation up to that event into the folder its host will keep
//! its conversation in: its log, its state, and a session of the coding agent's own that holds the same history. Only once the host says `forked` is the new agent's
//! record made, copied from the source; any failure removes the folder and leaves no record. The new agent starts as
//! one just made does: its host is started when its conversation is first opened, and finds the copy in its folder.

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

/// How long the host is waited for to say the copy is made: it may start the coding agent to make the session.
const FORKED_WITHIN: Duration = Duration::from_secs(60);
/// What a default name ends with: the source's name, then this.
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
    /// The event the fork goes up to: a reply of the agent's, kept; or a message of the person's, left out and
    /// given back as the new agent's draft.
    event: u64,
    name: Option<String>,
}

/// What the host said of the copy: its last event, and the person's message to put back in the new agent's reply box,
/// when the fork went up to one.
struct Forked {
    last: u64,
    draft: Option<String>,
}

/// A folder made for the new agent, removed again when it is dropped before it is kept: a refusal, or a caller that
/// went away while the host was copying, leaves nothing behind.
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

/// The source's name followed by ` fork`, the name cut so the whole stays within `MOST_NAME` characters.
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
    // A program in a terminal has no conversation to fork.
    if source.command.is_some() {
        return Err(AGENT_UNAVAILABLE);
    }
    if source.state == AgentState::Ended {
        return Err(AGENT_ENDED);
    }
    // The Workspace agent's conversation is the one side chat: a copy of it would be a second.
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
    // A host keeps its conversation in a folder of its own inside the agent's, which the source's host makes.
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
        // The coding agent's session lives with the folder it was started in, so the fork is started in the same one,
        // as it is: a worktree of the source's is worked in, not made again.
        folder: drivers::launch_folder(&source).to_string_lossy().into_owned(),
        worktree: None,
        directory: None,
        board: None,
        activity: None,
        waiting: None,
        waiting_terminals: Vec::new(),
        notices: Vec::new(),
        sandbox: source.sandbox,
        command: None,
        // Its session is copied where the source keeps its own: in the same settings folder.
        profile: source.profile.clone(),
        ended_at: None,
        unlanded: None,
    };
    save(&engine, &mut agent);
    engine.store.put_agent_start(&agent.id, &engine.store.agent_start(&source.id).unwrap_or_default());
    // The copy's events are its history, not news: the engine's follower takes it up from its last one.
    engine.store.put_agent_seen(&agent.id, forked.last);
    let mut answer = json!({ "agent": agent });
    if let Some(draft) = forked.draft {
        answer["draft"] = json!(draft);
    }
    ok(StatusCode::CREATED, answer)
}

/// The new agent's own folder, made empty and the person's alone, as its driver's configuration will be kept there.
fn make_folder(folder: &Path) -> Result<Made, Refusal> {
    use std::os::unix::fs::DirBuilderExt as _;
    if let Some(parent) = folder.parent() {
        std::fs::create_dir_all(parent).map_err(|_| INTERNAL_ERROR)?;
    }
    // The host is told an absolute path: it runs in another folder than the engine.
    let path = std::path::absolute(folder).map_err(|_| INTERNAL_ERROR)?;
    std::fs::DirBuilder::new().mode(0o700).create(&path).map_err(|_| INTERNAL_ERROR)?;
    Ok(Made { path, kept: false })
}

/// The source's host asked to copy its conversation up to `event` into `directory`: what it said of the copy, or the
/// refusal to answer with. Its own `fork_unavailable` is said as is; any other refusal, or no answer in time, is
/// `agent_unavailable`.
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
