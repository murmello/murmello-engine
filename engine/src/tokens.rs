use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::ids;
use crate::store::Store;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Read,
    Send,
    Answer,
    Manage,
    Start,
    Terminal,
    Admin,
    Peer,
}

pub const ALL_SCOPES: [Scope; 8] =
    [Scope::Read, Scope::Send, Scope::Answer, Scope::Manage, Scope::Start, Scope::Terminal, Scope::Admin, Scope::Peer];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Remote {
    Off,
    View,
    Control,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Who {
    Owner,
    Driver,
    Remote,
}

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

    pub fn remote(level: watch::Receiver<Remote>) -> Caller {
        let scopes = level.borrow().scopes().to_vec();
        Caller { name: Who::Remote, scopes, agent: None, level: Some(level) }
    }

    pub fn may(&self, scope: Scope) -> bool {
        match &self.level {
            Some(level) => level.borrow().allows(scope),
            None => self.scopes.contains(&scope),
        }
    }

    pub fn may_bring_up(&self) -> bool {
        self.name != Who::Remote || self.may(Scope::Start)
    }

    pub async fn loses(&self, scope: Scope) {
        match self.level.clone() {
            Some(mut level) => {
                let _ = level.wait_for(|level| !level.allows(scope)).await;
            }
            None => std::future::pending().await,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Token {
    pub id: String,
    pub name: String,
    pub scopes: Vec<Scope>,
    pub agent: Option<String>,
    pub created_at: String,
}

pub const DRIVER: &str = "driver";

fn secret() -> String {
    format!("mur_{}", ids::random_hex(32))
}

fn hash(secret: &str) -> String {
    Sha256::digest(secret.as_bytes()).iter().fold(String::with_capacity(64), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

pub fn driver(store: &Store, secret: &str) -> Option<Caller> {
    if !secret.starts_with("mur_") {
        return None;
    }
    let token = store.token_by_hash(&hash(secret))?;
    let agent = token.agent.filter(|_| token.name == DRIVER)?;
    Some(Caller { name: Who::Driver, scopes: token.scopes, agent: Some(agent), level: None })
}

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
