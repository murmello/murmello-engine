//! Ids the engine makes: a prefix for the kind and twelve hex digits from the system's random source, so an id never
//! says when or where it was made.

use std::fmt::Write as _;

/// `bytes` random bytes from the system's random source, as hex: a name of its own for a file the engine makes.
pub fn random_hex(bytes: usize) -> String {
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).expect("the system's random source");
    raw.iter().fold(String::with_capacity(bytes * 2), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

pub fn agent() -> String {
    format!("agt-{}", random_hex(6))
}

pub fn board() -> String {
    format!("brd-{}", random_hex(6))
}

/// A driver's token's id, never its secret (`tokens`).
pub fn token_id() -> String {
    format!("tok-{}", random_hex(6))
}

/// A secret an app presents to the engine: 32 random bytes as hex.
pub fn token() -> String {
    random_hex(32)
}

fn is_id(text: &str, prefix: &str) -> bool {
    text.strip_prefix(prefix)
        .is_some_and(|hex| hex.len() == 12 && hex.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
}

pub fn is_agent(text: &str) -> bool {
    is_id(text, "agt-")
}

pub fn is_board(text: &str) -> bool {
    is_id(text, "brd-")
}

pub fn profile() -> String {
    format!("prf-{}", random_hex(6))
}

pub fn is_profile(text: &str) -> bool {
    is_id(text, "prf-")
}

pub fn hook() -> String {
    format!("hk-{}", random_hex(6))
}

pub fn is_hook(text: &str) -> bool {
    is_id(text, "hk-")
}
