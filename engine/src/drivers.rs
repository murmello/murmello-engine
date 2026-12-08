//! Each agent's driver: its conversation host and the coding agent behind it (signed in as the person), one process
//! per agent (`murmello-driver host`), in a process group of its own. The engine starts it, finds it again on its socket after the
//! engine restarts, and stops it as the agent ends; the driver keeps the conversation on disk, so a driver started again
//! (after the computer restarts) continues it, a turn that was cut off included.
//!
//! The engine also follows each running agent's conversation as a client of its own (`follow`), whether or not an app
//! has it open, and keeps the agent's record as the conversation goes: a turn running, an approval waiting, the step it
//! is on.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::api::Engine;
use crate::model::{Activity, AgentRecord, AgentState, Waiting};
use crate::runtimes;

/// How long a driver just started is waited for until its socket answers.
const DRIVER_WITHIN: Duration = Duration::from_secs(30);

/// An agent's own folder in the engine's data: its driver's configuration, log and conversation.
pub fn folder(engine: &Engine, agent: &str) -> PathBuf {
    engine.data.join("agents").join(agent)
}

/// Where an agent's conversation is served: a short folder of the person's own (a socket's address holds 103 bytes).
pub fn socket(agent: &str) -> PathBuf {
    std::env::var_os("TMPDIR")
        .map_or_else(|| PathBuf::from("/tmp"), PathBuf::from)
        .join("murmello")
        .join(format!("{agent}.sock"))
}

/// The drivers' program: `MURMELLO_DRIVERS`, else beside the engine as a release lays it out, else the repository's build.
fn drivers_program() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MURMELLO_DRIVERS") {
        return Some(PathBuf::from(path));
    }
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent()?.join("drivers").join("main.mjs");
    let repository = exe.ancestors().nth(4).map(|root| root.join("drivers").join("dist").join("main.mjs"));
    [Some(beside), repository].into_iter().flatten().find(|path| path.is_file())
}

/// The oldest Node major the drivers run on: the target their bundle is built for (`--target=node22` in the `build`
/// script of drivers/package.json).
const NODE_MAJOR: u64 = 22;

/// The Node chosen to run the drivers, kept while that file is there, so its version is asked once.
static NODE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The Node that runs the drivers: `MURMELLO_NODE`, else the first of the person's own on their `PATH` new enough to
/// (`NODE_MAJOR`). Refused as `node_too_old` when they have only older ones, `node_missing` when they have none.
async fn node() -> Result<PathBuf, &'static str> {
    if let Some(path) = std::env::var_os("MURMELLO_NODE") {
        return Ok(PathBuf::from(path));
    }
    if let Some(kept) = NODE.lock().unwrap_or_else(PoisonError::into_inner).clone()
        && kept.is_file()
    {
        return Ok(kept);
    }
    let mut found = false;
    for folder in std::env::split_paths(runtimes::person_path().await) {
        let Some(node) = folder.to_str().and_then(|folder| runtimes::find("node", folder)) else { continue };
        found = true;
        let said = tokio::process::Command::new(&node)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        let Ok(Ok(said)) = tokio::time::timeout(Duration::from_secs(10), said).await else { continue };
        // It says `v24.20.0`.
        let major = String::from_utf8_lossy(&said.stdout)
            .trim()
            .trim_start_matches('v')
            .split('.')
            .next()
            .and_then(|major| major.parse::<u64>().ok());
        if major.is_some_and(|major| major >= NODE_MAJOR) {
            *NODE.lock().unwrap_or_else(PoisonError::into_inner) = Some(node.clone());
            return Ok(node);
        }
    }
    Err(if found { "node_too_old" } else { "node_missing" })
}

