//! The tool servers the engine gives every agent it runs, beside the coding agent's own: the MCP servers of the issue
//! trackers the person connected in the app (Linear's, Atlassian's), each with the headers that carry the person's key.
//!
//! The app on this computer hands them over each time it finds the engine and each time they change; an agent's driver
//! takes them as its session opens and before each turn. They are held in memory alone: never in the store, never in
//! the log. An engine started again has none until an app hands them again, and until then says so (`None`), so a
//! session keeps the ones it was opened with rather than lose them.

use std::collections::{BTreeMap, HashSet};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

/// The most the engine holds, and the longest a header or an address may be.
const MOST: usize = 8;
const LONGEST: usize = 2048;
/// The engine's own server in every session: no other is given under its name.
const OWN: &str = "murmello";

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolServer {
    pub name: String,
    pub url: String,
    pub headers: BTreeMap<String, String>,
}

impl ToolServer {
    fn valid(&self) -> bool {
        let mut letters = self.name.bytes();
        let named = letters.next().is_some_and(|first| first.is_ascii_lowercase())
            && letters
                .all(|letter| letter.is_ascii_lowercase() || letter.is_ascii_digit() || matches!(letter, b'_' | b'-'))
            && self.name.len() <= 32
            && self.name != OWN;
        let reached = self.url.starts_with("https://")
            && self.url.len() > "https://".len()
            && self.url.len() <= LONGEST
            && !self.url.chars().any(char::is_whitespace);
        // A header is one line: a break in one would start another.
        let carried = self.headers.len() <= MOST
            && self.headers.iter().all(|(name, value)| {
                !name.is_empty()
                    && name.bytes().all(|letter| letter.is_ascii_alphanumeric() || letter == b'-')
                    && value.len() <= LONGEST
                    && !value.chars().any(char::is_control)
            });
        named && reached && carried
    }
}

#[derive(Default)]
pub struct ToolServers(RwLock<Option<Vec<ToolServer>>>);

impl ToolServers {
    /// The servers handed over; `None` until an app has handed any since the engine started.
    pub fn given(&self) -> Option<Vec<ToolServer>> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    /// Takes the whole list in place of the one held. False, and nothing changed, when one of them isn't a server the
    /// engine gives: a name that isn't one or is given twice, an address that isn't HTTPS, a header that isn't a line.
    pub fn replace(&self, servers: Vec<ToolServer>) -> bool {
        let mut names = HashSet::new();
        if servers.len() > MOST || !servers.iter().all(|server| server.valid() && names.insert(server.name.as_str())) {
            return false;
        }
        *self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(servers);
        true
    }
}
