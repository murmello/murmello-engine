//! What a program in a terminal says it is doing: the Program Status Protocol, OSC 7501
//! (<https://www.superlogical.com/rex/docs/build/program-status>). A program writes
//!
//! ```text
//! ESC ] 7501 ; state=working:app=cargo:progress=40 ESC \
//! ```
//!
//! and the terminal keeps the latest report for the program itself and for each `id` it names, so anything in a
//! terminal, another command-line agent included, can say it is idle, working, done, blocked on the person or failed,
//! with no guessing from what is on the screen. A program may first ask whether the terminal listens (`ESC ] 7501 ; ?`),
//! which the holder answers itself: the question is taken out of what clients are shown, so no terminal emulator
//! drawing the output answers it a second time. Reports pass through to clients as they came.
//!
//! The rules are the specification's: a pair that is malformed or has a key this doesn't know is passed over; a report
//! whose state is missing or unknown, or that breaks a size limit anywhere, or names a bad id, or whose `title` or `msg`
//! isn't base64 of plain text, is dropped whole. A report replaces its record completely.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use super::commands::Mark;

/// The longest whole sequence, from `ESC ]` through its end. One longer is no report, and is shown as it came.
const MAX_SEQUENCE: usize = 4096;
/// The longest body, everything after `7501;`.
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
/// The most records one terminal keeps beside the program's own; past it, the first in order goes.
const MAX_RECORDS: usize = 256;
/// What the holder answers a program that asks, after `ESC ] 7501 ;` and before the terminator the program used.
const ANSWER: &[u8] = b"?:states=idle,working,done,blocked,error:kinds=permission,question,auth";
/// The file in a terminal's folder that says its status, for whoever lists terminals.
pub const FILE: &str = "status.json";

/// What a program says it is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// At rest, waiting for the person's next instruction.
    Idle,
    Working,
    /// It finished a piece of work the person hasn't looked at yet.
    Done,
    /// It can't go on until the person does something (`Kind`).
    Blocked,
    /// It failed and stopped.
    Error,
}

/// What a blocked program needs from the person.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Permission,
    Question,
    Auth,
}

/// One record: the program's own, or one it named by an id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub state: State,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    /// How far along, 0 to 100, when the program says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    /// A stable name for the program, for a machine to match on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// A short label, and one line saying what it is doing or waiting for: the program's own words, for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg: Option<String>,
    /// When its state last changed (Unix ms).
    pub since: u64,
}

/// A report as a program sent it, checked: which record it is about (none: the program's own), and what it says. `None`
/// for the state removes the record and every record beneath it (`state=clear`).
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

/// A value's own alphabet: a pair whose value has any other byte is passed over.
fn is_value(text: &[u8]) -> bool {
    text.iter().all(|byte| NAME.contains(byte) || matches!(byte, b',' | b'/' | b'='))
}

/// Names joined by single slashes, within the limits.
fn is_id(id: &[u8]) -> bool {
    let parts: Vec<&[u8]> = id.split(|byte| *byte == b'/').collect();
    id.len() <= MAX_ID
        && parts.len() <= MAX_ID_DEPTH
        && parts.iter().all(|part| part.len() <= MAX_ID_SEGMENT && is_name(part))
}

/// A `title` or `msg` decoded: base64 (its padding optional) of UTF-8 with no control character, at most `most` bytes.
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

/// The report in `body` (what follows `7501;`), or none when the specification says to drop it whole.
pub fn parse(body: &[u8]) -> Option<Report> {
    if body.len() > MAX_BODY {
        return None;
    }
    // Each pair, in order: the last of a key is the one read, but every one of them is held to its limit.
    let mut last: BTreeMap<&[u8], &[u8]> = BTreeMap::new();
    for pair in body.split(|byte| *byte == b':') {
        let Some(at) = pair.iter().position(|byte| *byte == b'=') else { continue };
        let (key, value) = (pair[..at].trim_ascii(), &pair[at + 1..]);
        if key.len() > MAX_KEY {
            return None;
        }
        if !is_value(value) {
            // A pair with a byte no value has is passed over, but never an id: the report would then be about the
            // program's own record, and a `clear` meant for one record would take them all.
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
    // Text that doesn't decode drops the report; none sent, or sent empty, is none.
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

/// What a terminal's program has said: its own record, and each one it named.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Statuses {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<String, Status>,
}

impl Statuses {
    /// `report` taken at `now`: its record replaced whole, or cleared with everything beneath it. Whether anything changed.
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
        // When its state word last changed: kept while the program only says more of the same.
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

    /// Written beside the terminal's other files, whole (a reader never sees half of it); nothing kept once nothing is said.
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

    /// What the terminal in `dir` last said, if anything.
    pub fn read(dir: &Path) -> Statuses {
        std::fs::read(dir.join(FILE)).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
    }
}

/// How a sequence ended: the program is answered with the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminator {
    Bel,
    St,
}

/// What the scanner found in a program's output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// The program asked whether the terminal listens.
    Query(Terminator),
    Report(Report),
    /// A shell said where its prompt begins, or where a command starts or ends (`commands`).
    Mark(Mark),
}

/// The answer to a program's question, as bytes for its input.
pub fn answer(asked: Terminator) -> Vec<u8> {
    let mut answer = b"\x1b]7501;".to_vec();
    answer.extend_from_slice(ANSWER);
    answer.extend_from_slice(match asked {
        Terminator::Bel => b"\x07",
        Terminator::St => b"\x1b\\",
    });
    answer
}

/// Reads a program's output as it comes, in whatever pieces, for OSC 7501 and for the marks a shell puts around its
/// commands (OSC 133, `commands`): what clients are shown (everything but the program's question to the terminal), and
/// what was found. Bytes are held back only inside an escape sequence that may turn out to be one of these, at most
/// `MAX_SEQUENCE` of them.
#[derive(Default)]
pub struct Scanner {
    /// The sequence being read, from its `ESC`: empty outside one.
    held: Vec<u8>,
}

impl Scanner {
    /// `output` read: what to show of it and of what was held, and what it said, each with where its sequence lies in
    /// what is shown (nowhere, for the question).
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
            // After a lone ESC: an OSC begins with `]`; anything else is another sequence, shown as it came.
            1 if byte == b']' => self.held.push(byte),
            1 => {
                shown.push(0x1b);
                self.held.clear();
                self.read(byte, shown, found);
            }
            _ => {
                let escaped = self.held.last() == Some(&0x1b);
                if escaped && byte != b'\\' {
                    // That ESC began another sequence and cut this one short: it is shown as it came, and the ESC is
                    // read as the next one's.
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
                        // The question is the holder's to answer: no client is shown it.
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
                    // Cancelled, or too long to be one of these: shown as it came. An ESC it ends on may begin the next
                    // sequence, and stays to be read as that.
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

    /// What was held of a sequence that never ended, when its program has: shown as it came.
    pub fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }
}
