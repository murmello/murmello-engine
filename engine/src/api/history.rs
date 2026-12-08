//! An agent's conversation read a page at a time (`GET /v1/agents/{id}/conversation/events`), without the WebSocket:
//! straight from the log its conversation host keeps, `<agent folder>/conversation/events.jsonl`, one numbered event a
//! line. Reading never starts or wakes the agent, and an ended agent's log is read the same way.
//!
//! The log is read as its host reads it again on starting: a line that isn't an event (no whole JSON object with an
//! integer `n`) is skipped, as is one whose number isn't above the event before it, and a last line without its newline
//! is the host writing it right now, so it isn't read yet. Bytes that aren't UTF-8 are read as U+FFFD, as the host
//! reads them, so the answer stays JSON. Each line is only checked for its number, never built into a value, and the
//! chosen lines are passed through as they are.
//!
//! The cost: every read goes through the whole file once, from the start, whichever page it asks for (the answer's
//! `last` is the log's last event, and the host's own index of where each event starts lives only in its memory). So
//! a page of a very long log takes time in proportion to the log's size, each line checked as JSON once; what is held
//! meanwhile is the page, at most `limit` lines, never the log.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind};
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as Param, State};
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::get;
use serde::Deserialize;

use super::{Answer, Engine, INVALID_REQUEST, Params, Refusal, Shared, agent_of};
use crate::drivers;

/// How many events a page holds when the query doesn't say.
const PAGE: usize = 200;
/// The most a page holds.
const MOST: usize = 1000;
/// How much of the log is read at once.
const CHUNK: usize = 1 << 16;

const INTERNAL_ERROR: Refusal = Refusal(StatusCode::INTERNAL_SERVER_ERROR, "internal_error");

pub fn routes() -> Router<Arc<Engine>> {
    Router::new().route("/v1/agents/{id}/conversation/events", get(read))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PageQuery {
    since: Option<u64>,
    before: Option<u64>,
    limit: Option<usize>,
}

/// Which events a page holds.
#[derive(Clone, Copy)]
enum Range {
    /// The first ones numbered after this one.
    Since(u64),
    /// The last ones numbered before this one; the latest of all with `u64::MAX`.
    Before(u64),
}

/// Only an event's number: the rest of its line is checked to be JSON, and skipped.
#[derive(Deserialize)]
struct Numbered {
    n: u64,
}

async fn read(State(engine): Shared, Param(id): Param<String>, Params(query): Params<PageQuery>) -> Answer {
    let range = match (query.since, query.before) {
        (Some(_), Some(_)) | (None, Some(0)) => return Err(INVALID_REQUEST),
        (Some(since), None) => Range::Since(since),
        (None, Some(before)) => Range::Before(before),
        (None, None) => Range::Before(u64::MAX),
    };
    let limit = query.limit.unwrap_or(PAGE);
    if !(1..=MOST).contains(&limit) {
        return Err(INVALID_REQUEST);
    }
    agent_of(&engine, &id)?;
    let log = drivers::folder(&engine, &id).join("conversation").join("events.jsonl");
    let page = tokio::task::spawn_blocking(move || page(&log, range, limit)).await.map_err(|_| INTERNAL_ERROR)?;
    let page = page.map_err(|_| INTERNAL_ERROR)?;
    Ok(([(header::CONTENT_TYPE, "application/json")], page).into_response())
}

/// The page's answer, written as its bytes: `{"events":[…],"last":…,"more":…}`, each event its line as logged.
fn page(log: &Path, range: Range, limit: usize) -> std::io::Result<Vec<u8>> {
    let file = match File::open(log) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(answer(&VecDeque::new(), 0, false)),
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::with_capacity(CHUNK, file);
    let mut kept: VecDeque<Vec<u8>> = VecDeque::new();
    let mut more = false;
    let mut last = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        // Being written by the host right now: read once it is whole.
        let Some(whole) = line.strip_suffix(b"\n") else { break };
        // As text first: what serde skips (the fields other than `n`) it doesn't check to be UTF-8.
        let text = String::from_utf8_lossy(whole);
        let Ok(Numbered { n }) = serde_json::from_str::<Numbered>(&text) else { continue };
        if n <= last {
            continue;
        }
        last = n;
        match range {
            Range::Since(since) if n > since => {
                if kept.len() < limit {
                    kept.push_back(text.as_bytes().to_vec());
                } else {
                    more = true;
                }
            }
            Range::Before(before) if n < before => {
                // The oldest kept gives way, its buffer reused for this one.
                let mut event = if kept.len() == limit {
                    more = true;
                    kept.pop_front().unwrap_or_default()
                } else {
                    Vec::new()
                };
                event.clear();
                event.extend_from_slice(text.as_bytes());
                kept.push_back(event);
            }
            _ => {}
        }
    }
    Ok(answer(&kept, last, more))
}

fn answer(events: &VecDeque<Vec<u8>>, last: u64, more: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(events.iter().map(|event| event.len() + 1).sum::<usize>() + 64);
    out.extend_from_slice(b"{\"events\":[");
    for (index, event) in events.iter().enumerate() {
        if index > 0 {
            out.push(b',');
        }
        out.extend_from_slice(event);
    }
    out.extend_from_slice(format!("],\"last\":{last},\"more\":{more}}}").as_bytes());
    out
}
