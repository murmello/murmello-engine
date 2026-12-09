//! The engine in the background, operated from its own program: started, stopped, restarted and looked at
//! (`murmello engine start|stop|restart|status`). Whoever needs an engine starts it this way (a person, an app on this
//! computer, an app on another over SSH, the login item), so there is one way an engine comes to run.
//!
//! A started engine is a process of its own, in a session of its own with no terminal, its output in its log. It is
//! given a small environment (who the person is, their `PATH` and locale, what `MURMELLO_*` says), never the rest of
//! what its starter happened to have: what its agents see comes from the person's own login shell
//! (`runtimes::person_environment`), so an engine is the same whoever started it, and the same again after a restart.
//!
//! Stopping an engine ends nothing it runs. Each agent's host and each terminal's holder is a process group of its
//! own, found again on its socket by the next engine (`drivers::pick_up`, `terminals`).

use std::io::{Read as _, Seek as _};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::places;

/// How long an engine just started is waited for until it answers.
const START_WITHIN: Duration = Duration::from_secs(20);
/// How long an engine told to stop is waited for before it is killed: it gives its requests a few seconds itself.
const STOP_WITHIN: Duration = Duration::from_secs(15);
/// The size past which the log is put aside as the engine starts, so one earlier log is kept and no more.
const LOG_AT_MOST: u64 = 8 << 20;

/// What a starter's environment gives the engine: these, and every name that starts with one of `KEPT_FAMILIES`.
const KEPT: &[&str] = &[
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "TMPDIR",
    "LANG",
    "TZ",
    "SSH_AUTH_SOCK",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
];
const KEPT_FAMILIES: &[&str] = &["LC_", "XDG_", "MURMELLO_"];

/// What an engine wrote of itself as it started (`engine.json`, `remote.json`): never its token, which is only read
/// where it is asked for (`remote`).
#[derive(Deserialize)]
struct Announced {
    url: String,
    pid: u32,
    version: Option<String>,
    contract: Option<Value>,
}

/// An engine running on a data folder.
pub struct Running {
    pub pid: u32,
    /// Where it listens; none while it hasn't said yet.
    pub url: Option<String>,
    pub version: Option<String>,
    pub contract: Option<Value>,
}

fn announced(data: &Path, file: &str) -> Option<Announced> {
    serde_json::from_slice(&std::fs::read(data.join(file)).ok()?).ok()
}

fn alive(pid: u32) -> bool {
    i32::try_from(pid).is_ok_and(|pid| pid > 1 && kill(Pid::from_raw(pid), None).is_ok())
}

/// Whether something takes connections at an engine's address.
fn listens(url: &str) -> bool {
    let Some(address) = url.strip_prefix("http://").and_then(|address| address.parse::<SocketAddr>().ok()) else {
        return false;
    };
    TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok()
}

/// The engine running on a data folder: the process that holds the folder's lock, with what it announced once it
/// has. An engine that holds no lock (one from before engines took it) is found by what it announced, while that
/// process lives and takes connections there.
pub fn running(data: &Path) -> Option<Running> {
    let said = announced(data, "engine.json");
    if let Some(pid) = places::holder(data) {
        let said = said.filter(|said| said.pid == pid);
        let (url, version, contract) =
            said.map_or((None, None, None), |said| (Some(said.url), said.version, said.contract));
        return Some(Running { pid, url, version, contract });
    }
    let said = said.filter(|said| alive(said.pid) && listens(&said.url))?;
    Some(Running { pid: said.pid, url: Some(said.url), version: said.version, contract: said.contract })
}

/// The end of the engine's log, for an error that says why it didn't start.
fn last_words(data: &Path) -> String {
    let Ok(mut log) = std::fs::File::open(places::log(data)) else { return String::new() };
    let size = log.metadata().map_or(0, |metadata| metadata.len());
    let mut text = String::new();
    if log.seek(std::io::SeekFrom::Start(size.saturating_sub(600))).is_err() || log.read_to_string(&mut text).is_err() {
        return String::new();
    }
    let text = text.trim();
    if text.is_empty() { String::new() } else { format!("; its log ends: {text}") }
}

/// What the engine is started with: the few variables that say who the person is and where their things are.
fn kept_environment() -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os().filter(|(name, _)| {
        name.to_str()
            .is_some_and(|name| KEPT.contains(&name) || KEPT_FAMILIES.iter().any(|family| name.starts_with(family)))
    })
}

