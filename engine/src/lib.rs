//! The Murmello engine: one per computer. It keeps the person's agents and boards, runs each agent's coding agent
//! through its driver, and serves all of it to the apps on this computer through the API the contract declares
//! (`contract/openapi.json`). It listens on loopback alone, and answers only a caller that presents its token.

pub mod api;
pub mod autostart;
pub mod command;
pub mod drivers;
pub mod ended;
pub mod events;
pub mod files;
pub mod folders;
pub mod git;
pub mod hooks;
pub mod ids;
pub mod inbox;
pub mod lifecycle;
pub mod model;
pub mod places;
pub mod ports;
pub mod profiles;
pub mod runtimes;
pub mod serve;
pub mod store;
pub mod terminal_agents;
pub mod terminals;
pub mod tokens;
pub mod tool_servers;
pub mod updates;
pub mod worktree;

pub use serve::serve;

/// The engine's version, as `GET /v1/engine` says it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The contract this engine speaks: the API document it was built with (`contract/openapi.json`), and what a
/// conversation's connection carries (`contract/conversation.schema.json`). `murmello engine contract` prints them.
pub const CONTRACT: &str = include_str!("../../contract/openapi.json");
pub const CONVERSATION_CONTRACT: &str = include_str!("../../contract/conversation.schema.json");

/// The contract's generation and revision, as the document's own version says them (`<generation>.<revision>`): what the engine states
/// for an app to check before it uses it (`contract/src/version.ts`).
pub fn contract_version() -> (u32, u32) {
    #[derive(serde::Deserialize)]
    struct Document {
        info: Info,
    }
    #[derive(serde::Deserialize)]
    struct Info {
        version: String,
    }
    static VERSION: std::sync::LazyLock<(u32, u32)> = std::sync::LazyLock::new(|| {
        let document: Document = serde_json::from_str(CONTRACT).expect("the contract's document");
        let (generation, revision) = document.info.version.split_once('.').expect("a generation and a revision");
        (generation.parse().expect("a generation"), revision.parse().expect("a revision"))
    });
    *VERSION
}

/// Now, as the API writes a time: ISO 8601 in UTC, to the millisecond.
pub fn now() -> String {
    jiff::Timestamp::now().round(jiff::Unit::Millisecond).unwrap_or_else(|_| jiff::Timestamp::now()).to_string()
}
