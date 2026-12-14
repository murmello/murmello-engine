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

const PAGE: usize = 200;
const MOST: usize = 1000;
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

#[derive(Clone, Copy)]
enum Range {
    Since(u64),
    Before(u64),
}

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
        let Some(whole) = line.strip_suffix(b"\n") else { break };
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
