//! What a terminal's ring shows a client that attaches after the output was written.
//!
//! A program asks its terminal about itself with escape sequences (its attributes and version, a colour, the cursor's
//! place, the state of a mode), and the terminal answers by typing the answer into the program's input. The ring keeps
//! those questions as they were written. A client attaching later would answer them again, and its answers would be
//! typed into whatever program runs by then, which takes them for keystrokes. The replay is the ring without them; every
//! other byte is kept as it was written.

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
/// Asks for the terminal's answerback message.
const ENQ: u8 = 0x05;
/// Abort a sequence in progress.
const CAN: u8 = 0x18;
const SUB: u8 = 0x1a;

/// `ring` without the questions it holds. A sequence cut short by the ring's end, or broken by a byte that can't be in
/// it, is kept as it is: only a whole question is ever left out.
pub fn replayable(ring: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ring.len());
    let mut at = 0;
    while at < ring.len() {
        match ring[at] {
            ENQ => at += 1,
            ESC => match sequence(ring, at) {
                Some((end, true)) => at = end,
                Some((end, false)) => {
                    out.extend_from_slice(&ring[at..end]);
                    at = end;
                }
                None => {
                    out.push(ESC);
                    at += 1;
                }
            },
            byte => {
                out.push(byte);
                at += 1;
            }
        }
    }
    out
}

/// The sequence starting with the escape at `start`: where it ends (exclusive), and whether it is a question. None when
/// it isn't a whole sequence of a kind that can hold a question.
fn sequence(ring: &[u8], start: usize) -> Option<(usize, bool)> {
    match ring.get(start + 1)? {
        b'[' => control(ring, start + 2),
        b']' => string(ring, start + 2, true).map(|(end, body)| (end, operating_system_question(body))),
        b'P' => string(ring, start + 2, false).map(|(end, body)| (end, device_control_question(body))),
        b'_' => string(ring, start + 2, false).map(|(end, body)| (end, application_question(body))),
        _ => None,
    }
}

/// A control sequence (`ESC [`, its parameters, intermediates and final byte) from `from`, its parameters' first byte.
fn control(ring: &[u8], from: usize) -> Option<(usize, bool)> {
    let mut at = from;
    while (0x30..=0x3f).contains(ring.get(at)?) {
        at += 1;
    }
    let params = &ring[from..at];
    let inter_from = at;
    while (0x20..=0x2f).contains(ring.get(at)?) {
        at += 1;
    }
    let intermediates = &ring[inter_from..at];
    let last = *ring.get(at)?;
    if !(0x40..=0x7e).contains(&last) {
        return None;
    }
    Some((at + 1, control_question(params, intermediates, last)))
}

/// Whether a control sequence asks the terminal to answer.
// Each kind of question is an arm of its own, with its own words, though all answer the same.
#[allow(clippy::match_same_arms)]
fn control_question(params: &[u8], intermediates: &[u8], last: u8) -> bool {
    let private = params.first().copied().filter(|byte| b"<=>?".contains(byte));
    let numbers = if private.is_some() { &params[1..] } else { params };
    let first: Option<u32> = numbers
        .split(|byte| *byte == b';')
        .next()
        .and_then(|n| std::str::from_utf8(n).ok())
        .and_then(|n| n.parse().ok());
    match (private, intermediates, last) {
        // Primary, secondary and tertiary device attributes.
        (None | Some(b'>' | b'='), b"", b'c') => true,
        // Status and cursor position reports, the colour scheme's among them.
        (None | Some(b'?'), b"", b'n') => true,
        // The terminal's name and version.
        (Some(b'>'), b"", b'q') => true,
        // A mode's state, ANSI or private.
        (None | Some(b'?'), b"$", b'p') => true,
        // The keyboard protocol's flags, the modifier keys' setting and the graphics attributes.
        (Some(b'?'), b"", b'u' | b'm' | b'S') => true,
        // Terminal parameters, the presentation state and a checksum of the screen.
        (None, b"", b'x') | (None, b"$", b'w') | (None, b"*", b'y') => true,
        // The window's state, place and size, and its title.
        (None, b"", b't') => matches!(first, Some(11 | 13 | 14 | 15 | 16 | 18 | 19 | 20 | 21)),
        _ => false,
    }
}

