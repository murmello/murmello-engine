//! The engine's events (`GET /v1/events`): each record as it changes, and what happened to an agent (a turn started or
//! ended, it waits for the person, it failed or ended), sent to every app connected. A slow app that falls behind is
//! told `resync` and reads its lists again, rather than hold the others up.
//!
//! Each event has a sequence number and is kept in a journal in `engine.db`, so an app that was away is sent what it
//! missed. A record's event is kept as a marker alone (its type and the record's id): on replay the record is read as
//! it is now and sent once, at its latest marker's place, since only its newest copy matters. What happened to an
//! agent is told from how its record changed, against what was last seen of it, and is kept whole; it also runs the
//! person's hooks (`hooks`).

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

use crate::hooks::Hooks;
use crate::model::{AgentRecord, AgentState, Board};
use crate::store::Store;

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type")]
pub enum Event {
    #[serde(rename = "agent")]
    Agent { agent: Box<AgentRecord> },
    #[serde(rename = "agent.removed")]
    AgentRemoved { id: String },
    #[serde(rename = "board")]
    Board { board: Box<Board> },
    #[serde(rename = "board.removed")]
    BoardRemoved { id: String },
}

impl Event {
    /// Its type and the id of the record it is about: its marker in the journal.
    fn marker(&self) -> (&'static str, &str) {
        match self {
            Event::Agent { agent } => ("agent", &agent.id),
            Event::AgentRemoved { id } => ("agent.removed", id),
            Event::Board { board } => ("board", &board.id),
            Event::BoardRemoved { id } => ("board.removed", id),
        }
    }
}

/// What happened to an agent, as its events are typed: the only ones a hook runs on.
pub const LIFECYCLE: [&str; 5] =
    ["agent.turn.started", "agent.turn.ended", "agent.waiting", "agent.failed", "agent.ended"];

/// An event as it is sent: its sequence number and its frame, `seq` included.
#[derive(Clone, Debug)]
pub struct Said {
    pub seq: u64,
    pub frame: Arc<Value>,
}

/// How many events a connection may fall behind before it is told to read its lists again.
const KEPT: usize = 256;

/// What was last seen of an agent: what its next record is compared with.
struct Seen {
    state: AgentState,
    approval: Option<String>,
    terminals: HashSet<String>,
}

impl Seen {
    fn of(agent: &AgentRecord) -> Seen {
        Seen {
            state: agent.state,
            approval: agent.waiting.as_ref().map(|waiting| waiting.approval_id.clone()),
            terminals: agent.waiting_terminals.iter().map(|terminal| terminal.session.clone()).collect(),
        }
    }
}

struct Shared {
    sender: broadcast::Sender<Said>,
    journal: Store,
    /// Held while an event is kept and sent, so events go out in the order of their sequence numbers.
    seen: Mutex<HashMap<String, Seen>>,
    hooks: Hooks,
}

#[derive(Clone)]
pub struct Events {
    shared: Arc<Shared>,
}

impl Default for Events {
    /// Events journaled in memory, with hooks kept in memory alone: an engine with no data folder.
    fn default() -> Self {
        Events::with(Store::memory().expect("a store in memory"), Hooks::default())
    }
}

impl Events {
    /// The events of the engine whose data is in `data`: the journal in its `engine.db` (a connection of its own),
    /// and its hooks. What was last seen of each agent is its record now, so a restart announces nothing.
    pub fn open(data: &Path) -> Result<Events, String> {
        Ok(Events::with(Store::open(data)?, Hooks::open(data)))
    }

