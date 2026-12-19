use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::num::NonZero;

use vt100::capture::{BasicFormattedCaptureRange, BasicFormattedCaptureState, RowContents, basic_formatted_to_plain};

const MOST_ABOVE: usize = 1 << 20;
const MOST_TEXT: usize = 1 << 20;
const MOST_MODES: usize = 64;
const DEEPEST_KEYS: usize = 16;
const CLEARS_ABOVE: &[u8] = b"\x1b[3J";
const CLEARS_SCREEN: &[u8] = b"\x1b[m\x1b[H\x1b[2J";
const GOES_HOME: &[u8] = b"\x1b[H";
const MODES_THE_SCREEN_HOLDS: [u16; 12] = [1, 6, 9, 25, 47, 1000, 1002, 1003, 1005, 1006, 1049, 2004];
const MODES_NOT_SAID_AGAIN: [u16; 3] = [3, 1047, 1048];
const OTHER_KEYS: u16 = 4;
const KEYS_ADDED: u16 = 2;
const KEYS_TAKEN: u16 = 3;

#[derive(Default)]
struct Beside {
    above: String,
    rows: BasicFormattedCaptureState,
    modes: BTreeSet<u16>,
    keys: Vec<u16>,
    other_keys: u16,
}

impl Beside {
    fn forget_above(&mut self) {
        self.above.clear();
        self.rows = BasicFormattedCaptureState::new();
    }

    fn say_again(&self, out: &mut String) {
        for mode in &self.modes {
            let _ = write!(out, "\x1b[?{mode}h");
        }
        for flags in &self.keys {
            let _ = write!(out, "\x1b[>{flags}u");
        }
        if self.other_keys > 0 {
            let _ = write!(out, "\x1b[>{OTHER_KEYS};{}m", self.other_keys);
        }
    }
}

impl vt100::Callbacks for Beside {
    fn unhandled_csi(
        &mut self,
        _: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        last: char,
    ) {
        if second.is_some() {
            return;
        }
        let mut numbers = params.iter().filter_map(|param| param.first().copied());
        match (first, last) {
            (Some(b'?'), 'h') => {
                let said_again =
                    |mode: &u16| !MODES_THE_SCREEN_HOLDS.contains(mode) && !MODES_NOT_SAID_AGAIN.contains(mode);
                for mode in numbers.filter(said_again) {
                    if self.modes.len() < MOST_MODES {
                        self.modes.insert(mode);
                    }
                }
            }
            (Some(b'?'), 'l') => {
                for mode in numbers {
                    self.modes.remove(&mode);
                }
            }
            (Some(b'>'), 'u') => {
                self.keys.push(numbers.next().unwrap_or(0));
                if self.keys.len() > DEEPEST_KEYS {
                    self.keys.remove(0);
                }
            }
            (Some(b'<'), 'u') => {
                let gone = usize::from(numbers.next().unwrap_or(1).max(1));
                self.keys.truncate(self.keys.len().saturating_sub(gone));
            }
            (Some(b'='), 'u') => {
                let flags = numbers.next().unwrap_or(0);
                let now = self.keys.pop().unwrap_or(0);
                self.keys.push(match numbers.next() {
                    Some(KEYS_ADDED) => now | flags,
                    Some(KEYS_TAKEN) => now & !flags,
                    _ => flags,
                });
            }
            (Some(b'>'), 'm') if numbers.next() == Some(OTHER_KEYS) => {
                self.other_keys = numbers.next().unwrap_or(0);
            }
            _ => {}
        }
    }

    fn on_scroll(&mut self, row: RowContents<'_>, alternate_screen: bool) {
        if alternate_screen {
            return;
        }
        let _ = row.write_formatted_basic(&mut self.above, &mut self.rows);
        if self.above.len() > MOST_ABOVE + MOST_ABOVE / 8 {
            let from = line_start(&self.above, self.above.len() - MOST_ABOVE);
            self.above.drain(..from);
        }
    }
}

fn line_start(text: &str, from: usize) -> usize {
    let mut at = from.min(text.len());
    while !text.is_char_boundary(at) {
        at += 1;
    }
    text[at..].find('\n').map_or(at, |end| at + end + 1)
}

