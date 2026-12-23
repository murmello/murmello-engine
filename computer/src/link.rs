use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use serde_json::{Value, json};

use crate::gate::{self, Access};
use crate::{allow, eyes, live, serve};

const WORDS: u8 = 1;
const PICTURE: u8 = 2;
const LONGEST: usize = 1024 * 1024;
const AGAIN: Duration = Duration::from_millis(400);

static OUT: OnceLock<Sender<(u8, Vec<u8>)>> = OnceLock::new();
static PICTURES: AtomicUsize = AtomicUsize::new(0);

pub fn say(words: &Value) {
    if let Some(out) = OUT.get() {
        let _ = out.send((WORDS, words.to_string().into_bytes()));
    }
}

pub fn picture(bytes: Vec<u8>) {
    if let Some(out) = OUT.get() {
        PICTURES.fetch_add(1, SeqCst);
        let _ = out.send((PICTURE, bytes));
    }
}

pub fn crowded() -> bool {
    PICTURES.load(SeqCst) > 1
}

pub fn start() {
    let named = |name: &str| std::env::var(name).ok().filter(|each| !each.is_empty());
    let (Some(at), Some(agent)) = (named("MURMELLO_COMPUTER_LINK"), named("MURMELLO_AGENT")) else { return };
    let (out, waiting) = channel();
    if OUT.set(out).is_err() {
        return;
    }
    gate::linked();
    std::thread::spawn(move || follow(&PathBuf::from(at), &agent, &waiting));
}

fn follow(at: &PathBuf, agent: &str, waiting: &Receiver<(u8, Vec<u8>)>) {
    loop {
        if let Ok(stream) = UnixStream::connect(at) {
            let hello = json!({ "type": "hello", "agent": agent, "pid": std::process::id() });
            if write(&stream, WORDS, hello.to_string().as_bytes()).is_ok() {
                for (kind, _) in waiting.try_iter() {
                    left(kind);
                }
                live::again();
                keep(&stream, waiting);
            }
            let _ = stream.shutdown(std::net::Shutdown::Both);
            gate::lost();
            eyes::watch(false);
        }
        std::thread::sleep(AGAIN);
    }
}

fn left(kind: u8) {
    if kind == PICTURE {
        PICTURES.fetch_sub(1, SeqCst);
    }
}

fn keep(stream: &UnixStream, waiting: &Receiver<(u8, Vec<u8>)>) {
    let Ok(mut reading) = stream.try_clone() else { return };
    let reader = std::thread::spawn(move || {
        while let Some((kind, bytes)) = read(&mut reading) {
            if kind == WORDS
                && let Ok(words) = serde_json::from_slice(&bytes)
            {
                heard(&words);
            }
        }
    });
    while !reader.is_finished() {
        match waiting.recv_timeout(AGAIN) {
            Ok((kind, bytes)) => {
                let sent = write(stream, kind, &bytes);
                left(kind);
                if sent.is_err() {
                    return;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn write(mut stream: &UnixStream, kind: u8, bytes: &[u8]) -> std::io::Result<()> {
    let length = u32::try_from(bytes.len()).map_err(std::io::Error::other)?;
    let mut frame = Vec::with_capacity(bytes.len() + 5);
    frame.push(kind);
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(bytes);
    stream.write_all(&frame)
}

fn read(stream: &mut UnixStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0_u8; 5];
    stream.read_exact(&mut head).ok()?;
    let length = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if length > LONGEST {
        return None;
    }
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).ok()?;
    Some((head[0], bytes))
}

fn heard(words: &Value) {
    let is = |name: &str| words[name].as_bool().unwrap_or(false);
    match words["type"].as_str().unwrap_or("") {
        "access" => {
            let access = Access { on: is("on"), held: is("held"), paused: is("paused") };
            if let Some(name) = words["name"].as_str() {
                live::name(name);
            }
            live::paused(access.paused);
            if gate::set(access) {
                serve::tools_changed();
            }
            if !access.on {
                gate::stop();
            }
        }
        "stop" => gate::stop(),
        "rest" => live::rest(),
        "watch" => eyes::watch(is("on")),
        "show" => live::show(),
        "answer" => {
            if let (Some(id), Some(answer)) = (words["id"].as_u64(), words["answer"].as_str()) {
                allow::answered(id, answer);
            }
        }
        _ => {}
    }
}
