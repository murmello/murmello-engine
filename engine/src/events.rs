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
    fn marker(&self) -> (&'static str, &str) {
        match self {
            Event::Agent { agent } => ("agent", &agent.id),
            Event::AgentRemoved { id } => ("agent.removed", id),
            Event::Board { board } => ("board", &board.id),
            Event::BoardRemoved { id } => ("board.removed", id),
        }
    }
}

pub const LIFECYCLE: [&str; 5] =
    ["agent.turn.started", "agent.turn.ended", "agent.waiting", "agent.failed", "agent.ended"];

#[derive(Clone, Debug)]
pub struct Said {
    pub seq: u64,
    pub frame: Arc<Value>,
}

const KEPT: usize = 256;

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
    seen: Mutex<HashMap<String, Seen>>,
    hooks: Hooks,
}

#[derive(Clone)]
pub struct Events {
    shared: Arc<Shared>,
}

impl Default for Events {
    fn default() -> Self {
        Events::with(Store::memory().expect("a store in memory"), Hooks::default())
    }
}

impl Events {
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

    pub fn subscribe(&self) -> broadcast::Receiver<Said> {
        self.shared.sender.subscribe()
    }

    pub fn latest(&self) -> u64 {
        self.shared.journal.journal_bounds().1
    }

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
