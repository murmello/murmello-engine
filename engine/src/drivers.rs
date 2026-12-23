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

const DRIVER_WITHIN: Duration = Duration::from_secs(30);

pub fn folder(engine: &Engine, agent: &str) -> PathBuf {
    engine.data.join("agents").join(agent)
}

pub fn socket(agent: &str) -> PathBuf {
    crate::places::sockets().join(format!("{agent}.sock"))
}

fn drivers_program() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("MURMELLO_DRIVERS") {
        return Some(PathBuf::from(path));
    }
    crate::places::shipped("drivers/main.mjs", "drivers/dist/main.mjs")
}

const NODE_MAJOR: u64 = 22;

static NODE: Mutex<Option<PathBuf>> = Mutex::new(None);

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

static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

pub fn launch_folder(agent: &AgentRecord) -> PathBuf {
    match &agent.worktree {
        Some(worktree) if !worktree.adopted => PathBuf::from(&worktree.path),
        _ => PathBuf::from(&agent.folder),
    }
}

pub fn workplace(agent: &AgentRecord) -> PathBuf {
    agent.worktree.as_ref().map_or_else(|| PathBuf::from(&agent.folder), |worktree| PathBuf::from(&worktree.path))
}

static ALONE: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Mutex::default);

pub type Alone = tokio::sync::OwnedMutexGuard<()>;

async fn alone(agent: &str) -> Alone {
    let one = ALONE.lock().unwrap_or_else(PoisonError::into_inner).entry(agent.to_owned()).or_default().clone();
    one.lock_owned().await
}

pub async fn ensure(engine: &Engine, agent: &AgentRecord) -> Result<(), String> {
    use std::os::unix::process::CommandExt as _;
    if answers(&agent.id).await {
        return Ok(());
    }
    let _alone = alone(&agent.id).await;
    if answers(&agent.id).await {
        return Ok(());
    }
    let agent = &engine.store.agent(&agent.id).ok_or("agent_not_found")?;
    if agent.state == AgentState::Ended {
        return Err("ended".into());
    }
    stop_recorded(engine, &agent.id).await;
    let known = runtimes::known(&agent.runtime.kind).ok_or("runtime_missing")?;
    let runtime = runtimes::get(&agent.runtime.kind).await.ok_or("runtime_missing")?;
    let program = runtime.program.clone().filter(|_| runtime.usable()).ok_or("runtime_missing")?;
    let (driver, arguments) = command(&known.driver).await?;
    let folder = folder(engine, &agent.id);
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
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
    let person = runtimes::person_environment().await.iter().map(|(name, value)| (name.clone(), value.clone()));
    let mut environment: serde_json::Map<String, Value> = std::env::vars()
        .chain(person)
        .filter(|(name, _)| !name.starts_with("MURMELLO_"))
        .map(|(name, value)| (name, json!(value)))
        .collect();
    environment.insert("PATH".into(), json!(runtimes::person_path().await));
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
        "engine": { "file": announced, "token": token },
        "modes": known.modes,
        "defaultMode": known.default_mode,
        "sandbox": agent.sandbox.then_some(true),
        "workspace": (agent.profile.as_deref() == Some(crate::profiles::WORKSPACE)).then_some(true),
        "models": offered,
        "computer": crate::computer::server(engine, agent),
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

pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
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

fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, without_nulls(v))).collect())
        }
        other => other,
    }
}

pub async fn stop(engine: &Engine, agent: &str) -> Alone {
    let held = alone(agent).await;
    stop_recorded(engine, agent).await;
    held
}

async fn stop_recorded(engine: &Engine, agent: &str) {
    use nix::sys::signal::{Signal, killpg};
    let recorded = folder(engine, agent).join("driver.pid");
    if let Some(group) = recorded_host(&recorded, agent).await {
        let _ = killpg(group, Signal::SIGTERM);
        for _ in 0..50 {
            if !answers(agent).await && killpg(group, None).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let _ = killpg(group, Signal::SIGKILL);
        for _ in 0..20 {
            if killpg(group, None).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    let _ = std::fs::remove_file(recorded);
    if !answers(agent).await {
        let _ = std::fs::remove_file(socket(agent));
    }
}

async fn recorded_host(recorded: &std::path::Path, agent: &str) -> Option<nix::unistd::Pid> {
    let pid = std::fs::read_to_string(recorded).ok()?.trim().parse::<i32>().ok().filter(|pid| *pid > 1)?;
    let group = nix::unistd::Pid::from_raw(pid);
    nix::sys::signal::killpg(group, None).ok()?;
    let asked =
        tokio::process::Command::new("ps").args(["-ww", "-o", "command=", "-p", &pid.to_string()]).output().await;
    let another = asked.is_ok_and(|said| {
        let command = String::from_utf8_lossy(&said.stdout);
        !command.trim().is_empty() && !command.contains(&format!("{agent}/driver.json"))
    });
    (!another).then_some(group)
}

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

fn keep(engine: &Engine, record: &mut AgentRecord) {
    record.revision = engine.store.next_revision();
    record.updated_at = crate::now();
    engine.store.put_agent(record);
    engine.events.agent(record);
}

static FOLLOWED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn take(agent: &str) -> bool {
    FOLLOWED.lock().unwrap_or_else(PoisonError::into_inner).insert(agent.to_owned())
}

fn leave(agent: &str) {
    FOLLOWED.lock().unwrap_or_else(PoisonError::into_inner).remove(agent);
}

const LOOK_AGAIN_AFTER: Duration = Duration::from_millis(100);

const SEEN_EVERY: Duration = Duration::from_secs(1);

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
                if let Some(mut record) = engine.store.agent(&agent)
                    && matches!(record.state, AgentState::Running | AgentState::WaitingUser)
                {
                    record.state = AgentState::Idle;
                    record.activity = None;
                    keep(&engine, &mut record);
                }
            }
            leave(&agent);
            if over || !answers(&agent).await || !take(&agent) {
                return;
            }
        }
    });
}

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
        let changes = frame["type"] == "state" || turn || (frame["type"] == "event" && event["kind"] == "tool");
        let mut saved = false;
        if changes {
            let Some(mut record) = engine.store.agent(agent) else { return true };
            if record.state == AgentState::Ended {
                return true;
            }
            if turn && event["state"] == "started" {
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

const CANCEL_WITHIN: Duration = Duration::from_secs(10);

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

pub fn remove(engine: &Engine, agent: &str) {
    let _ = std::fs::remove_dir_all(folder(engine, agent));
}
