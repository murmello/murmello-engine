//! Who may call the engine, and what each may do. There are three callers, and a request's bearer resolves to one:
//!
//! - the owner, whose token the engine writes to `engine.json` as it starts, for the apps and the CLI on this computer:
//!   never limited;
//! - an agent's driver, whose token the engine makes as it starts the driver, kept only as its SHA-256 and bound to
//!   that agent (`for_driver`);
//! - the person's other computers, whose token the engine writes to `remote.json` as it starts, which the app on
//!   another computer reads over SSH: held to this machine's level (`Remote`), read again at each request and followed
//!   by every connection such a caller holds open (`Caller::loses`).

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::ids;
use crate::store::Store;

/// What a caller may do. Each route needs one (`api::NEEDS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Reading: every GET but a terminal, a terminal's output, a port's stream, the computer's folders and the engine's
    /// own settings; listening to a conversation and to the events.
    Read,
    /// A conversation's prompts, steering, cancelling, mode and model; attachments; a message sent to an agent.
    Send,
    /// Answering an approval or a question.
    Answer,
    /// Boards; writes to an agent's worktree, git and files.
    Manage,
    /// Making, starting, restarting, forking and ending agents, bringing up one never started, and finding the folder
    /// one is made in.
    Start,
    /// A terminal opened, read or closed, a port's stream: a shell, or a program's own port, on the machine.
    Terminal,
    /// The engine's own settings: hooks, which release of a coding agent this computer runs, what other computers
    /// may do here, and the tool servers its agents are given. The owner's alone.
    Admin,
    /// Acting as this agent: sending to another agent along its board's lines (`api::messages`), saying which worktree
    /// its session moved into or out of and which folder it is in (`api::worktree`), reading what the person's
    /// terminals beside it show, taking the tool servers it is given (`api::tool_servers`), and, for the Workspace
    /// agent, reaching the other agents (`api::workspace`). An agent's own driver's alone.
    Peer,
}

pub const ALL_SCOPES: [Scope; 8] =
    [Scope::Read, Scope::Send, Scope::Answer, Scope::Manage, Scope::Start, Scope::Terminal, Scope::Admin, Scope::Peer];

/// What the person's other computers may do here, one level for all of them. Each level holds the one before it; none
/// holds `admin` or `peer`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Remote {
    /// Nothing but asking what this engine is and what its level is.
    Off,
    /// Reading the agents, their conversations, files and changes, and the events.
    View,
    /// Messages, steering, stopping and answering; writes to their files and git; their terminals and the ports their
    /// programs listen on.
    Control,
    /// Making, starting, restarting, forking and ending agents too.
    Full,
}

impl Remote {
    fn scopes(self) -> &'static [Scope] {
        match self {
            Remote::Off => &[],
            Remote::View => &[Scope::Read],
            Remote::Control => &[Scope::Read, Scope::Send, Scope::Answer, Scope::Manage, Scope::Terminal],
            Remote::Full => &[Scope::Read, Scope::Send, Scope::Answer, Scope::Manage, Scope::Terminal, Scope::Start],
        }
    }

    fn allows(self, scope: Scope) -> bool {
        self.scopes().contains(&scope)
    }

    /// A level as it is written: `off`, `view`, `control` or `full`.
    pub fn parse(text: &str) -> Option<Remote> {
        serde_json::from_value(serde_json::Value::String(text.trim().to_owned())).ok()
    }
}

const REMOTE: &str = "remote";

fn stored(store: &Store) -> Option<Remote> {
    store.setting(REMOTE).and_then(|kept| serde_json::from_str(&kept).ok())
}

pub fn set_remote(store: &Store, level: Remote) {
    store.put_setting(REMOTE, &serde_json::to_string(&level).unwrap_or_default());
}

