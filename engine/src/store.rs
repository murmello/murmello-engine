//! What the engine keeps on this computer's disk: `engine.db` in its data folder, SQLite. Each record is kept whole as
//! JSON, beside the columns it is found and ordered by. Every write takes the next revision from one counter, so an app
//! keeps the copy of a record with the greatest one whichever way it came (a list read, an event).

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::model::{AgentRecord, Board, Profile, Start};
use crate::tokens::Token;

pub struct Store {
    connection: Mutex<Connection>,
}

/// The schema, moved forward one step at a time: each entry runs once, in order, as `user_version` says.
const MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE revision (n INTEGER NOT NULL);
    INSERT INTO revision (n) VALUES (0);
    CREATE TABLE agent (id TEXT PRIMARY KEY, created_at TEXT NOT NULL, record TEXT NOT NULL);
    CREATE TABLE board (id TEXT PRIMARY KEY, position INTEGER NOT NULL, record TEXT NOT NULL);
    CREATE TABLE agent_start (id TEXT PRIMARY KEY REFERENCES agent (id) ON DELETE CASCADE, start TEXT NOT NULL);
    CREATE TABLE agent_seen (id TEXT PRIMARY KEY REFERENCES agent (id) ON DELETE CASCADE, n INTEGER NOT NULL);
",
    "
    CREATE TABLE token (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        hash TEXT NOT NULL UNIQUE,
        scopes TEXT NOT NULL,
        agent TEXT REFERENCES agent (id) ON DELETE CASCADE,
        created_at TEXT NOT NULL
    );
    CREATE INDEX token_agent ON token (agent);
",
    "
    CREATE TABLE journal (
        seq INTEGER PRIMARY KEY AUTOINCREMENT,
        at TEXT NOT NULL,
        type TEXT NOT NULL,
        subject TEXT NOT NULL,
        body TEXT NOT NULL
    );
",
    "
    CREATE TABLE setting (key TEXT PRIMARY KEY, value TEXT NOT NULL);
",
    "
    CREATE TABLE profile (id TEXT PRIMARY KEY, created_at TEXT NOT NULL, record TEXT NOT NULL);
",
];

/// How many of the newest events the journal keeps.
const JOURNAL_KEPT: i64 = 10_000;

/// One event as the journal keeps it: a record's event as a marker (its body empty), any other whole.
pub struct Kept {
    pub seq: u64,
    pub at: String,
    pub kind: String,
    pub subject: String,
    pub body: String,
}

impl Store {
    pub fn open(folder: &Path) -> Result<Store, String> {
        std::fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
        let connection = Connection::open(folder.join("engine.db")).map_err(|error| error.to_string())?;
        connection.pragma_update(None, "journal_mode", "wal").map_err(|error| error.to_string())?;
        connection.pragma_update(None, "foreign_keys", true).map_err(|error| error.to_string())?;
        Store::migrated(connection)
    }

    pub fn memory() -> Result<Store, String> {
        Store::migrated(Connection::open_in_memory().map_err(|error| error.to_string())?)
    }