fn at_least_one(count: u16) -> NonZero<u16> {
    NonZero::new(count).unwrap_or(NonZero::<u16>::MIN)
}

fn clears_above(before: &[u8], bytes: &[u8]) -> Vec<usize> {
    let whole = CLEARS_ABOVE.len();
    let mut ends: Vec<usize> = (1..whole)
        .filter(|&split| before.ends_with(&CLEARS_ABOVE[..split]) && bytes.starts_with(&CLEARS_ABOVE[split..]))
        .map(|split| whole - split)
        .collect();
    ends.extend(
        bytes.windows(whole).enumerate().filter(|(_, window)| *window == CLEARS_ABOVE).map(|(at, _)| at + whole),
    );
    ends
}

fn first_screen_of(screen: &vt100::Screen) -> vt100::Parser {
    let mut first = vt100::Parser::default();
    *first.screen_mut() = screen.clone();
    first.process(b"\x1b[?47l");
    first
}

pub struct Shown {
    screen: vt100::Parser<Beside>,
    last: Vec<u8>,
}

impl Shown {
    pub fn new(cols: u16, rows: u16) -> Shown {
        let screen = vt100::Parser::new_with_callbacks(at_least_one(rows), at_least_one(cols), 0, Beside::default());
        Shown { screen, last: Vec::new() }
    }

    pub fn take(&mut self, bytes: &[u8]) {
        let mut fed = 0;
        for end in clears_above(&self.last, bytes) {
            self.screen.process(&bytes[fed..end]);
            fed = end;
            if !self.screen.screen().alternate_screen() {
                self.screen.callbacks_mut().forget_above();
            }
        }
        self.screen.process(&bytes[fed..]);
        let kept = CLEARS_ABOVE.len() - 1;
        self.last.extend_from_slice(&bytes[bytes.len().saturating_sub(kept)..]);
        let over = self.last.len().saturating_sub(kept);
        self.last.drain(..over);
    }

    pub fn fit(&mut self, cols: u16, rows: u16) {
        let (rows, cols) = (at_least_one(rows), at_least_one(cols));
        let before = self.screen.screen();
        let (had_rows, had_cols) = before.size();
        if before.alternate_screen() || (had_cols == cols && had_rows >= rows) {
            self.screen.set_size(rows, cols);
            return;
        }
        let lines = before.contents_formatted_basic().trim_end_matches('\n').replace('\n', "\r\n");
        let drawing = before.attributes_formatted();
        self.screen.process(CLEARS_SCREEN);
        self.screen.set_size(rows, cols);
        self.screen.process(GOES_HOME);
        self.screen.process(lines.as_bytes());
        self.screen.process(drawing.as_bytes());
    }

    pub fn drawn(&self) -> Vec<u8> {
        let (screen, beside) = (self.screen.screen(), self.screen.callbacks());
        let behind = screen.alternate_screen().then(|| first_screen_of(screen));
        let first = behind.as_ref().map_or(screen, vt100::Parser::screen);
        let mut lines = beside.above.clone();
        let _ = first
            .write_contents_formatted_basic(&mut lines, BasicFormattedCaptureRange::Full(&mut beside.rows.clone()));
        let mut out = format!("\x1b[m{}", lines.replace('\n', "\r\n"));
        if behind.is_some() {
            out.push_str(&first.contents_formatted());
            out.push_str("\x1b[?1049h");
        }
        out.push_str(&screen.contents_formatted());
        out.push_str(&screen.input_mode_formatted());
        beside.say_again(&mut out);
        out.into_bytes()
    }

    pub fn text(&self) -> Vec<u8> {
        let (screen, beside) = (self.screen.screen(), self.screen.callbacks());
        let (mut lines, mut rows) = if screen.alternate_screen() {
            (String::new(), BasicFormattedCaptureState::new())
        } else {
            (beside.above.clone(), beside.rows.clone())
        };
        let _ = screen.write_contents_formatted_basic(&mut lines, BasicFormattedCaptureRange::Full(&mut rows));
        let plain: String = basic_formatted_to_plain(&lines).collect();
        let text = plain.trim_end().replace('\n', "\r\n");
        let over = text.len().saturating_sub(MOST_TEXT);
        let from = if over == 0 { 0 } else { line_start(&text, over) };
        text.as_bytes()[from..].to_vec()
    }
}