/// The program that drives a runtime and the arguments before its subcommand: `node main.mjs` for the drivers' own, else
/// the command `drivers.json` names.
pub async fn command(driver: &runtimes::Driver) -> Result<(PathBuf, Vec<OsString>), &'static str> {
    match driver {
        runtimes::Driver::BuiltIn => {
            let node = node().await?;
            let script = drivers_program().ok_or("drivers_missing")?;
            Ok((node, vec![script.into_os_string()]))
        }
        runtimes::Driver::Program(command) => {
            let (program, arguments) = command.split_first().ok_or("drivers_missing")?;
            Ok((PathBuf::from(program), arguments.iter().map(OsString::from).collect()))
        }
    }
}

/// One ask at a time, so an engine that just started and a new agent don't both start the program to ask it.
static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// What a runtime's installed version offers, asked of the program itself through the drivers (`murmello-driver models`)
/// once per version and kept: it says them as it starts, before any message, so the ask spends nothing. Empty when the
/// runtime isn't usable or doesn't say within a while.
pub async fn models(runtime: &runtimes::Runtime) -> Vec<runtimes::Model> {
    #[derive(serde::Deserialize)]
    struct Said {
        models: Vec<runtimes::Model>,
    }
    let (Some(version), Some(program)) = (runtime.installed.as_deref(), runtime.program.as_ref()) else {
        return Vec::new();
    };
    if !runtime.usable() {
        return Vec::new();
    }
    if let Some(kept) = runtimes::models_kept(&runtime.kind, version) {
        return kept;
    }
    let _alone = ASKING.lock().await;
    if let Some(kept) = runtimes::models_kept(&runtime.kind, version) {
        return kept;
    }
    let Some(known) = runtimes::known(&runtime.kind) else { return Vec::new() };
    let Ok((driver, arguments)) = command(&known.driver).await else { return Vec::new() };
    let asked = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tokio::process::Command::new(driver)
            .args(arguments)
            .args(["models", runtime.kind.as_str()])
            .arg(program)
            .args(runtime.library.as_deref())
            .env("PATH", runtimes::person_path().await)
            .current_dir(std::env::temp_dir())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let said = asked
        .ok()
        .and_then(Result::ok)
        .and_then(|output| serde_json::from_slice::<Said>(&output.stdout).ok())
        .map(|said| said.models)
        .unwrap_or_default();
    if !said.is_empty() {
        runtimes::keep_models(&runtime.kind, version, said.clone());
    }
    said
}

/// Asks every usable runtime what it offers, in the background: on the engine's start, and when a listing finds one
/// not asked yet (a new version installed).
pub fn ask_models() {
    tokio::spawn(async {
        for runtime in runtimes::list().await {
            if runtime.models.is_empty() {
                models(&runtime).await;
            }
        }
    });
}

pub async fn answers(agent: &str) -> bool {
    UnixStream::connect(socket(agent)).await.is_ok()
}

/// Where the agent's coding agent is started: where it works, but for a worktree its own session moved into
/// (`adopted`). Such a session is started from the folder it began in, and puts itself back in its worktree.
pub fn launch_folder(agent: &AgentRecord) -> PathBuf {
    match &agent.worktree {
        Some(worktree) if !worktree.adopted => PathBuf::from(&worktree.path),
        _ => PathBuf::from(&agent.folder),
    }
}

/// Where the agent works: its worktree, else its folder.
pub fn workplace(agent: &AgentRecord) -> PathBuf {
    agent.worktree.as_ref().map_or_else(|| PathBuf::from(&agent.folder), |worktree| PathBuf::from(&worktree.path))
}

/// Each agent's driver being started, one at a time.
static STARTING: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Mutex::default);

