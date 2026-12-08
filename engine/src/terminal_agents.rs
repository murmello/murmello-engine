//! Agents that are a program in a terminal (their runtime is `terminal`): the program the person named runs in one more
//! terminal of the agent, `agent`, held as its shells are (`terminals`), so it outlives the engine. No driver is started
//! for one. A watcher keeps each one's record from what its program reports of itself through the Program Status
//! Protocol (its own record, never one it named by an id):
//!
//! - `working`: running, its activity the report's message or title when it says one;
//! - `blocked`: waiting on the person, its terminal among the record's `waitingTerminals`, as a blocked shell is;
//! - `idle`, `done`, or nothing said: idle;
//! - `error`: idle (the program still runs), the report's message as the record's reason;
//! - the program ended, or its holder is gone (the computer restarted): ended, its exit code as the reason when known.
//!
//! The record is written by the watcher, and by the lifecycle routes as they start, restart and end the program: one at a
//! time (`lock`), so neither writes over what the other just wrote.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, MutexGuard};

use crate::api::Engine;
use crate::model::{Activity, AgentRecord, AgentState};
use crate::terminals::{self, status};

/// The terminal a terminal agent's program runs in, beside its shells.
pub const NAME: &str = "agent";

/// The size the program starts at, until an app attaches and says its own.
const COLS: u16 = 120;
const ROWS: u16 = 32;

const LOOK_EVERY: Duration = Duration::from_secs(1);

static WRITING: Mutex<()> = Mutex::const_new(());

/// Held while a terminal agent's record is read, changed and written.
pub async fn lock() -> MutexGuard<'static, ()> {
    WRITING.lock().await
}

/// The agent's program running in its folder (its worktree when it has one), started when it isn't.
pub async fn start(engine: &Engine, agent: &AgentRecord) -> Result<(), String> {
    let Some(command) = agent.command.as_deref() else { return Err("no_command".to_owned()) };
    let folder = crate::drivers::workplace(agent);
    terminals::ensure(&engine.terminals, &agent.id, NAME, &folder, Some(command), COLS, ROWS).await.map(drop)
}

/// The agent's program ended: its terminal hung up, then killed if it stays.
pub async fn stop(engine: &Engine, agent: &str) {
    terminals::close(&engine.terminals, agent, NAME).await;
}

/// Keeps every terminal agent's record as its program says, for as long as the engine runs. Its shells' waiting is
/// kept here too, as `inbox::watch` keeps it for every other agent.
pub fn watch(engine: Arc<Engine>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            for listed in engine.store.agents() {
                if listed.command.is_none()
                    || (listed.state == AgentState::Ended && listed.waiting_terminals.is_empty())
                {
                    continue;
                }
                let _alone = lock().await;
                // Read again under the lock: a route may have changed it since the list was read.
                let Some(mut agent) = engine.store.agent(&listed.id) else { continue };
                let found = terminals::list(&engine.terminals, &agent.id).await;
                let before = serde_json::to_value(&agent).ok();
                follow(&mut agent, &found);
                if serde_json::to_value(&agent).ok() == before {
                    continue;
                }
                if agent.state == AgentState::Ended && listed.state != AgentState::Ended {
                    agent.unlanded = crate::ended::held(&engine, &agent).await;
                }
                agent.revision = engine.store.next_revision();
                agent.updated_at = crate::now();
                engine.store.put_agent(&agent);
                engine.events.agent(&agent);
            }
        }
    });
}

/// The agent's record as its terminals are now.
fn follow(agent: &mut AgentRecord, found: &[terminals::Found]) {
    if matches!(agent.state, AgentState::Starting | AgentState::Running | AgentState::WaitingUser | AgentState::Idle) {
        match found.iter().find(|terminal| terminal.name == NAME) {
            Some(program) if program.alive && program.exit.is_none() => said(agent, program.status.status.as_ref()),
            gone => {
                agent.state = AgentState::Ended;
                agent.ended_at = Some(crate::now());
                agent.activity = None;
                agent.reason = gone.and_then(|program| program.exit).map(|code| match code {
                    -1 => "signal".to_owned(),
                    code => format!("exit {code}"),
                });
            }
        }
    }
    agent.waiting_terminals = crate::inbox::waiting_now(agent, found);
}

/// The record as the program's own report says.
fn said(agent: &mut AgentRecord, status: Option<&status::Status>) {
    let words = status.and_then(|status| status.msg.clone().or_else(|| status.title.clone()));
    let state = status.map(|status| status.state);
    agent.reason = None;
    match state {
        Some(status::State::Working) => {
            agent.state = AgentState::Running;
            agent.activity = words.map(|step| {
                let since = agent
                    .activity
                    .as_ref()
                    .filter(|was| was.step == step)
                    .map_or_else(crate::now, |was| was.since.clone());
                Activity { step, since }
            });
        }
        Some(status::State::Blocked) => {
            agent.state = AgentState::WaitingUser;
            agent.activity = None;
        }
        Some(status::State::Error) => {
            agent.state = AgentState::Idle;
            agent.activity = None;
            agent.reason = words;
        }
        Some(status::State::Idle | status::State::Done) | None => {
            agent.state = AgentState::Idle;
            agent.activity = None;
        }
    }
}
