use std::collections::{BTreeMap, HashSet};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

const MOST: usize = 8;
const LONGEST: usize = 2048;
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
    pub fn given(&self) -> Option<Vec<ToolServer>> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn replace(&self, servers: Vec<ToolServer>) -> bool {
        let mut names = HashSet::new();
        if servers.len() > MOST || !servers.iter().all(|server| server.valid() && names.insert(server.name.as_str())) {
            return false;
        }
        *self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(servers);
        true
    }
}
