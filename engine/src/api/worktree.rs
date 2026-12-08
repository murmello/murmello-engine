//! An agent's worktree (`/v1/agents/{id}/worktree`): where it stands against its base, its choices (what a turn's end
//! does with it, how its work lands), its base brought into it, and its branch landed. Bringing in and landing wait for
//! the agent's turn to end. An agent's own driver also says here when its session moved into a worktree by itself, or
//! out of it: the engine takes that worktree up as the agent's, or lets it go, so every app sees where the agent works.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use serde::Deserialize;
use serde_json::json;

use super::agents::{agent_answer, save};
use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, agent_of, idle_agent, ok};
use crate::model::{AgentRecord, AgentWorktree};
use crate::worktree::{self, Kept, Outcome, Stopped};

const NO_WORKTREE: Refusal = Refusal(StatusCode::NOT_FOUND, "no_worktree");

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/agents/{id}/worktree", get(read).patch(choose).post(adopt).delete(leave))
        .route("/v1/agents/{id}/directory", put(place))
        .route("/v1/agents/{id}/worktree/update", post(update))
        .route("/v1/agents/{id}/worktree/merge", post(merge))
}

impl From<Stopped> for Refusal {
    fn from(stopped: Stopped) -> Refusal {
        match stopped {
            Stopped::Dirty => Refusal(StatusCode::CONFLICT, "worktree_dirty"),
            Stopped::NoBase => Refusal(StatusCode::CONFLICT, "no_base"),
            Stopped::UpdateFailed(why) => {
                eprintln!("murmello-engine: a worktree update failed: {why}");
                Refusal(StatusCode::CONFLICT, "update_failed")
            }
            Stopped::MergeFailed(why) => {
                eprintln!("murmello-engine: a worktree landing failed: {why}");
                Refusal(StatusCode::CONFLICT, "merge_failed")
            }
        }
    }
}

fn kept_path(engine: &Engine, id: &str) -> PathBuf {
    crate::drivers::folder(engine, id).join("worktree.json")
}

/// The agent's worktree and what the engine keeps beside it, worked out and kept for one made before it was.
async fn of(engine: &Engine, agent: &AgentRecord) -> Result<(AgentWorktree, Kept), Refusal> {
    let made = agent.worktree.clone().ok_or(NO_WORKTREE)?;
    let at = kept_path(engine, &agent.id);
    let kept = if let Some(kept) = Kept::read(&at) {
        kept
    } else {
        let kept = worktree::kept_for(Path::new(&agent.folder), &made).await;
        kept.write(&at);
        kept
    };
    Ok((made, kept))
}

async fn answer(made: &AgentWorktree, kept: &Kept, outcome: Outcome) -> Answer {
    let now = worktree::status(made, kept).await.map_err(|why| {
        eprintln!("murmello-engine: a worktree's status couldn't be read: {why}");
        Refusal(StatusCode::CONFLICT, "update_failed")
    })?;
    let conflicts = if outcome.conflicts.is_empty() { now.conflicts } else { outcome.conflicts };
    let mut said = json!({
        "path": made.path,
        "branch": now.branch,
        "ahead": now.ahead,
        "behind": now.behind,
        "changed": now.changed,
        "outcome": outcome.word,
        "finish": kept.finish,
        "method": kept.method,
    });
    if let Some(base) = now.base {
        said["base"] = json!(base);
    }
    if !conflicts.is_empty() {
        said["conflicts"] = json!(conflicts);
    }
    if let Some(commit) = outcome.commit {
        said["commit"] = json!(commit);
    }
    ok(StatusCode::OK, json!({ "worktree": said }))
}

fn status_only() -> Outcome {
    Outcome { word: "status", conflicts: Vec::new(), commit: None }
}

