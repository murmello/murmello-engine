//! Ended agents: what each still holds, and their removal once they have been ended for a time. An ended agent keeps
//! its folder, its worktree and its conversation, so it can be started again; one nobody starts again is removed, with
//! its worktree's checkout, unless that checkout holds work its base doesn't have.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::api::Engine;
use crate::events::Event;
use crate::model::{AgentRecord, AgentState};
use crate::{drivers, terminals, worktree};

/// How many days an ended agent is kept before it is removed.
pub const KEPT_DAYS: i64 = 30;

/// How often the ended agents are looked at: a day more or less of thirty is the same to the person, and what a
/// worktree holds changes only when they work in it by hand.
const LOOK_EVERY: Duration = Duration::from_hours(1);

/// What an agent's worktree holds that removing it would lose, or lose sight of: `changes` never committed, else
/// `commits` its base doesn't have. None without a worktree, and when its checkout is no longer there. A checkout
/// that can't be read is taken to hold changes: nothing is removed on a guess.
pub async fn held(engine: &Engine, agent: &AgentRecord) -> Option<String> {
    let made = agent.worktree.as_ref()?;
    if !Path::new(&made.path).is_dir() {
        return None;
    }
    let kept = match worktree::Kept::read(&drivers::folder(engine, &agent.id).join("worktree.json")) {
        Some(kept) => kept,
        None => worktree::kept_for(Path::new(&agent.folder), made).await,
    };
    let word = match worktree::status(made, &kept).await {
        Ok(status) if status.changed > 0 => "changes",
        Ok(status) if status.ahead > 0 => "commits",
        Ok(_) => return None,
        Err(_) => "changes",
    };
    Some(word.to_owned())
}

/// Whether another agent works in an agent's worktree: a fork is started where its source works.
fn shared(engine: &Engine, agent: &AgentRecord, worktree: &Path) -> bool {
    engine.store.agents().iter().any(|other| {
        other.id != agent.id
            && (Path::new(&other.folder).starts_with(worktree) || drivers::workplace(other).starts_with(worktree))
    })
}

/// An ended agent removed for good: its worktree's checkout (its branch and its commits stay in the repository), its
/// shells, its conversation and its record. Its folder stays as it is, and so does a checkout another agent works in.
pub async fn remove(engine: &Engine, agent: &AgentRecord) {
    if let Some(made) = agent.worktree.as_ref().filter(|made| !shared(engine, agent, Path::new(&made.path))) {
        // Its repository as the engine kept it: the agent's folder need not be in it (one that holds the repository).
        let kept = worktree::Kept::read(&drivers::folder(engine, &agent.id).join("worktree.json"));
        let repository = kept.map_or_else(|| agent.folder.clone(), |kept| kept.repository);
        worktree::remove(Path::new(&repository), made).await;
    }
    terminals::close_all(&engine.terminals, &agent.id).await;
    drivers::remove(engine, &agent.id);
    engine.store.remove_agent(&agent.id);
    engine.events.send(Event::AgentRemoved { id: agent.id.clone() });
}

/// Whether a time the API wrote is at least `KEPT_DAYS` ago. A time that can't be read is not.
fn long_ago(time: &str) -> bool {
    time.parse::<jiff::Timestamp>()
        .is_ok_and(|then| jiff::Timestamp::now().as_second() - then.as_second() >= KEPT_DAYS * 24 * 60 * 60)
}

/// One look at every ended agent: what it holds is read again, and one ended long enough that holds nothing is
/// removed.
async fn look(engine: &Engine) {
    for listed in engine.store.agents() {
        if listed.state != AgentState::Ended {
            continue;
        }
        let holds = held(engine, &listed).await;
        // Read again: a route may have started it, or removed it, while its worktree was read.
        let Some(mut agent) = engine.store.agent(&listed.id) else { continue };
        if agent.state != AgentState::Ended {
            continue;
        }
        // One ended with no time kept counts from its last change, which is kept as its time from here on.
        let since = agent.ended_at.clone().unwrap_or_else(|| agent.updated_at.clone());
        if holds.is_none() && long_ago(&since) {
            remove(engine, &agent).await;
            continue;
        }
        if agent.unlanded != holds || agent.ended_at.is_none() {
            agent.unlanded = holds;
            agent.ended_at = Some(since);
            agent.revision = engine.store.next_revision();
            agent.updated_at = crate::now();
            engine.store.put_agent(&agent);
            engine.events.agent(&agent);
        }
    }
}

/// Looks at the ended agents when the engine starts and every hour after, for as long as it runs.
pub fn watch(engine: Arc<Engine>) {
    tokio::spawn(async move {
        loop {
            look(&engine).await;
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}