/// Starts the engine in the background on a data folder, and returns once it answers: the one started, or the one
/// that was running already (`false`).
#[allow(unsafe_code)] // `setsid` between fork and exec.
pub fn start(data: &Path) -> Result<(Running, bool), String> {
    if let Some(engine) = running(data) {
        return Ok((engine, false));
    }
    places::make_data(data)?;
    let log_path = places::log(data);
    if std::fs::metadata(&log_path).is_ok_and(|log| log.len() > LOG_AT_MOST) {
        let _ = std::fs::rename(&log_path, data.join("engine.log.1"));
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| format!("{}: {error}", log_path.display()))?;
    let program = places::program()?;
    let mut command = std::process::Command::new(&program);
    command
        .args(["engine", "run"])
        .env_clear()
        .envs(kept_environment())
        .env("MURMELLO_ENGINE_DATA", data)
        .current_dir(dirs::home_dir().unwrap_or_else(|| "/".into()))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|error| error.to_string())?)
        .stderr(log);
    // SAFETY: `setsid` is async-signal-safe, and nothing else runs in the child before it executes the engine. A
    // session of its own has no terminal: closing the one it was started from, or the SSH connection, ends nothing.
    unsafe {
        command.pre_exec(|| nix::unistd::setsid().map(drop).map_err(std::io::Error::from));
    }
    let mut child = command.spawn().map_err(|error| format!("{}: {error}", program.display()))?;
    let began = Instant::now();
    let mut left = false;
    loop {
        if let Some(engine) = running(data)
            && engine.url.as_deref().is_some_and(listens)
        {
            let started_here = engine.pid == child.id();
            return Ok((engine, started_here));
        }
        if !left && let Ok(Some(status)) = child.try_wait() {
            // Another start may have won: its engine is the one, and this one left when it found the lock held.
            if running(data).is_none() {
                return Err(format!("the engine ended as it started ({status}){}", last_words(data)));
            }
            left = true;
        }
        if began.elapsed() >= START_WITHIN {
            return Err(format!(
                "the engine didn't answer within {} seconds; its log is {}",
                START_WITHIN.as_secs(),
                log_path.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stops the engine running on a data folder, and returns once it is gone: its process id, or none when no engine
/// ran. It is told to stop, which lets it finish what it is answering, and killed only when it hasn't stopped in
/// `STOP_WITHIN`. What it runs (hosts, terminals) is left running.
pub fn stop(data: &Path) -> Result<Option<u32>, String> {
    let gone = |within: Duration| {
        let began = Instant::now();
        while began.elapsed() < within {
            if running(data).is_none() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    };
    let Some(mut engine) = running(data) else { return Ok(None) };
    // An engine that has just taken the lock writes its process id a moment later.
    let began = Instant::now();
    while engine.pid == 0 && began.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(50));
        let Some(now) = running(data) else { return Ok(None) };
        engine = now;
    }
    let pid = i32::try_from(engine.pid).ok().filter(|pid| *pid > 1).map(Pid::from_raw);
    let Some(pid) = pid else {
        return Err("an engine holds the data folder, and didn't say which process it is".into());
    };
    kill(pid, Signal::SIGTERM).map_err(|error| format!("process {pid} couldn't be told to stop: {error}"))?;
    if gone(STOP_WITHIN) {
        return Ok(Some(engine.pid));
    }
    let _ = kill(pid, Signal::SIGKILL);
    if gone(Duration::from_secs(5)) { Ok(Some(engine.pid)) } else { Err(format!("process {pid} didn't stop")) }
}

/// What `murmello engine status` says, as JSON on one line (`EngineStatus` in `contract/src/command.ts`): this program,
/// where the engine keeps its data and its log, and the engine running there, if one is. `remote` adds what the
/// person's other computers reach that engine with (its `remote.json`), which is what an app on another computer
/// asks over SSH.
pub fn status(data: &Path, autostart: bool, remote: bool) -> Value {
    let engine = running(data);
    let reach = engine.as_ref().filter(|_| remote).and_then(|engine| {
        #[derive(Deserialize)]
        struct Reach {
            url: String,
            token: String,
            pid: u32,
        }
        let said: Reach = serde_json::from_slice(&std::fs::read(data.join("remote.json")).ok()?).ok()?;
        (said.pid == engine.pid).then(|| json!({ "url": said.url, "token": said.token }))
    });
    let (generation, revision) = crate::contract_version();
    let mut said = json!({
        "version": crate::VERSION,
        "contract": { "generation": generation, "revision": revision },
        "program": places::program().ok(),
        "data": data,
        "log": places::log(data),
        "autostart": autostart,
        "running": engine.is_some(),
        "engine": engine.map(|engine| json!({
            "pid": engine.pid,
            "url": engine.url,
            "version": engine.version,
            "contract": engine.contract,
        })),
    });
    if remote {
        said["remote"] = reach.unwrap_or(Value::Null);
    }
    said
}
