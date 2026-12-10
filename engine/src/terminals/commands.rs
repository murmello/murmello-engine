//! The commands a terminal's shell ran, as the shell itself marks them. A shell that knows how writes an operating
//! system command numbered 133 around its work:
//!
//! ```text
//! ESC ] 133 ; A BEL                              a prompt begins
//! ESC ] 133 ; C ; cmdline_url=npm%20test BEL     a command starts to run: its line, percent-encoded
//! ESC ] 133 ; D ; 1 BEL                          it ended, with its exit code
//! ```
//!
//! The holder teaches the shells it starts to write them (`integration`), and takes them from any program that does:
//! what was written between a command's start and its end is that command's output. The last of them are kept, so
//! "the error I just got" is one command's own line, output and exit code, with no prompt or other command around it.
//! The marks pass through to clients as they came.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// The commands a terminal keeps: past it, the oldest goes.
pub const KEPT: u16 = 50;
/// The bytes of output kept of one command, its end: where a command says what went wrong.
const OUTPUT: usize = 128 << 10;

/// What a shell said about its work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A prompt begins: nothing runs.
    Prompt,
    /// A command starts to run; its line, when the shell said it.
    Started(Option<String>),
    /// The command ended; its exit code, when the shell said it.
    Ended(Option<i32>),
}

/// The mark in `body` (what follows `133;`), or none for one this keeps nothing of (where a prompt ends, say).
pub fn parse(body: &[u8]) -> Option<Mark> {
    let mut fields = body.split(|byte| *byte == b';');
    match fields.next()? {
        b"A" => Some(Mark::Prompt),
        b"C" => Some(Mark::Started(fields.find_map(|field| field.strip_prefix(b"cmdline_url=")).and_then(line_of))),
        b"D" => Some(Mark::Ended(fields.next().and_then(|code| std::str::from_utf8(code).ok()?.trim().parse().ok()))),
        _ => None,
    }
}

/// A command's line from its percent-encoded form: each `%XX` the byte it names, and no control character but a line
/// break or a tab. None when nothing is left.
fn line_of(encoded: &[u8]) -> Option<String> {
    let hex = |byte: u8| char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok());
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut at = 0;
    while at < encoded.len() {
        let named = (encoded[at] == b'%')
            .then(|| Some((hex(*encoded.get(at + 1)?)? << 4) | hex(*encoded.get(at + 2)?)?))
            .flatten();
        if let Some(byte) = named {
            bytes.push(byte);
            at += 3;
        } else {
            bytes.push(encoded[at]);
            at += 1;
        }
    }
    let line: String =
        String::from_utf8_lossy(&bytes).chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')).collect();
    (!line.trim().is_empty()).then_some(line)
}

/// One command as the holder keeps it: its output as the bytes the terminal was sent.
struct Run {
    line: Option<String>,
    output: Vec<u8>,
    /// The start of its output was let go.
    cut: bool,
    /// The terminal's width as it started, which its output was written for.
    cols: u16,
    /// How wide a sign of zsh's that the output ended is, when one is the last thing in it (`line_end_sign`).
    sign: usize,
    started_at: String,
    ended_at: Option<String>,
    exit: Option<i32>,
}

impl Run {
    fn end(&mut self, exit: Option<i32>, now: &str, cols: u16) {
        self.exit = exit;
        self.ended_at = Some(now.to_owned());
        if let Some((blanks, wide)) = line_end_sign(&self.output, cols) {
            self.output.truncate(blanks);
            self.sign = wide;
        }
        self.keep(OUTPUT);
        self.output.shrink_to_fit();
    }

    /// The last `most` bytes of its output, the rest let go.
    fn keep(&mut self, most: usize) {
        let over = self.output.len().saturating_sub(most);
        if over > 0 {
            self.output.drain(..over);
            self.cut = true;
        }
    }
}

/// zsh's sign that an output ended, written after every command and before the mark of its end: the sign itself (`%`,
/// unless the person chose another), blanks for the rest of a line's width, a return, blanks over the sign, and a
/// return. After an output that ended with a line break all of that is blank again; after any other, the sign is left
/// at the output's end, which is no part of what the command printed. Where the blanks begin and how wide the sign is,
/// when `output` ends with one written for a terminal `cols` wide.
fn line_end_sign(output: &[u8], cols: u16) -> Option<(usize, usize)> {
    let blanks = |bytes: &[u8]| bytes.iter().rev().take_while(|byte| **byte == b' ').count();
    let rest = output.strip_suffix(b"\r")?;
    let wide = blanks(rest);
    let rest = rest[..rest.len() - wide].strip_suffix(b"\r")?;
    let to_end = blanks(rest);
    // A whole line's width, or one short of it for a terminal that moves on as its last column is written.
    let fills = (usize::from(cols).saturating_sub(1)..=usize::from(cols)).contains(&(to_end + wide));
    (wide > 0 && fills).then_some((rest.len() - to_end, wide))
}

