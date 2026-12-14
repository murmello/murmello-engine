use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    #[serde(default)]
    pub directory: Option<String>,
    pub board: Option<String>,
    pub activity: Option<Activity>,
    pub waiting: Option<Waiting>,
    pub waiting_terminals: Vec<WaitingTerminal>,
    pub notices: Vec<Value>,
    #[serde(default)]
    pub sandbox: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub unlanded: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub runtime: RuntimeType,
    pub revision: u64,
    pub created_at: String,
    pub updated_at: String,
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
    pub layout: Value,
    pub layout_version: u32,
    pub edges: Vec<BoardEdge>,
    pub edges_version: u32,
    pub lead: Option<String>,
    pub chat: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Start {
    pub mode: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}