/// A string sequence's body from `from` up to its terminator, which is the string terminator (`ESC \`), or a bell when
/// `bell` allows one. Returns where the sequence ends (exclusive) and its body.
fn string(ring: &[u8], from: usize, bell: bool) -> Option<(usize, &[u8])> {
    let mut at = from;
    loop {
        match *ring.get(at)? {
            BEL if bell => return Some((at + 1, &ring[from..at])),
            ESC => return (*ring.get(at + 1)? == b'\\').then(|| (at + 2, &ring[from..at])),
            CAN | SUB => return None,
            _ => at += 1,
        }
    }
}

/// An operating system command asks when one of its fields is `?`: a palette or dynamic colour, or the clipboard.
fn operating_system_question(body: &[u8]) -> bool {
    body.split(|byte| *byte == b';').skip(1).any(|field| field == b"?")
}

/// A terminfo capability or a setting's value asked for.
fn device_control_question(body: &[u8]) -> bool {
    body.starts_with(b"+q") || body.starts_with(b"$q")
}

/// A graphics protocol query: an application command for graphics whose action is `q`.
fn application_question(body: &[u8]) -> bool {
    let Some(control) = body.strip_prefix(b"G") else { return false };
    control.split(|byte| *byte == b';').next().unwrap_or_default().split(|byte| *byte == b',').any(|key| key == b"a=q")
}

#[cfg(test)]
mod tests {
    use super::replayable;

    fn kept(bytes: &str) -> String {
        String::from_utf8(replayable(bytes.as_bytes())).unwrap()
    }

    #[test]
    fn questions_are_left_out_and_the_words_around_them_kept() {
        let questions = [
            "\x1b[c",
            "\x1b[0c",
            "\x1b[>c",
            "\x1b[>0c",
            "\x1b[=c",
            "\x1b[5n",
            "\x1b[6n",
            "\x1b[?6n",
            "\x1b[?996n",
            "\x1b[>q",
            "\x1b[>0q",
            "\x1b[?2004$p",
            "\x1b[4$p",
            "\x1b[?u",
            "\x1b[?4m",
            "\x1b[?1;1S",
            "\x1b[x",
            "\x1b[1$w",
            "\x1b[1;1;1;1;1;1*y",
            "\x1b[14t",
            "\x1b[18t",
            "\x1b[21t",
            "\x1b]11;?\x07",
            "\x1b]10;?\x1b\\",
            "\x1b]4;1;?\x07",
            "\x1b]52;c;?\x07",
            "\x1bP+q544e\x1b\\",
            "\x1bP$qm\x1b\\",
            "\x1b_Gi=31,a=q;AAAA\x1b\\",
            "\x05",
        ];
        for question in questions {
            assert_eq!(kept(&format!("a{question}b")), "ab", "{question:?}");
        }
    }

    #[test]
    fn what_changes_the_screen_or_a_mode_is_kept() {
        let kept_as_written = [
            "\x1b[1;31m",
            "\x1b[2J",
            "\x1b[10;5H",
            "\x1b[?1049h",
            "\x1b[?1004h",
            "\x1b[?2004l",
            "\x1b[>1u",
            "\x1b[<u",
            "\x1b[=1;1u",
            "\x1b[2 q",
            "\x1b[!p",
            "\x1b[>4;1m",
            "\x1b[8;24;80t",
            "\x1b[22;0t",
            "\x1b]0;a title\x07",
            "\x1b]8;;https://example.com\x1b\\",
            "\x1b]11;rgb:0000/0000/0000\x07",
            "\x1bP1;1;1q#0;2;0;0;0\x1b\\",
            "\x1b_Ga=T,f=100;AAAA\x1b\\",
            "\x1b7",
            "\x1b>",
            "\x1b(B",
        ];
        for sequence in kept_as_written {
            assert_eq!(kept(&format!("a{sequence}b")), format!("a{sequence}b"), "{sequence:?}");
        }
    }

    #[test]
    fn a_sequence_cut_short_or_broken_is_kept_as_it_is() {
        for unfinished in ["a\x1b", "a\x1b[", "a\x1b[>", "a\x1b]11;?", "a\x1bP+q54", "a\x1b]11;?\x1b"] {
            assert_eq!(kept(unfinished), unfinished, "{unfinished:?}");
        }
        assert_eq!(kept("a\x1b]11;?\x18b"), "a\x1b]11;?\x18b", "an aborted string is no question");
        assert_eq!(kept("a\x1b[6\nn"), "a\x1b[6\nn", "a line break can't be in a control sequence");
    }

    #[test]
    fn text_and_its_encoding_pass_through_untouched() {
        let text = "héllo · 世界 \u{1b9}\u{9b}\r\n";
        assert_eq!(kept(text), text, "a UTF-8 continuation byte is never taken for a control introducer");
    }
}