/// The agent's driver running, started when it isn't. Returns why when it can't be.
pub async fn ensure(engine: &Engine, agent: &AgentRecord) -> Result<(), String> {
    use std::os::unix::process::CommandExt as _;
    if answers(&agent.id).await {
        return Ok(());
    }
    // A driver takes seconds to answer: a second call in that time would start another beside it, both serving the
    // agent. One start at a time per agent; a call that waited finds the one just started.
    let starting = STARTING.lock().unwrap_or_else(PoisonError::into_inner).entry(agent.id.clone()).or_default().clone();
    let _alone = starting.lock().await;
    if answers(&agent.id).await {
        return Ok(());
    }
    let known = runtimes::known(&agent.runtime.kind).ok_or("runtime_missing")?;
    let runtime = runtimes::get(&agent.runtime.kind).await.ok_or("runtime_missing")?;
    let program = runtime.program.clone().filter(|_| runtime.usable()).ok_or("runtime_missing")?;
    let (driver, arguments) = command(&known.driver).await?;
    let folder = folder(engine, &agent.id);
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    // Its configuration holds the person's environment and a token of the engine's: the person's alone.
    std::fs::set_permissions(&folder, std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(|error| error.to_string())?;
    let socket = socket(&agent.id);
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let start = engine.store.agent_start(&agent.id).unwrap_or_default();
    let token = crate::tokens::for_driver(&engine.store, &agent.id).ok_or("agent_not_found")?;
    let announced = std::path::absolute(engine.data.join("engine.json")).map_err(|error| error.to_string())?;
    let offered = models(&runtime).await;
    // The engine's own environment, with what the person's shell exports over it: the agent's tools see what they'd see
    // in the person's terminal.
    let person = runtimes::person_environment().await.iter().map(|(name, value)| (name.clone(), value.clone()));
    let mut environment: serde_json::Map<String, Value> = std::env::vars()
        .chain(person)
        .filter(|(name, _)| !name.starts_with("MURMELLO_"))
        .map(|(name, value)| (name, json!(value)))
        .collect();
    environment.insert("PATH".into(), json!(runtimes::person_path().await));
    // On a profile: its coding agent reads its settings, and keeps its sessions and its sign-in, in that folder.
    if let Some(profile) = &agent.profile {
        let kept = engine.store.profile(profile).filter(|kept| std::path::Path::new(&kept.directory).is_dir());
        let kept = kept.ok_or("profile_missing")?;
        environment.insert(crate::profiles::FOLDER_VARIABLE.into(), json!(kept.directory));
    }
    let config = json!({
        "agent": { "id": agent.id, "name": agent.name },
        "runtime": agent.runtime.kind,
        "program": program,
        "version": runtime.installed,
        "library": runtime.library,
        "cwd": launch_folder(agent),
        "directory": folder,
        "socket": socket,
        // Where the engine says it listens, read again at each call so its tools follow it across restarts, and a
        // token that reads this agent and sends as it along its board's lines.
        "engine": { "file": announced, "token": token },
        // The runtime's modes are listed here only: the driver and every app take them from the engine.
        "modes": known.modes,
        "defaultMode": known.default_mode,
        // Made sandboxed: the driver confines it, or doesn't start.
        "sandbox": agent.sandbox.then_some(true),
        // The Workspace agent: its driver gives it the tools that reach the other agents (`api::workspace`).
        "workspace": (agent.profile.as_deref() == Some(crate::profiles::WORKSPACE)).then_some(true),
        "models": offered,
        "environment": environment,
        "start": {
            "mode": start.mode,
            "model": start.model,
            "effort": start.effort,
        },
    });
    let config_path = folder.join("driver.json");
    write_private(&config_path, without_nulls(config).to_string().as_bytes())?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("driver.log"))
        .map_err(|error| error.to_string())?;
    // Its own group: it outlives the engine.
    let mut driver = std::process::Command::new(driver)
        .args(arguments)
        .arg("host")
        .arg(&config_path)
        .current_dir(launch_folder(agent))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|error| error.to_string())?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .map_err(|error| format!("the driver didn't start: {error}"))?;
    std::fs::write(folder.join("driver.pid"), driver.id().to_string()).map_err(|error| error.to_string())?;
    let started = tokio::time::Instant::now();
    loop {
        if answers(&agent.id).await {
            // Waited for on a thread of its own, so one that ends while this engine runs leaves no zombie.
            std::thread::spawn(move || driver.wait());
            return Ok(());
        }
        if let Ok(Some(status)) = driver.try_wait() {
            return Err(format!("the driver ended before it answered ({status})"));
        }
        if started.elapsed() >= DRIVER_WITHIN {
            std::thread::spawn(move || driver.wait());
            return Err("the driver didn't answer in time".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// A file written whole, readable by the person alone from the moment it is made.
fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let written = path.with_extension("json.new");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&written)
        .map_err(|error| format!("{}: {error}", written.display()))?;
    file.write_all(bytes).map_err(|error| error.to_string())?;
    std::fs::rename(&written, path).map_err(|error| error.to_string())
}

/// The configuration leaves out what the agent didn't ask for, rather than say it as null.
fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, without_nulls(v))).collect())
        }
        other => other,
    }
}

