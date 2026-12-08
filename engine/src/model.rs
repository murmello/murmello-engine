//! The records the engine keeps and answers, as the contract declares them (`contract/src/agents.ts`,
//! `board-routes.ts`): written to the store as JSON, and sent as they are.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A coding agent's id, as its driver names it (`claude-code`): a lowercase letter, then up to 31 lowercase letters,
/// digits and `-`. The engine learns which ids there are from the drivers (`runtimes.rs`); one it doesn't know may still
/// be held by an agent made while its driver was there.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RuntimeType(String);

impl RuntimeType {
    pub fn new(id: &str) -> Option<Self> {
        let mut chars = id.chars();
        let first = chars.next().is_some_and(|c| c.is_ascii_lowercase());
        let rest = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        (first && rest && id.len() <= 32).then(|| Self(id.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The engine's own runtime: a program in a terminal the engine holds, not one a driver drives.
    pub fn is_terminal(&self) -> bool {
        self.0 == crate::runtimes::TERMINAL
    }
}

impl TryFrom<String> for RuntimeType {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        Self::new(&id).ok_or("a runtime's id is a lowercase letter, then up to 31 lowercase letters, digits and -")
    }
}

impl From<RuntimeType> for String {
    fn from(id: RuntimeType) -> Self {
        id.0
    }
}

impl std::fmt::Display for RuntimeType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentState {
    Created,
    Starting,
    Running,
    WaitingUser,
    Idle,
    Failed,
    Ended,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentRuntime {
    #[serde(rename = "type")]
    pub kind: RuntimeType,
    pub version: String,
}

/// Where a worktree starts: the folder's current branch, its default branch, or a branch named.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WorktreeBase {
    Named(BaseWord),
    Branch { branch: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BaseWord {
    Current,
    Default,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentWorktree {
    pub path: String,
    pub base: WorktreeBase,
    pub branch: String,
    /// Its coding agent made or entered it itself, mid-conversation (Claude Code's own worktree tools), and the engine
    /// took it up: it is where the agent works now, and is let go again when its session leaves it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub adopted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Waiting {
    pub approval_id: String,
    pub what: String,
    pub since: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WaitingTerminal {
    pub session: String,
    pub since: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Activity {
    pub step: String,
    pub since: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRecord {
    pub id: String,
    pub name: String,
    /// The person named it: its session's title, as its driver says it, no longer does.
    #[serde(default)]
    pub named: bool,
    pub runtime: AgentRuntime,
    pub state: AgentState,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    pub reason: Option<String>,
    pub folder: String,
    pub worktree: Option<AgentWorktree>,
    /// Where its coding agent's session is now, a full path, as its driver last said, when that is somewhere other
    /// than where it works by this record (its worktree, else its folder); none while it is there.
    #[serde(default)]
    pub directory: Option<String>,
    pub board: Option<String>,
    pub activity: Option<Activity>,
    pub waiting: Option<Waiting>,
    pub waiting_terminals: Vec<WaitingTerminal>,
    pub notices: Vec<Value>,
    /// Made sandboxed: its driver confines its shell commands and keeps the engine's own files out of its reach.
    #[serde(default)]
    pub sandbox: bool,
    /// The program and its arguments a terminal agent runs (its runtime is `terminal`); none for any other agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// The profile it was made on (`profiles`): its coding agent reads its settings, and keeps its conversations and
    /// its sign-in, in that profile's folder. None on the person's own.
    #[serde(default)]
    pub profile: Option<String>,
    /// When it ended; none while it hasn't, and again once it is started.
    #[serde(default)]
    pub ended_at: Option<String>,
    /// What its worktree holds while it is ended (`ended::held`): `changes` or `commits`. One that holds either is
    /// not removed.
    #[serde(default)]
    pub unlanded: Option<String>,
}

/// A profile: a settings folder of a coding agent's own that the engine keeps, for agents to be made on.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    pub name: String,
    /// The coding agent whose settings folder it is.
    pub runtime: RuntimeType,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
    /// Its settings folder, a full path on this machine.
    pub directory: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinePermission {
    DelegateTask,
    SendMessage,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardEdge {
    pub from: String,
    pub to: String,
    pub may: Vec<LinePermission>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Board {
    pub id: String,
    pub name: String,
    pub position: u32,
    pub revision: u64,
    /// The canvas as the app saved it: its cards and colours, and any field an app keeps there.
    pub layout: Value,
    pub layout_version: u32,
    pub edges: Vec<BoardEdge>,
    pub edges_version: u32,
    pub lead: Option<String>,
    pub chat: Option<String>,
}

/// What an agent's first start is asked for: its conversation's mode, and its model and effort.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Start {
    pub mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}