async fn read(State(engine): Shared, Param(id): Param<String>) -> Answer {
    let agent = agent_of(&engine, &id)?;
    let (made, kept) = of(&engine, &agent).await?;
    answer(&made, &kept, status_only()).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choice {
    finish: Option<String>,
    method: Option<String>,
}

async fn choose(State(engine): Shared, Param(id): Param<String>, Body(choice): Body<Choice>) -> Answer {
    let finish_ok = choice.finish.as_deref().is_none_or(|finish| ["ask", "turn", "keep"].contains(&finish));
    let method_ok = choice.method.as_deref().is_none_or(|method| ["merge", "squash"].contains(&method));
    if !finish_ok || !method_ok || (choice.finish.is_none() && choice.method.is_none()) {
        return Err(INVALID_REQUEST);
    }
    let agent = agent_of(&engine, &id)?;
    let (made, mut kept) = of(&engine, &agent).await?;
    if let Some(finish) = choice.finish {
        kept.finish = finish;
    }
    if let Some(method) = choice.method {
        kept.method = method;
    }
    kept.write(&kept_path(&engine, &id));
    answer(&made, &kept, status_only()).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Adopt {
    path: String,
    /// Only asks whether the worktree could be taken up: nothing is recorded.
    #[serde(default)]
    check: bool,
}

/// Takes up the worktree an agent's session moved into as where the agent works: asked by the agent's own driver, as
/// its coding agent enters one mid-conversation. An agent the engine made a worktree for keeps that one; one that had
/// taken up another moves to this one. The driver first asks whether it could be (`check`), before the session moves,
/// so a worktree another agent works in is refused while there is still time to stay out of it.
async fn adopt(State(engine): Shared, Param(id): Param<String>, Body(asked): Body<Adopt>) -> Answer {
    let mut agent = agent_of(&engine, &id)?;
    let path = Path::new(&asked.path);
    if !path.is_absolute() || agent.command.is_some() {
        return Err(INVALID_REQUEST);
    }
    if agent.worktree.as_ref().is_some_and(|made| !made.adopted) {
        return Err(Refusal(StatusCode::CONFLICT, "worktree_exists"));
    }
    let (made, kept) = worktree::adopt(Path::new(&agent.folder), path).await.map_err(|unfit| match unfit {
        worktree::Unfit::NotAWorktree => Refusal(StatusCode::CONFLICT, "not_a_worktree"),
        worktree::Unfit::Elsewhere => Refusal(StatusCode::CONFLICT, "worktree_elsewhere"),
    })?;
    let taken =
        |other: &AgentRecord| other.id != agent.id && other.worktree.as_ref().is_some_and(|w| w.path == made.path);
    if engine.store.agents().iter().any(taken) {
        return Err(Refusal(StatusCode::CONFLICT, "worktree_taken"));
    }
    if asked.check {
        return agent_answer(StatusCode::OK, &agent);
    }
    if agent.worktree.as_ref().is_none_or(|had| had.path != made.path) {
        kept.write(&kept_path(&engine, &id));
    }
    agent.worktree = Some(made);
    // A session that steps into a worktree is at its top, which is now where the agent works.
    agent.directory = None;
    save(&engine, &mut agent);
    agent_answer(StatusCode::OK, &agent)
}

/// Lets go of a worktree the engine took up, as the agent's session leaves it: the agent works in its folder again.
/// The checkout is left as it is, kept or removed by whoever left it. One the engine made stays the agent's.
async fn leave(State(engine): Shared, Param(id): Param<String>) -> Answer {
    let mut agent = agent_of(&engine, &id)?;
    match &agent.worktree {
        None => {}
        Some(made) if !made.adopted => return Err(Refusal(StatusCode::CONFLICT, "worktree_not_adopted")),
        Some(_) => {
            agent.worktree = None;
            agent.directory = None;
            let _ = std::fs::remove_file(kept_path(&engine, &id));
            save(&engine, &mut agent);
        }
    }
    agent_answer(StatusCode::OK, &agent)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Place {
    path: String,
}

/// Where an agent's session is now, as its own driver says each time the coding agent changes its working folder, and
/// as each session opens. Kept on the agent's record (`directory`) only while it is somewhere other than where the
/// agent works, so an app shows where its commands run. Nothing else follows it: the agent's files and git are read
/// where it works.
async fn place(State(engine): Shared, Param(id): Param<String>, Body(said): Body<Place>) -> Answer {
    let mut agent = agent_of(&engine, &id)?;
    let path = Path::new(&said.path);
    if !path.is_absolute() || agent.command.is_some() {
        return Err(INVALID_REQUEST);
    }
    let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let at = real(path);
    let elsewhere = at != real(&crate::drivers::workplace(&agent));
    let directory = elsewhere.then(|| at.to_string_lossy().into_owned());
    if agent.directory != directory {
        agent.directory = directory;
        save(&engine, &mut agent);
    }
    agent_answer(StatusCode::OK, &agent)
}

async fn update(State(engine): Shared, Param(id): Param<String>) -> Answer {
    let agent = idle_agent(&engine, &id)?;
    let (made, kept) = of(&engine, &agent).await?;
    let outcome = worktree::update(&made, &kept).await?;
    answer(&made, &kept, outcome).await
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct MergeRequest {
    method: Option<String>,
    message: Option<String>,
}

async fn merge(State(engine): Shared, Param(id): Param<String>, body: axum::body::Bytes) -> Answer {
    let asked: MergeRequest = if body.is_empty() {
        MergeRequest::default()
    } else {
        serde_json::from_slice(&body).map_err(|_| INVALID_REQUEST)?
    };
    if asked.method.as_deref().is_some_and(|method| method != "merge" && method != "squash") {
        return Err(INVALID_REQUEST);
    }
    let message = match asked.message.as_deref().map(str::trim) {
        None => None,
        Some(text) if text.is_empty() || text.chars().count() > 5000 || text.contains('\0') => {
            return Err(INVALID_REQUEST);
        }
        Some(text) => Some(text.to_owned()),
    };
    let agent = idle_agent(&engine, &id)?;
    let (made, mut kept) = of(&engine, &agent).await?;
    let squash = asked.method.as_deref().unwrap_or(&kept.method) == "squash";
    let message = message.unwrap_or_else(|| format!("Land {} ({})", made.branch, agent.name));
    let outcome = worktree::merge(&made, &mut kept, squash, &message).await?;
    kept.write(&kept_path(&engine, &id));
    answer(&made, &kept, outcome).await
}