/// The agent's driver stopped: its process group told to end, and killed if it is still there a few seconds later.
pub async fn stop(engine: &Engine, agent: &str) {
    // Its group is its pid, as `ensure` started it.
    let Some(pid) = std::fs::read_to_string(folder(engine, agent).join("driver.pid"))
        .ok()
        .and_then(|text| text.trim().parse::<i32>().ok())
        .filter(|pid| *pid > 1)
    else {
        return;
    };
    let group = nix::unistd::Pid::from_raw(pid);
    let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGTERM);
    for _ in 0..50 {
        if !answers(agent).await && nix::sys::signal::killpg(group, None).is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
    let _ = std::fs::remove_file(folder(engine, agent).join("driver.pid"));
    let _ = std::fs::remove_file(socket(agent));
}

/// The words an agent's step is said in, by its tool's kind (the contract's `activityStepWords`).
fn step_words(tool: &str) -> &'static str {
    match tool {
        "execute" => "Running a command",
        "edit" | "write" => "Editing a file",
        "delete" => "Deleting a file",
        "move" => "Moving a file",
        "read" => "Reading a file",
        "search" => "Searching",
        "fetch" => "Fetching a page",
        "think" => "Thinking…",
        _ => "Using a tool",
    }
}

/// The record as one frame of the conversation says it: the turn running or not, the approval waiting, the step on.
fn apply(agent: &mut AgentRecord, frame: &Value) -> bool {
    let before = (
        agent.state,
        agent.waiting.as_ref().map(|w| w.approval_id.clone()),
        agent.activity.as_ref().map(|a| a.step.clone()),
    );
    match frame.get("type").and_then(Value::as_str) {
        Some("state") => {
            let state = &frame["state"];
            let running = state["turn"] == "running";
            let approval = state.get("approval").filter(|approval| !approval.is_null());
            agent.waiting = approval.map(|approval| Waiting {
                approval_id: approval["id"].as_str().unwrap_or_default().to_owned(),
                what: if approval.get("questions").is_some_and(Value::is_array) { "question" } else { "approval" }
                    .to_owned(),
                since: agent.waiting.as_ref().map_or_else(crate::now, |was| was.since.clone()),
            });
            agent.state = match (running, agent.waiting.is_some()) {
                (_, true) => AgentState::WaitingUser,
                (true, false) => AgentState::Running,
                (false, false) => AgentState::Idle,
            };
            if !running {
                agent.activity = None;
            }
        }
        Some("event") => {
            let event = &frame["event"];
            match event["kind"].as_str() {
                Some("turn") if event["state"] == "started" => {
                    agent.activity = Some(Activity { step: "Working".into(), since: crate::now() });
                }
                Some("turn") => agent.activity = None,
                Some("tool") => {
                    let step = step_words(event["tool"].as_str().unwrap_or_default());
                    agent.activity = Some(Activity { step: step.into(), since: crate::now() });
                }
                _ => {}
            }
        }
        _ => {}
    }
    before
        != (
            agent.state,
            agent.waiting.as_ref().map(|w| w.approval_id.clone()),
            agent.activity.as_ref().map(|a| a.step.clone()),
        )
}

