use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use super::commands::Mark;

const MAX_SEQUENCE: usize = 4096;
const MAX_BODY: usize = MAX_SEQUENCE - 7 - 2;
const MAX_KEY: usize = 16;
const MAX_MSG_ENCODED: usize = 2732;
const MAX_MSG: usize = 2048;
const MAX_TITLE_ENCODED: usize = 256;
const MAX_TITLE: usize = 192;
const MAX_APP: usize = 32;
const MAX_ID: usize = 128;
const MAX_ID_SEGMENT: usize = 32;
const MAX_ID_DEPTH: usize = 8;
const MAX_RECORDS: usize = 256;
const ANSWER: &[u8] = b"?:states=idle,working,done,blocked,error:kinds=permission,question,auth";
pub const FILE: &str = "status.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Permission,
    Question,
    Auth,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    pub since: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub id: Option<String>,
    pub state: Option<State>,
    pub kind: Option<Kind>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

const NAME: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_.+-";

fn is_name(text: &[u8]) -> bool {
    !text.is_empty() && text.iter().all(|byte| NAME.contains(byte))
}

fn is_value(text: &[u8]) -> bool {
    text.iter().all(|byte| NAME.contains(byte) || matches!(byte, b',' | b'/' | b'='))
}

fn is_id(id: &[u8]) -> bool {
    let parts: Vec<&[u8]> = id.split(|byte| *byte == b'/').collect();
    id.len() <= MAX_ID
        && parts.len() <= MAX_ID_DEPTH
        && parts.iter().all(|part| part.len() <= MAX_ID_SEGMENT && is_name(part))
}

fn text_of(encoded: &[u8], most: usize) -> Option<String> {
    let decoded = if encoded.ends_with(b"=") {
        base64::engine::general_purpose::STANDARD.decode(encoded)
    } else {
        base64::engine::general_purpose::STANDARD_NO_PAD.decode(encoded)
    }
    .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    (text.len() <= most && !text.chars().any(char::is_control)).then_some(text)
}