/// One command as it is read: its output as plain text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    /// The line as it was typed; none when its shell didn't say.
    pub line: Option<String>,
    /// What it printed, colours and cursor moves taken out: its last lines.
    pub output: String,
    /// Earlier lines of its output were left out.
    pub truncated: bool,
    /// Its exit code; none while it runs, or when its shell didn't say.
    pub exit: Option<i32>,
    pub started_at: String,
    /// None while it runs.
    pub ended_at: Option<String>,
}

/// The commands of one terminal: the last that ended, and the one that runs.
#[derive(Default)]
pub struct Commands {
    /// Its shell marks its commands: one mark at least was read.
    marked: bool,
    past: VecDeque<Run>,
    running: Option<Run>,
}

impl Commands {
    /// Whether the terminal's shell marks its commands at all. One that doesn't has none to read, whatever it ran.
    pub fn marked(&self) -> bool {
        self.marked
    }

    /// A mark read at `now`, in a terminal `cols` wide.
    pub fn mark(&mut self, mark: Mark, now: &str, cols: u16) {
        self.marked = true;
        match mark {
            // Two things may mark one shell (these files and the person's own): the first start is the command's, and
            // a line said by either is its line. A start with a line of its own, while a command with a line runs, is a
            // shell inside it starting another.
            Mark::Started(line) => match &mut self.running {
                Some(running) if running.line.is_none() => running.line = line,
                Some(_) if line.is_none() => {}
                _ => {
                    self.end(None, now, cols);
                    let started_at = now.to_owned();
                    self.running = Some(Run {
                        line,
                        output: Vec::new(),
                        cut: false,
                        cols,
                        sign: 0,
                        started_at,
                        ended_at: None,
                        exit: None,
                    });
                }
            },
            Mark::Ended(exit) => self.end(exit, now, cols),
            // A prompt is drawn only when nothing runs: a command still open ended without its shell saying how.
            Mark::Prompt => self.end(None, now, cols),
        }
    }

    fn end(&mut self, exit: Option<i32>, now: &str, cols: u16) {
        let Some(mut run) = self.running.take() else { return };
        run.end(exit, now, cols);
        self.past.push_back(run);
        while self.past.len() > usize::from(KEPT) {
            self.past.pop_front();
        }
    }

    /// Bytes the terminal was sent outside any mark: the running command's output, when one runs.
    pub fn output(&mut self, bytes: &[u8]) {
        if let Some(run) = &mut self.running {
            run.output.extend_from_slice(bytes);
            // Let go in large pieces, so a command that prints without end costs no more than a copy now and then.
            if run.output.len() > 2 * OUTPUT {
                run.keep(OUTPUT);
            }
        }
    }

    /// The last `count` commands, the oldest first and the running one last, each with the last `lines` lines of its
    /// output.
    pub fn last(&self, count: usize, lines: usize) -> Vec<Command> {
        let all: Vec<&Run> = self.past.iter().chain(&self.running).collect();
        all[all.len().saturating_sub(count)..].iter().map(|run| read(run, lines)).collect()
    }
}

/// A command's output as plain text: its bytes drawn on a screen as wide as its terminal was and tall enough to hold
/// them all, as `read_text` draws a whole terminal.
fn read(run: &Run, lines: usize) -> Command {
    let width = run.cols.max(20);
    // Every line it can have: one for each line break, and one for each width of what may have wrapped (a tab is up
    // to eight columns).
    let (breaks, columns) = run.output.iter().fold((0usize, 0usize), |(breaks, columns), byte| match byte {
        b'\n' | 0x0b | 0x0c => (breaks + 1, columns),
        b'\t' => (breaks, columns + 8),
        _ => (breaks, columns + 1),
    });
    let rows = breaks + columns / usize::from(width) + 2;
    let mut screen = vt100::Parser::new(
        std::num::NonZero::new(u16::try_from(rows).unwrap_or(u16::MAX)).unwrap_or(std::num::NonZero::<u16>::MAX),
        std::num::NonZero::new(width).expect("at least 20 columns"),
        0,
    );
    screen.process(&run.output);
    let text = screen.screen().contents();
    let mut text = text.trim_end();
    // The sign that the output ended is the last thing drawn: what the command printed ends before it.
    if run.sign > 0 {
        let before = text.char_indices().rev().nth(run.sign - 1).map_or(0, |(at, _)| at);
        text = text[..before].trim_end();
    }
    let mut all: Vec<&str> = text.lines().collect();
    // The first line of an output whose start was let go is the end of a line.
    if run.cut && all.len() > 1 {
        all.remove(0);
    }
    let from = all.len().saturating_sub(lines);
    Command {
        line: run.line.clone(),
        output: all[from..].join("\n"),
        truncated: run.cut || from > 0,
        exit: run.exit,
        started_at: run.started_at.clone(),
        ended_at: run.ended_at.clone(),
    }
}