/// The approval or question a conversation's state says waits, kept whole for the inbox; forgotten once none does.
fn keep_approval(engine: &Engine, agent: &str, frame: &Value) {
    if frame["type"] != "state" {
        return;
    }
    let Ok(mut held) = engine.approvals.lock() else { return };
    match frame["state"].get("approval").filter(|approval| !approval.is_null()) {
        Some(approval) => held.insert(agent.to_owned(), approval.clone()),
        None => held.remove(agent),
    };
}

/// A record changed: its revision and time moved on, kept, and said to every app.
fn keep(engine: &Engine, record: &mut AgentRecord) {
    record.revision = engine.store.next_revision();
    record.updated_at = crate::now();
    engine.store.put_agent(record);
    engine.events.agent(record);
}

/// The agents whose conversations the engine follows now, so each has one `follow` at a time.
static FOLLOWED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// Whether this call took the agent to follow: false when it is followed already.
fn take(agent: &str) -> bool {
    FOLLOWED.lock().unwrap_or_else(PoisonError::into_inner).insert(agent.to_owned())
}

fn leave(agent: &str) {
    FOLLOWED.lock().unwrap_or_else(PoisonError::into_inner).remove(agent);
}

/// How long a follower whose connection closed waits before it looks whether the driver answers again: a driver that
/// is stopping still takes a connection for a moment, and closes it at once.
const LOOK_AGAIN_AFTER: Duration = Duration::from_millis(100);

/// How often, at most, what the engine has seen of a conversation is written while nothing else of it is.
const SEEN_EVERY: Duration = Duration::from_secs(1);

/// Follows an agent's conversation for as long as its driver serves it: each change to its record kept and said to
/// every app. A driver started again in its place (a restart) is connected to again, from the last event seen. Ends
/// when the driver goes; the next start follows it again. Safe to call any number of times: an agent already
/// followed is left to the one following it.
pub fn follow(engine: Arc<Engine>, agent: String) {
    if !take(&agent) {
        return;
    }
    tokio::spawn(async move {
        let mut seen = Seen { n: engine.store.agent_seen(&agent), written: 0, at: tokio::time::Instant::now() };
        seen.written = seen.n;
        loop {
            let over = follow_connection(&engine, &agent, &mut seen).await;
            seen.write(&engine, &agent);
            if !over {
                tokio::time::sleep(LOOK_AGAIN_AFTER).await;
                if answers(&agent).await {
                    continue;
                }
                // The driver went: an agent that was in a turn shows idle until it is started again.
                if let Some(mut record) = engine.store.agent(&agent)
                    && matches!(record.state, AgentState::Running | AgentState::WaitingUser)
                {
                    record.state = AgentState::Idle;
                    record.activity = None;
                    keep(&engine, &mut record);
                }
            }
            leave(&agent);
            // A driver started again between the last look and leaving: its `follow` found this one still following,
            // so this one carries on, unless another took it since.
            if over || !answers(&agent).await || !take(&agent) {
                return;
            }
        }
    });
}

/// The last event of a conversation the engine has seen, and what of it is written to the store.
struct Seen {
    n: u64,
    written: u64,
    at: tokio::time::Instant,
}

impl Seen {
    fn write(&mut self, engine: &Engine, agent: &str) {
        if self.n != self.written {
            engine.store.put_agent_seen(agent, self.n);
            self.written = self.n;
            self.at = tokio::time::Instant::now();
        }
    }
}