pub fn parse(body: &[u8]) -> Option<Report> {
    if body.len() > MAX_BODY {
        return None;
    }
    let mut last: BTreeMap<&[u8], &[u8]> = BTreeMap::new();
    for pair in body.split(|byte| *byte == b':') {
        let Some(at) = pair.iter().position(|byte| *byte == b'=') else { continue };
        let (key, value) = (pair[..at].trim_ascii(), &pair[at + 1..]);
        if key.len() > MAX_KEY {
            return None;
        }
        if !is_value(value) {
            if key == b"id" {
                return None;
            }
            continue;
        }
        let within = match key {
            b"id" => is_id(value),
            b"app" => value.len() <= MAX_APP,
            b"title" => value.len() <= MAX_TITLE_ENCODED,
            b"msg" => value.len() <= MAX_MSG_ENCODED,
            _ => true,
        };
        if !within {
            return None;
        }
        last.insert(key, value);
    }
    let state = match *last.get(b"state".as_slice())? {
        b"idle" => Some(State::Idle),
        b"working" => Some(State::Working),
        b"done" => Some(State::Done),
        b"blocked" => Some(State::Blocked),
        b"error" => Some(State::Error),
        b"clear" => None,
        _ => return None,
    };
    let text = |key: &[u8], most: usize| match last.get(key).filter(|value| !value.is_empty()) {
        Some(encoded) => text_of(encoded, most).map(Some),
        None => Some(None),
    };
    let (title, msg) = (text(b"title", MAX_TITLE)?, text(b"msg", MAX_MSG)?);
    let kind = last.get(b"kind".as_slice()).filter(|_| state == Some(State::Blocked)).and_then(|kind| match *kind {
        b"permission" => Some(Kind::Permission),
        b"question" => Some(Kind::Question),
        b"auth" => Some(Kind::Auth),
        _ => None,
    });
    let progress = last
        .get(b"progress".as_slice())
        .filter(|digits| {
            matches!(state, Some(State::Working | State::Blocked))
                && !digits.is_empty()
                && digits.len() <= 3
                && digits.iter().all(u8::is_ascii_digit)
        })
        .and_then(|digits| std::str::from_utf8(digits).ok()?.parse::<u8>().ok())
        .filter(|percent| *percent <= 100);
    let named = |key: &[u8]| last.get(key).map(|value| String::from_utf8_lossy(value).into_owned());
    Some(Report {
        id: named(b"id"),
        state,
        kind,
        progress,
        app: named(b"app").filter(|app| is_name(app.as_bytes())),
        title,
        msg,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Statuses {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<String, Status>,
}

impl Statuses {
    pub fn take(&mut self, report: Report, now: u64) -> bool {
        let before = self.clone();
        let Some(state) = report.state else {
            match &report.id {
                None => *self = Statuses::default(),
                Some(id) => {
                    let beneath = format!("{id}/");
                    self.records.retain(|known, _| known != id && !known.starts_with(&beneath));
                }
            }
            return *self != before;
        };
        let was = match &report.id {
            None => self.status.as_ref(),
            Some(id) => self.records.get(id),
        };
        let since = was.filter(|was| was.state == state).map_or(now, |was| was.since);
        let status = Status {
            state,
            kind: report.kind,
            progress: report.progress,
            app: report.app,
            title: report.title,
            msg: report.msg,
            since,
        };
        match report.id {
            None => self.status = Some(status),
            Some(id) => {
                self.records.insert(id, status);
                while self.records.len() > MAX_RECORDS {
                    self.records.pop_first();
                }
            }
        }
        *self != before
    }

    pub fn is_empty(&self) -> bool {
        self.status.is_none() && self.records.is_empty()
    }

    pub fn write(&self, dir: &Path) {
        let file = dir.join(FILE);
        if self.is_empty() {
            let _ = std::fs::remove_file(file);
            return;
        }
        let Ok(text) = serde_json::to_vec(self) else { return };
        let partial = dir.join(format!("{FILE}.part"));
        if std::fs::write(&partial, text).is_ok() {
            let _ = std::fs::rename(partial, file);
        }
    }

    pub fn read(dir: &Path) -> Statuses {
        std::fs::read(dir.join(FILE)).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminator {
    Bel,
    St,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Query(Terminator),
    Report(Report),
    Mark(Mark),
}

pub fn answer(asked: Terminator) -> Vec<u8> {
    let mut answer = b"\x1b]7501;".to_vec();
    answer.extend_from_slice(ANSWER);
    answer.extend_from_slice(match asked {
        Terminator::Bel => b"\x07",
        Terminator::St => b"\x1b\\",
    });
    answer
}

#[derive(Default)]
pub struct Scanner {
    held: Vec<u8>,
}

impl Scanner {
    pub fn feed(&mut self, output: &[u8]) -> (Vec<u8>, Vec<(Range<usize>, Found)>) {
        let (mut shown, mut found) = (Vec::with_capacity(output.len()), vec![]);
        for &byte in output {
            self.read(byte, &mut shown, &mut found);
        }
        (shown, found)
    }

    fn read(&mut self, byte: u8, shown: &mut Vec<u8>, found: &mut Vec<(Range<usize>, Found)>) {
        match self.held.len() {
            0 if byte == 0x1b => self.held.push(byte),
            0 => shown.push(byte),
            1 if byte == b']' => self.held.push(byte),
            1 => {
                shown.push(0x1b);
                self.held.clear();
                self.read(byte, shown, found);
            }
            _ => {
                let escaped = self.held.last() == Some(&0x1b);
                if escaped && byte != b'\\' {
                    shown.extend_from_slice(&self.held[..self.held.len() - 1]);
                    self.held.clear();
                    self.held.push(0x1b);
                    return self.read(byte, shown, found);
                }
                self.held.push(byte);
                let ended = match byte {
                    0x07 => Some(Terminator::Bel),
                    b'\\' if escaped => Some(Terminator::St),
                    _ => None,
                };
                if let Some(terminator) = ended {
                    let body = &self.held[2..self.held.len() - if terminator == Terminator::Bel { 1 } else { 2 }];
                    let at = shown.len();
                    if body == b"7501;?" {
                        found.push((at..at, Found::Query(terminator)));
                    } else {
                        let said = match (body.strip_prefix(b"7501;"), body.strip_prefix(b"133;")) {
                            (Some(report), _) => parse(report).map(Found::Report),
                            (_, Some(mark)) => super::commands::parse(mark).map(Found::Mark),
                            _ => None,
                        };
                        shown.extend_from_slice(&self.held);
                        found.extend(said.map(|said| (at..shown.len(), said)));
                    }
                    self.held.clear();
                } else if matches!(byte, 0x18 | 0x1a) || self.held.len() > MAX_SEQUENCE {
                    let next = usize::from(byte == 0x1b);
                    shown.extend_from_slice(&self.held[..self.held.len() - next]);
                    self.held.clear();
                    if next == 1 {
                        self.held.push(0x1b);
                    }
                }
            }
        }
    }

    pub fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }
}