/// The level as the engine starts: the one kept; else the one it is started with (`MURMELLO_REMOTE`, which the app
/// sets when it puts an engine on another computer itself), kept from now on; else `off`.
pub fn starting_level(store: &Store, given: Option<&str>) -> Remote {
    if let Some(kept) = stored(store) {
        return kept;
    }
    match given.and_then(Remote::parse) {
        Some(level) => {
            set_remote(store, level);
            level
        }
        None => Remote::Off,
    }
}

/// Which of the three callers this is. It is also the name written as who answered an approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Who {
    Owner,
    Driver,
    Remote,
}

/// Who is calling, what it may do as the request is made, and the one agent it is bound to, if any. Another computer's
/// caller follows the level as it changes (`may`, `loses`).
#[derive(Clone, Debug, Serialize)]
pub struct Caller {
    pub name: Who,
    pub scopes: Vec<Scope>,
    pub agent: Option<String>,
    #[serde(skip)]
    level: Option<watch::Receiver<Remote>>,
}

impl Caller {
    pub fn owner() -> Caller {
        Caller { name: Who::Owner, scopes: ALL_SCOPES.to_vec(), agent: None, level: None }
    }

    /// Another computer, held to the level as it is now and as it becomes.
    pub fn remote(level: watch::Receiver<Remote>) -> Caller {
        let scopes = level.borrow().scopes().to_vec();
        Caller { name: Who::Remote, scopes, agent: None, level: Some(level) }
    }

    /// Whether it may do this now: for another computer, by the level at this moment.
    pub fn may(&self, scope: Scope) -> bool {
        match &self.level {
            Some(level) => level.borrow().allows(scope),
            None => self.scopes.contains(&scope),
        }
    }

    /// Whether it may bring up an agent that was never started (open its conversation, send it its first message):
    /// another computer only at `full`.
    pub fn may_bring_up(&self) -> bool {
        self.name != Who::Remote || self.may(Scope::Start)
    }

    /// Done once it may no longer do this: when the level is lowered below it, for another computer; never for the
    /// owner or a driver. A connection held open ends on it.
    pub async fn loses(&self, scope: Scope) {
        match self.level.clone() {
            Some(mut level) => {
                let _ = level.wait_for(|level| !level.allows(scope)).await;
            }
            None => std::future::pending().await,
        }
    }
}

/// A driver's token as it is kept: never its secret.
#[derive(Clone, Debug)]
pub struct Token {
    pub id: String,
    pub name: String,
    pub scopes: Vec<Scope>,
    pub agent: Option<String>,
    pub created_at: String,
}

/// The name a driver's token is kept under.
pub const DRIVER: &str = "driver";

/// A new secret: `mur_` and 32 bytes from the system's random source, as hex.
fn secret() -> String {
    format!("mur_{}", ids::random_hex(32))
}

/// What is kept of a secret: its SHA-256, as hex.
fn hash(secret: &str) -> String {
    Sha256::digest(secret.as_bytes()).iter().fold(String::with_capacity(64), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The driver a secret belongs to; None when no driver has it. Looked up by its hash, so the secret itself is never
/// compared.
pub fn driver(store: &Store, secret: &str) -> Option<Caller> {
    if !secret.starts_with("mur_") {
        return None;
    }
    let token = store.token_by_hash(&hash(secret))?;
    let agent = token.agent.filter(|_| token.name == DRIVER)?;
    Some(Caller { name: Who::Driver, scopes: token.scopes, agent: Some(agent), level: None })
}

/// A new token for an agent's driver, in place of the one its last driver had: bound to the agent, reading it and
/// acting as it (`peer`). None when the agent is gone.
pub fn for_driver(store: &Store, agent: &str) -> Option<String> {
    store.remove_tokens_named(agent, DRIVER);
    let token = Token {
        id: ids::token_id(),
        name: DRIVER.to_owned(),
        scopes: vec![Scope::Read, Scope::Peer],
        agent: Some(agent.to_owned()),
        created_at: crate::now(),
    };
    let secret = secret();
    store.put_token(&token, &hash(&secret)).then_some(secret)
}