    fn migrated(mut connection: Connection) -> Result<Store, String> {
        let at: i64 =
            connection.pragma_query_value(None, "user_version", |row| row.get(0)).map_err(|error| error.to_string())?;
        for (step, sql) in MIGRATIONS.iter().enumerate().skip(usize::try_from(at).unwrap_or(0)) {
            let transaction = connection.transaction().map_err(|error| error.to_string())?;
            transaction.execute_batch(sql).map_err(|error| format!("migration {}: {error}", step + 1))?;
            transaction
                .pragma_update(None, "user_version", i64::try_from(step + 1).unwrap_or(i64::MAX))
                .map_err(|error| error.to_string())?;
            transaction.commit().map_err(|error| error.to_string())?;
        }
        // A token is kept only for an agent's driver: any other the store holds opens nothing, and is dropped.
        connection
            .execute("DELETE FROM token WHERE name <> ?1 OR agent IS NULL", [crate::tokens::DRIVER])
            .map_err(|error| error.to_string())?;
        Ok(Store { connection: Mutex::new(connection) })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.connection.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The next revision, for a record about to be written.
    pub fn next_revision(&self) -> u64 {
        let n: i64 = self
            .lock()
            .query_row("UPDATE revision SET n = n + 1 RETURNING n", [], |row| row.get(0))
            .expect("the revision counter");
        u64::try_from(n).unwrap_or(0)
    }

    pub fn agents(&self) -> Vec<AgentRecord> {
        self.all("SELECT record FROM agent ORDER BY created_at DESC")
    }

    pub fn agent(&self, id: &str) -> Option<AgentRecord> {
        self.one("SELECT record FROM agent WHERE id = ?1", id)
    }

    pub fn put_agent(&self, agent: &AgentRecord) {
        self.lock()
            .execute(
                "INSERT INTO agent (id, created_at, record) VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO UPDATE SET record = excluded.record",
                params![agent.id, agent.created_at, json(agent)],
            )
            .expect("writing an agent");
    }

    /// What an agent's first start was asked for (its mode and model), kept apart from its record: the record says
    /// what it is, this what its driver is first told.
    pub fn agent_start(&self, id: &str) -> Option<Start> {
        self.one("SELECT start FROM agent_start WHERE id = ?1", id)
    }

    pub fn put_agent_start(&self, id: &str, start: &Start) {
        self.lock()
            .execute(
                "INSERT INTO agent_start (id, start) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET start = excluded.start",
                params![id, json(start)],
            )
            .expect("writing an agent's start");
    }

    /// The last event of an agent's conversation the engine has followed: where it says hello from again.
    pub fn agent_seen(&self, id: &str) -> u64 {
        let n: Option<i64> = self
            .lock()
            .query_row("SELECT n FROM agent_seen WHERE id = ?1", [id], |row| row.get(0))
            .optional()
            .expect("reading the store");
        n.and_then(|n| u64::try_from(n).ok()).unwrap_or(0)
    }

    pub fn put_agent_seen(&self, id: &str, n: u64) {
        self.lock()
            .execute(
                "INSERT INTO agent_seen (id, n) VALUES (?1, ?2) ON CONFLICT (id) DO UPDATE SET n = excluded.n",
                params![id, i64::try_from(n).unwrap_or(i64::MAX)],
            )
            .expect("writing what was seen of a conversation");
    }

    pub fn remove_agent(&self, id: &str) {
        self.lock().execute("DELETE FROM agent WHERE id = ?1", [id]).expect("removing an agent");
    }

    pub fn boards(&self) -> Vec<Board> {
        self.all("SELECT record FROM board ORDER BY position")
    }

    pub fn board(&self, id: &str) -> Option<Board> {
        self.one("SELECT record FROM board WHERE id = ?1", id)
    }

    pub fn put_board(&self, board: &Board) {
        self.lock()
            .execute(
                "INSERT INTO board (id, position, record) VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO UPDATE SET position = excluded.position, record = excluded.record",
                params![board.id, board.position, json(board)],
            )
            .expect("writing a board");
    }

    pub fn remove_board(&self, id: &str) {
        self.lock().execute("DELETE FROM board WHERE id = ?1", [id]).expect("removing a board");
    }

    /// The profiles kept, the oldest first.
    pub fn profiles(&self) -> Vec<Profile> {
        self.all("SELECT record FROM profile ORDER BY created_at")
    }

    pub fn profile(&self, id: &str) -> Option<Profile> {
        self.one("SELECT record FROM profile WHERE id = ?1", id)
    }

    pub fn put_profile(&self, profile: &Profile) {
        self.lock()
            .execute(
                "INSERT INTO profile (id, created_at, record) VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO UPDATE SET record = excluded.record",
                params![profile.id, profile.created_at, json(profile)],
            )
            .expect("writing a profile");
    }

    pub fn remove_profile(&self, id: &str) {
        self.lock().execute("DELETE FROM profile WHERE id = ?1", [id]).expect("removing a profile");
    }

    pub fn token_by_hash(&self, hash: &str) -> Option<Token> {
        self.lock()
            .query_row("SELECT id, name, scopes, agent, created_at FROM token WHERE hash = ?1", [hash], token_of)
            .optional()
            .expect("reading the store")
    }

    /// A driver's token kept by its secret's hash. False when the agent it is bound to is gone.
    pub fn put_token(&self, token: &Token, hash: &str) -> bool {
        let written = self.lock().execute(
            "INSERT INTO token (id, name, hash, scopes, agent, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![token.id, token.name, hash, json(&token.scopes), token.agent, token.created_at],
        );
        match written {
            Ok(_) => true,
            Err(rusqlite::Error::SqliteFailure(error, _))
                if error.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY =>
            {
                false
            }
            Err(error) => panic!("writing a token: {error}"),
        }
    }

    /// One of the engine's own settings, as kept: None until it is first set.
    pub fn setting(&self, key: &str) -> Option<String> {
        self.lock()
            .query_row("SELECT value FROM setting WHERE key = ?1", [key], |row| row.get(0))
            .optional()
            .expect("reading the store")
    }

    pub fn put_setting(&self, key: &str, value: &str) {
        self.lock()
            .execute(
                "INSERT INTO setting (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [key, value],
            )
            .expect("writing a setting");
    }

    /// The tokens of that name bound to an agent: its driver's, made again each time it starts.
    pub fn remove_tokens_named(&self, agent: &str, name: &str) {
        self.lock()
            .execute("DELETE FROM token WHERE agent = ?1 AND name = ?2", [agent, name])
            .expect("removing an agent's tokens");
    }

    /// Keeps an event in the journal and returns its sequence number, one greater than any given before, even one
    /// trimmed since. The oldest beyond the newest 10,000 go as each is kept: one seek on the key, never a count.
    pub fn keep_event(&self, at: &str, kind: &str, subject: &str, body: &str) -> u64 {
        let connection = self.lock();
        let seq: i64 = connection
            .query_row(
                "INSERT INTO journal (at, type, subject, body) VALUES (?1, ?2, ?3, ?4) RETURNING seq",
                params![at, kind, subject, body],
                |row| row.get(0),
            )
            .expect("keeping an event");
        connection.execute("DELETE FROM journal WHERE seq <= ?1", [seq - JOURNAL_KEPT]).expect("trimming the journal");
        u64::try_from(seq).unwrap_or(0)
    }

    /// The oldest sequence number the journal still holds (none when it is empty), and the latest ever given (0 before
    /// the first).
    pub fn journal_bounds(&self) -> (Option<u64>, u64) {
        let connection = self.lock();
        let oldest: Option<i64> =
            connection.query_row("SELECT min(seq) FROM journal", [], |row| row.get(0)).expect("reading the journal");
        let latest: Option<i64> = connection
            .query_row("SELECT seq FROM sqlite_sequence WHERE name = 'journal'", [], |row| row.get(0))
            .optional()
            .expect("reading the journal");
        (oldest.and_then(|n| u64::try_from(n).ok()), latest.and_then(|n| u64::try_from(n).ok()).unwrap_or(0))
    }

    /// The events kept after `since`, up to `until`, in order.
    pub fn events_between(&self, since: u64, until: u64) -> Vec<Kept> {
        let connection = self.lock();
        let mut statement = connection
            .prepare_cached(
                "SELECT seq, at, type, subject, body FROM journal WHERE seq > ?1 AND seq <= ?2 ORDER BY seq",
            )
            .expect("a query of the journal");
        let bound = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        statement
            .query_map([bound(since), bound(until)], |row| {
                Ok(Kept {
                    seq: u64::try_from(row.get::<_, i64>(0)?).unwrap_or(0),
                    at: row.get(1)?,
                    kind: row.get(2)?,
                    subject: row.get(3)?,
                    body: row.get(4)?,
                })
            })
            .expect("reading the journal")
            .filter_map(Result::ok)
            .collect()
    }

    fn all<T: DeserializeOwned>(&self, sql: &str) -> Vec<T> {
        let connection = self.lock();
        let mut statement = connection.prepare_cached(sql).expect("a query of the store's");
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("reading the store")
            .filter_map(|text| serde_json::from_str(&text.ok()?).ok())
            .collect()
    }

    fn one<T: DeserializeOwned>(&self, sql: &str, id: &str) -> Option<T> {
        let text: Option<String> =
            self.lock().query_row(sql, [id], |row| row.get(0)).optional().expect("reading the store");
        serde_json::from_str(&text?).ok()
    }
}

fn token_of(row: &rusqlite::Row<'_>) -> rusqlite::Result<Token> {
    let scopes: String = row.get(2)?;
    Ok(Token {
        id: row.get(0)?,
        name: row.get(1)?,
        scopes: serde_json::from_str(&scopes).unwrap_or_default(),
        agent: row.get(3)?,
        created_at: row.get(4)?,
    })
}

fn json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("a record is JSON")
}