    fn with(journal: Store, hooks: Hooks) -> Events {
        let seen = journal.agents().iter().map(|agent| (agent.id.clone(), Seen::of(agent))).collect();
        let sender = broadcast::channel(KEPT).0;
        Events { shared: Arc::new(Shared { sender, journal, seen: Mutex::new(seen), hooks }) }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Seen>> {
        self.shared.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn send(&self, event: Event) {
        let mut seen = self.lock();
        let at = crate::now();
        let happened = match &event {
            Event::Agent { agent } => {
                let before = seen.insert(agent.id.clone(), Seen::of(agent));
                happened(before.as_ref(), agent, &at)
            }
            Event::AgentRemoved { id } => {
                seen.remove(id);
                Vec::new()
            }
            Event::Board { .. } | Event::BoardRemoved { .. } => Vec::new(),
        };
        let (kind, subject) = event.marker();
        let seq = self.shared.journal.keep_event(&at, kind, subject, "");
        self.say(seq, serde_json::to_value(event).expect("an event is JSON"));
        for frame in happened {
            let kind = frame["type"].as_str().unwrap_or_default().to_owned();
            let subject = frame["agent"]["id"].as_str().unwrap_or_default().to_owned();
            let seq = self.shared.journal.keep_event(&at, &kind, &subject, &frame.to_string());
            let said = self.say(seq, frame);
            self.shared.hooks.fire(&kind, &subject, &said.frame);
        }
    }

    /// Sends a frame with its sequence number. No app connected is not a failure: the next one reads the journal.
    fn say(&self, seq: u64, mut frame: Value) -> Said {
        frame["seq"] = json!(seq);
        let said = Said { seq, frame: Arc::new(frame) };
        let _ = self.shared.sender.send(said.clone());
        said
    }

    pub fn agent(&self, agent: &AgentRecord) {
        self.send(Event::Agent { agent: Box::new(agent.clone()) });
    }

    pub fn board(&self, board: &Board) {
        self.send(Event::Board { board: Box::new(board.clone()) });
    }

    /// The events from now on. A connection subscribes before it reads the journal, so it misses none between.
    pub fn subscribe(&self) -> broadcast::Receiver<Said> {
        self.shared.sender.subscribe()
    }

    /// The latest sequence number given, 0 before the first.
    pub fn latest(&self) -> u64 {
        self.shared.journal.journal_bounds().1
    }

    /// The events after `since`, up to `until`, as an app that saw `since` last is sent them: each record once, as it
    /// is now, at its latest marker's place, and one since removed not at all (its `removed` event follows). None when
    /// the journal no longer holds them all, or `since` is beyond `until` (the engine's data was replaced).
    pub fn replay(&self, since: u64, until: u64) -> Option<Vec<Value>> {
        if since > until {
            return None;
        }
        if since == until {
            return Some(Vec::new());
        }
        let (oldest, _) = self.shared.journal.journal_bounds();
        if oldest.is_none_or(|oldest| since.saturating_add(1) < oldest) {
            return None;
        }
        let kept = self.shared.journal.events_between(since, until);
        let mut latest: HashMap<(&str, &str), u64> = HashMap::new();
        for event in kept.iter().filter(|event| event.body.is_empty()) {
            latest.insert((&event.kind, &event.subject), event.seq);
        }
        let mut frames = Vec::with_capacity(kept.len());
        for event in &kept {
            let frame = if event.body.is_empty() {
                if latest.get(&(event.kind.as_str(), event.subject.as_str())) != Some(&event.seq) {
                    continue;
                }
                self.record(&event.kind, &event.subject)
            } else {
                serde_json::from_str::<Value>(&event.body).ok()
            };
            if let Some(mut frame) = frame {
                frame["seq"] = json!(event.seq);
                frames.push(frame);
            }
        }
        Some(frames)
    }

    /// A marker's event, with its record as it is now: none when the record is gone.
    fn record(&self, kind: &str, id: &str) -> Option<Value> {
        let event = match kind {
            "agent" => Event::Agent { agent: Box::new(self.shared.journal.agent(id)?) },
            "board" => Event::Board { board: Box::new(self.shared.journal.board(id)?) },
            "agent.removed" | "board.removed" => return Some(json!({ "type": kind, "id": id })),
            _ => return None,
        };
        serde_json::to_value(event).ok()
    }

    pub fn hooks(&self) -> &Hooks {
        &self.shared.hooks
    }
}

/// What happened to an agent, told from its record now and what was last seen of it (none for a new agent).
fn happened(before: Option<&Seen>, agent: &AgentRecord, at: &str) -> Vec<Value> {
    let was = before.map_or(AgentState::Created, |seen| seen.state);
    let mut out = Vec::new();
    let mut say = |kind: &str, detail: Value| {
        let mut frame = json!({ "type": kind, "at": at, "agent": { "id": agent.id, "name": agent.name } });
        if let (Some(frame), Value::Object(detail)) = (frame.as_object_mut(), detail) {
            frame.extend(detail);
        }
        out.push(frame);
    };
    if agent.state != was {
        match agent.state {
            AgentState::Running if matches!(was, AgentState::Created | AgentState::Starting | AgentState::Idle) => {
                say("agent.turn.started", json!({}));
            }
            AgentState::Idle if matches!(was, AgentState::Running | AgentState::WaitingUser) => {
                say("agent.turn.ended", json!({}));
            }
            AgentState::Failed => say("agent.failed", json!({ "reason": agent.reason })),
            AgentState::Ended => say("agent.ended", json!({})),
            _ => {}
        }
    }
    if let Some(waiting) = &agent.waiting
        && before.and_then(|seen| seen.approval.as_deref()) != Some(waiting.approval_id.as_str())
    {
        say("agent.waiting", json!({ "what": waiting.what, "approvalId": waiting.approval_id }));
    }
    for terminal in &agent.waiting_terminals {
        if !before.is_some_and(|seen| seen.terminals.contains(&terminal.session)) {
            say("agent.waiting", json!({ "what": "terminal", "session": terminal.session }));
        }
    }
    out
}
