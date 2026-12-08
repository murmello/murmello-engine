//! What waits for the person: each agent's approval or question (as its conversation says it, kept as the engine
//! follows it), and each of its shells whose program says it can't go on without them (the Program Status Protocol's
//! `blocked`). A watcher reads the shells' statuses every couple of seconds and keeps each agent's `waitingTerminals`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::api::Engine;
use crate::model::{AgentRecord, AgentState, WaitingTerminal};
use crate::terminals;

const LOOK_EVERY: Duration = Duration::from_secs(2);

fn blocked(status: &terminals::status::Statuses) -> Option<Value> {
    let said = status.status.as_ref()?;
    let value = serde_json::to_value(said).ok()?;
    (value["state"] == "blocked").then_some(value)
}

/// The agent's terminals whose program says it is blocked now, each waiting since it was first seen to be.
pub fn waiting_now(agent: &AgentRecord, found: &[terminals::Found]) -> Vec<WaitingTerminal> {
    found
        .iter()
        .filter(|terminal| terminal.alive && terminal.exit.is_none() && blocked(&terminal.status).is_some())
        .map(|terminal| WaitingTerminal {
            session: terminal.name.clone(),
            since: agent
                .waiting_terminals
                .iter()
                .find(|was| was.session == terminal.name)
                .map_or_else(crate::now, |was| was.since.clone()),
        })
        .collect()
}

/// Keeps every agent's `waitingTerminals` as its shells' programs say, for as long as the engine runs. A terminal
/// agent's are kept by its own watcher (`terminal_agents`), with the rest of its record.
pub fn watch(engine: Arc<Engine>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            for mut agent in engine.store.agents() {
                if agent.command.is_some()
                    || (matches!(agent.state, AgentState::Ended) && agent.waiting_terminals.is_empty())
                {
                    continue;
                }
                let found = terminals::list(&engine.terminals, &agent.id).await;
                let now = waiting_now(&agent, &found);
                let same = now.len() == agent.waiting_terminals.len()
                    && now.iter().zip(&agent.waiting_terminals).all(|(a, b)| a.session == b.session);
                if same {
                    continue;
                }
                agent.waiting_terminals = now;
                agent.revision = engine.store.next_revision();
                agent.updated_at = crate::now();
                engine.store.put_agent(&agent);
                engine.events.agent(&agent);
            }
        }
    });
}

/// Everything waiting, the longest waiting first.
pub async fn items(engine: &Engine) -> Vec<Value> {
    let mut items: Vec<(String, Value)> = Vec::new();
    let approvals = engine.approvals.lock().map(|held| held.clone()).unwrap_or_default();
    for agent in engine.store.agents() {
        let who = json!({ "id": agent.id, "name": agent.name });
        if let Some(waiting) = &agent.waiting {
            let mut item = json!({ "agent": who, "what": waiting.what, "since": waiting.since });
            if let Some(approval) = approvals.get(&agent.id) {
                item["approval"] = approval.clone();
            }
            items.push((waiting.since.clone(), item));
        }
        if agent.waiting_terminals.is_empty() {
            continue;
        }
        let found = terminals::list(&engine.terminals, &agent.id).await;
        for waiting in &agent.waiting_terminals {
            let Some(status) =
                found.iter().find(|terminal| terminal.name == waiting.session).and_then(|t| blocked(&t.status))
            else {
                continue;
            };
            let item = json!({
                "agent": who,
                "what": "terminal",
                "since": waiting.since,
                "terminal": { "session": waiting.session, "status": status },
            });
            items.push((waiting.since.clone(), item));
        }
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));
    items.into_iter().map(|(_, item)| item).collect()
}
