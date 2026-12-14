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

const START_WITHIN: Duration = Duration::from_secs(20);
const STOP_WITHIN: Duration = Duration::from_secs(15);
const LOG_AT_MOST: u64 = 8 << 20;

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

#[derive(Deserialize)]
struct Announced {
    url: String,
    pid: u32,
    version: Option<String>,
    contract: Option<Value>,
}

pub struct Running {
    pub pid: u32,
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

fn listens(url: &str) -> bool {
    let Some(address) = url.strip_prefix("http://").and_then(|address| address.parse::<SocketAddr>().ok()) else {
        return false;
    };
    TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_ok()
}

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

fn kept_environment() -> impl Iterator<Item = (std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os().filter(|(name, _)| {
        name.to_str()
            .is_some_and(|name| KEPT.contains(&name) || KEPT_FAMILIES.iter().any(|family| name.starts_with(family)))
    })
}

#[allow(unsafe_code)]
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
