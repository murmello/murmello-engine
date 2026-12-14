use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::api::Engine;
use crate::events::Event;
use crate::model::{AgentRecord, AgentState};
use crate::{drivers, terminals, worktree};

pub const KEPT_DAYS: i64 = 30;

const LOOK_EVERY: Duration = Duration::from_hours(1);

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

fn shared(engine: &Engine, agent: &AgentRecord, worktree: &Path) -> bool {
    engine.store.agents().iter().any(|other| {
        other.id != agent.id
            && (Path::new(&other.folder).starts_with(worktree) || drivers::workplace(other).starts_with(worktree))
    })
}

pub async fn remove(engine: &Engine, agent: &AgentRecord) {
    if let Some(made) = agent.worktree.as_ref().filter(|made| !shared(engine, agent, Path::new(&made.path))) {
        let kept = worktree::Kept::read(&drivers::folder(engine, &agent.id).join("worktree.json"));
        let repository = kept.map_or_else(|| agent.folder.clone(), |kept| kept.repository);
        worktree::remove(Path::new(&repository), made).await;
    }
    terminals::close_all(&engine.terminals, &agent.id).await;
    drivers::remove(engine, &agent.id);
    engine.store.remove_agent(&agent.id);
    engine.events.send(Event::AgentRemoved { id: agent.id.clone() });
}

fn long_ago(time: &str) -> bool {
    time.parse::<jiff::Timestamp>()
        .is_ok_and(|then| jiff::Timestamp::now().as_second() - then.as_second() >= KEPT_DAYS * 24 * 60 * 60)
}

async fn look(engine: &Engine) {
    for listed in engine.store.agents() {
        if listed.state != AgentState::Ended {
            continue;
        }
        let holds = held(engine, &listed).await;
        let Some(mut agent) = engine.store.agent(&listed.id) else { continue };
        if agent.state != AgentState::Ended {
            continue;
        }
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

pub fn watch(engine: Arc<Engine>) {
    tokio::spawn(async move {
        loop {
            look(&engine).await;
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}
