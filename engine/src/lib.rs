//! The Murmello engine: one per computer. It keeps the person's agents and boards, runs each agent's coding agent
//! through its driver, and serves all of it to the apps on this computer through the API the contract declares
//! (`contract/openapi.json`). It listens on loopback alone, and answers only a caller that presents its token.

pub mod api;
pub mod drivers;
pub mod ended;
pub mod events;
pub mod files;
pub mod folders;
pub mod git;
pub mod hooks;
pub mod ids;
pub mod inbox;
pub mod model;
pub mod ports;
pub mod profiles;
pub mod runtimes;
pub mod store;
pub mod terminal_agents;
pub mod terminals;
pub mod tokens;
pub mod tool_servers;
pub mod updates;
pub mod worktree;

/// The engine's version, as `GET /v1/engine` says it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Now, as the API writes a time: ISO 8601 in UTC, to the millisecond.
pub fn now() -> String {
    jiff::Timestamp::now().round(jiff::Unit::Millisecond).unwrap_or_else(|_| jiff::Timestamp::now()).to_string()
}
