use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

pub const KEPT: u16 = 50;
const OUTPUT: usize = 128 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    Prompt,
    Started(Option<String>),
    Ended(Option<i32>),
}

pub fn parse(body: &[u8]) -> Option<Mark> {
    let mut fields = body.split(|byte| *byte == b';');
    match fields.next()? {
        b"A" => Some(Mark::Prompt),
        b"C" => Some(Mark::Started(fields.find_map(|field| field.strip_prefix(b"cmdline_url=")).and_then(line_of))),
        b"D" => Some(Mark::Ended(fields.next().and_then(|code| std::str::from_utf8(code).ok()?.trim().parse().ok()))),
        _ => None,
    }
}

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

struct Run {
    line: Option<String>,
    output: Vec<u8>,
    cut: bool,
    cols: u16,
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

    fn keep(&mut self, most: usize) {
        let over = self.output.len().saturating_sub(most);
        if over > 0 {
            self.output.drain(..over);
            self.cut = true;
        }
    }
}

fn line_end_sign(output: &[u8], cols: u16) -> Option<(usize, usize)> {
    let blanks = |bytes: &[u8]| bytes.iter().rev().take_while(|byte| **byte == b' ').count();
    let rest = output.strip_suffix(b"\r")?;
    let wide = blanks(rest);
    let rest = rest[..rest.len() - wide].strip_suffix(b"\r")?;
    let to_end = blanks(rest);
    let fills = (usize::from(cols).saturating_sub(1)..=usize::from(cols)).contains(&(to_end + wide));
    (wide > 0 && fills).then_some((rest.len() - to_end, wide))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    pub line: Option<String>,
    pub output: String,
    pub truncated: bool,
    pub exit: Option<i32>,
    pub started_at: String,
    pub ended_at: Option<String>,
}

#[derive(Default)]
pub struct Commands {
    marked: bool,
    past: VecDeque<Run>,
    running: Option<Run>,
}

impl Commands {
    pub fn marked(&self) -> bool {
        self.marked
    }

    pub fn mark(&mut self, mark: Mark, now: &str, cols: u16) {
        self.marked = true;
        match mark {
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

    pub fn output(&mut self, bytes: &[u8]) {
        if let Some(run) = &mut self.running {
            run.output.extend_from_slice(bytes);
            if run.output.len() > 2 * OUTPUT {
                run.keep(OUTPUT);
            }
        }
    }

    pub fn last(&self, count: usize, lines: usize) -> Vec<Command> {
        let all: Vec<&Run> = self.past.iter().chain(&self.running).collect();
        all[all.len().saturating_sub(count)..].iter().map(|run| read(run, lines)).collect()
    }
}

fn read(run: &Run, lines: usize) -> Command {
    let width = run.cols.max(20);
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
    if run.sign > 0 {
        let before = text.char_indices().rev().nth(run.sign - 1).map_or(0, |(at, _)| at);
        text = text[..before].trim_end();
    }
    let mut all: Vec<&str> = text.lines().collect();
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