/// One connection to the agent's driver, followed until it closes. Whether following is over: the agent ended or was
/// removed.
async fn follow_connection(engine: &Arc<Engine>, agent: &str, seen: &mut Seen) -> bool {
    let Ok(stream) = UnixStream::connect(socket(agent)).await else { return false };
    let (reader, mut writer) = stream.into_split();
    let hello = json!({ "type": "hello", "protocol": 1, "since": seen.n });
    if writer.write_all(format!("{hello}\n").as_bytes()).await.is_err() {
        return false;
    }
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(frame) = serde_json::from_str::<Value>(&line) else { continue };
        let event = &frame["event"];
        if let Some(n) = event["n"].as_u64() {
            seen.n = n;
        }
        keep_approval(engine, agent, &frame);
        let turn = frame["type"] == "event" && event["kind"] == "turn";
        // Only these can change the record (`apply`): the rest, a reply streaming above all, leave the store alone.
        let changes = frame["type"] == "state" || turn || (frame["type"] == "event" && event["kind"] == "tool");
        let mut saved = false;
        if changes {
            let Some(mut record) = engine.store.agent(agent) else { return true };
            if record.state == AgentState::Ended {
                return true;
            }
            if turn && event["state"] == "started" {
                // The folder as the turn finds it, kept for what the turn changes: taken on a thread of its own.
                crate::git::turn::begins(&folder(engine, agent), workplace(&record), event["at"].as_str());
            }
            if apply(&mut record, &frame) {
                keep(engine, &mut record);
                saved = true;
            }
        }
        if turn || saved || seen.at.elapsed() >= SEEN_EVERY {
            seen.write(engine, agent);
        }
    }
    false
}

/// How long ending an agent waits for the turn it is in to end as cancelled, before its driver is stopped anyway.
const CANCEL_WITHIN: Duration = Duration::from_secs(10);

/// The turn the agent's conversation is in stopped, as the person's Stop does, so the conversation's log has it ended as
/// cancelled: a driver stopped mid-turn leaves it open, for the next one to continue. Whether the conversation went
/// idle, with nothing waiting, within `CANCEL_WITHIN`.
pub async fn cancel_turn(engine: &Engine, agent: &str) -> bool {
    let cancelled = async {
        let Ok(stream) = UnixStream::connect(socket(agent)).await else { return false };
        let (reader, mut writer) = stream.into_split();
        let hello = json!({ "type": "hello", "protocol": 1, "since": engine.store.agent_seen(agent) });
        let cancel = json!({ "type": "cancel" });
        if writer.write_all(format!("{hello}\n{cancel}\n").as_bytes()).await.is_err() {
            return false;
        }
        let mut lines = BufReader::new(reader).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(frame) = serde_json::from_str::<Value>(&line) else { continue };
            let state = &frame["state"];
            if frame["type"] == "state" && state["turn"] == "idle" && state["approval"].is_null() {
                return true;
            }
        }
        false
    };
    tokio::time::timeout(CANCEL_WITHIN, cancelled).await.unwrap_or(false)
}

/// As the engine starts: every agent with work in flight (starting, in a turn, or waiting on the person) has its driver
/// found again, or started again (after the computer restarted), and followed; its host continues a turn that was cut
/// off. An idle agent whose driver outlived the engine is followed; one whose driver didn't is left until its
/// conversation is opened. A terminal agent has no driver: its program's holder outlived the engine, and its own
/// watcher follows it (`terminal_agents`).
pub async fn pick_up(engine: Arc<Engine>) {
    for mut agent in engine.store.agents() {
        if agent.command.is_some() {
            continue;
        }
        match agent.state {
            AgentState::Starting | AgentState::Running | AgentState::WaitingUser => {
                match ensure(&engine, &agent).await {
                    Ok(()) => follow(engine.clone(), agent.id.clone()),
                    Err(why) if agent.state == AgentState::Starting => {
                        agent.state = AgentState::Failed;
                        agent.reason = Some(why);
                        keep(&engine, &mut agent);
                    }
                    Err(why) => eprintln!("murmello-engine: {} couldn't be started again: {why}", agent.id),
                }
            }
            AgentState::Idle if answers(&agent.id).await => follow(engine.clone(), agent.id.clone()),
            _ => {}
        }
    }
}

/// An agent's own folder removed with it: its conversation, its driver's configuration and log.
pub fn remove(engine: &Engine, agent: &str) {
    let _ = std::fs::remove_dir_all(folder(engine, agent));
}
