use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::net::unix::OwnedReadHalf;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc, watch};

use crate::api::Engine;
use crate::model::{AgentRecord, AgentState, ComputerState, ComputerUse};
use crate::terminals::{frame, read_frame};

const TAKERS: [&str; 3] = ["claude", "codex", "opencode"];
const CONVERSATIONS: [&str; 1] = ["claude-code"];
const SETTING: &str = "computer";
const WORDS: u8 = 1;
const PICTURE: u8 = 2;
const STEPS: usize = 200;
const LONG: usize = 240;
const SAID: usize = 256;
const SETTLES: Duration = Duration::from_secs(6);
const ASKED_WITHIN: Duration = Duration::from_secs(10);
const TOOL_WITHIN: u64 = 120;
const SERVER: &str = "computer";
const OWN_SERVER: &str = "mcp__computer-use";

#[derive(Clone, Default, Serialize, Deserialize)]
struct Choices {
    on: bool,
    #[serde(default)]
    without: BTreeSet<String>,
}

#[derive(Clone, Serialize)]
pub struct Window {
    app: String,
    title: String,
    width: f64,
    height: f64,
    radius: f64,
}

#[derive(Clone, Copy, Serialize)]
pub struct Pointer {
    x: f64,
    y: f64,
}

#[derive(Clone, Serialize)]
pub struct Step {
    n: u64,
    at: String,
    app: String,
    kind: String,
    what: String,
    value: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct Question {
    id: u64,
    app: String,
}

struct Link {
    say: mpsc::UnboundedSender<Value>,
    running: bool,
    asking: Option<Question>,
}

struct Live {
    links: BTreeMap<u64, Link>,
    front: u64,
    window: Option<Window>,
    pointer: Option<Pointer>,
    steps: VecDeque<Step>,
    count: u64,
    held: bool,
    paused: bool,
    working: bool,
    runs: u64,
    said: broadcast::Sender<Arc<Value>>,
    picture: watch::Sender<Option<Arc<Vec<u8>>>>,
}

impl Default for Live {
    fn default() -> Live {
        Live {
            links: BTreeMap::new(),
            front: 0,
            window: None,
            pointer: None,
            steps: VecDeque::new(),
            count: 0,
            held: false,
            paused: false,
            working: false,
            runs: 0,
            said: broadcast::channel(SAID).0,
            picture: watch::Sender::new(None),
        }
    }
}

impl Live {
    fn question(&self) -> Option<&Question> {
        self.links.values().find_map(|link| link.asking.as_ref())
    }

    fn running(&self) -> bool {
        self.links.values().any(|link| link.running)
    }

    fn tell(&self, words: &Value) {
        for link in self.links.values() {
            let _ = link.say.send(words.clone());
        }
    }

    fn say(&self, words: Value) {
        let _ = self.said.send(Arc::new(words));
    }

    fn summary(&self) -> Option<ComputerUse> {
        let app = self.question().map(|asked| asked.app.clone());
        let app = app.or_else(|| self.window.as_ref().map(|window| window.app.clone()))?;
        let state = if self.question().is_some() {
            ComputerState::Asking
        } else if self.held {
            ComputerState::Stopped
        } else if self.paused {
            ComputerState::Paused
        } else if self.working {
            ComputerState::Working
        } else {
            ComputerState::Resting
        };
        Some(ComputerUse { app, state })
    }
}

pub struct Computer {
    choices: Mutex<Choices>,
    live: Mutex<HashMap<String, Live>>,
    links: std::sync::atomic::AtomicU64,
    socket: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Hour,
    Always,
    No,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Accessibility,
    Screen,
}

pub struct Watching {
    pub first: Vec<Value>,
    pub said: broadcast::Receiver<Arc<Value>>,
    pub picture: watch::Receiver<Option<Arc<Vec<u8>>>>,
}

fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn short(value: &Value) -> String {
    let text = value.as_str().unwrap_or("");
    if text.chars().count() <= LONG { text.to_owned() } else { text.chars().take(LONG).chain(['…']).collect() }
}

fn number(value: &Value) -> f64 {
    value.as_f64().filter(|each| each.is_finite()).unwrap_or(0.0).clamp(0.0, 20_000.0)
}

pub fn program() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    if let Some(path) = std::env::var_os("MURMELLO_COMPUTER") {
        return Some(PathBuf::from(path));
    }
    crate::places::shipped("murmello-computer", "computer/target/release/murmello-computer")
}

fn socket_for(data: &Path) -> PathBuf {
    let full = std::path::absolute(data).unwrap_or_else(|_| data.to_path_buf());
    let mark = Sha256::digest(full.as_os_str().as_encoded_bytes());
    let mark = u64::from_be_bytes(mark[..8].try_into().expect("eight bytes"));
    crate::places::sockets().join(format!("computer-{mark:016x}.sock"))
}

impl Computer {
    pub fn open(store: &crate::store::Store, data: &Path) -> Computer {
        let choices = store.setting(SETTING).and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default();
        Computer {
            choices: Mutex::new(choices),
            live: Mutex::default(),
            links: std::sync::atomic::AtomicU64::new(1),
            socket: socket_for(data),
        }
    }

    pub fn on(&self) -> bool {
        held(&self.choices).on
    }

    pub fn given_to(&self, agent: &str) -> bool {
        let choices = held(&self.choices);
        choices.on && !choices.without.contains(agent)
    }

    fn access(&self, agent: &AgentRecord, live: &Live) -> Value {
        json!({
            "type": "access",
            "on": self.given_to(&agent.id) && !agent.sandbox,
            "held": live.held,
            "paused": live.paused,
            "name": agent.name,
        })
    }

    pub fn summary(&self, agent: &str) -> Option<ComputerUse> {
        held(&self.live).get(agent).and_then(Live::summary)
    }

    fn state(&self, agent: &str, live: &Live) -> Value {
        json!({
            "type": "state",
            "on": self.on(),
            "allowed": !held(&self.choices).without.contains(agent),
            "available": program().is_some(),
            "linked": !live.links.is_empty(),
            "running": live.running(),
            "state": live.summary().map(|now| now.state),
            "window": live.window,
            "pointer": live.pointer,
            "asking": live.question(),
        })
    }

    pub fn watch(&self, agent: &str) -> Watching {
        let mut all = held(&self.live);
        let live = all.entry(agent.to_owned()).or_default();
        let watching = Watching {
            first: vec![self.state(agent, live), json!({ "type": "steps", "steps": live.steps })],
            said: live.said.subscribe(),
            picture: live.picture.subscribe(),
        };
        live.tell(&json!({ "type": "watch", "on": true }));
        watching
    }

    pub fn now(&self, agent: &str) -> Value {
        let mut all = held(&self.live);
        self.state(agent, all.entry(agent.to_owned()).or_default())
    }

    pub fn unwatch(&self, agent: &str) {
        if let Some(live) = held(&self.live).get(agent)
            && live.picture.receiver_count() == 0
        {
            live.tell(&json!({ "type": "watch", "on": false }));
        }
    }

    fn joins(&self, agent: &AgentRecord, say: mpsc::UnboundedSender<Value>) -> u64 {
        let id = self.links.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut all = held(&self.live);
        let live = all.entry(agent.id.clone()).or_default();
        let _ = say.send(self.access(agent, live));
        if live.picture.receiver_count() > 0 {
            let _ = say.send(json!({ "type": "watch", "on": true }));
        }
        live.links.insert(id, Link { say, running: false, asking: None });
        live.say(self.state(&agent.id, live));
        id
    }

    fn leaves(&self, agent: &str, link: u64) {
        let mut all = held(&self.live);
        let Some(live) = all.get_mut(agent) else { return };
        live.links.remove(&link);
        live.working = live.working && live.running();
        live.say(self.state(agent, live));
    }

    fn pictured(&self, agent: &str, link: u64, bytes: Vec<u8>) {
        if let Some(live) = held(&self.live).get(agent)
            && live.front == link
        {
            live.picture.send_replace(Some(Arc::new(bytes)));
        }
    }

    fn heard(&self, agent: &str, link: u64, words: &Value) -> Heard {
        let mut all = held(&self.live);
        let Some(live) = all.get_mut(agent) else { return Heard::Nothing };
        let kind = words["type"].as_str().unwrap_or("");
        match kind {
            "window" => {
                let before = live.window.as_ref().map_or(0.0, |window| window.radius);
                let radius = words["radius"].as_f64().map_or(before, |radius| radius.clamp(0.0, 60.0));
                if live.window.as_ref().is_none_or(|window| words["app"] != window.app.as_str()) {
                    live.pointer = None;
                }
                live.front = link;
                live.window = Some(Window {
                    app: short(&words["app"]),
                    title: short(&words["title"]),
                    width: number(&words["width"]),
                    height: number(&words["height"]),
                    radius,
                });
            }
            "round" => {
                if let Some(window) = live.window.as_mut().filter(|_| live.front == link) {
                    window.radius = number(&words["radius"]).min(60.0);
                }
            }
            "pointer" => {
                let (x, y) = (number(&words["x"]), number(&words["y"]));
                live.pointer = Some(Pointer { x, y });
                live.say(json!({ "type": "pointer", "x": x, "y": y, "press": words["press"] == true }));
                return Heard::Nothing;
            }
            "step" => {
                live.count += 1;
                let step = Step {
                    n: live.count,
                    at: crate::now(),
                    app: short(&words["app"]),
                    kind: short(&words["kind"]),
                    what: short(&words["what"]),
                    value: words["value"].is_string().then(|| short(&words["value"])),
                };
                live.say(json!({ "type": "steps", "steps": [step] }));
                live.steps.push_back(step);
                while live.steps.len() > STEPS {
                    live.steps.pop_front();
                }
                return Heard::Nothing;
            }
            "run" => {
                let on = words["on"] == true;
                if let Some(link) = live.links.get_mut(&link) {
                    link.running = on;
                }
                if on {
                    live.working = true;
                    live.runs += 1;
                }
            }
            "ask" => {
                if let (Some(id), Some(link)) = (words["id"].as_u64(), live.links.get_mut(&link)) {
                    link.asking = Some(Question { id, app: short(&words["app"]) });
                }
            }
            "asked" => {
                if let Some(link) = live.links.get_mut(&link) {
                    link.asking = None;
                }
            }
            "stop" => return Heard::Stop,
            "resume" => return Heard::Resume,
            _ => return Heard::Nothing,
        }
        live.say(self.state(agent, live));
        if kind == "run" && !live.running() { Heard::Rests(live.runs) } else { Heard::Changed }
    }

    fn settles(&self, agent: &str, runs: u64) {
        let mut all = held(&self.live);
        if let Some(live) = all.get_mut(agent)
            && live.runs == runs
            && !live.running()
        {
            live.working = false;
            live.say(self.state(agent, live));
        }
    }

    fn turn(&self, agent: &AgentRecord, with: impl FnOnce(&mut Live)) {
        let mut all = held(&self.live);
        let live = all.entry(agent.id.clone()).or_default();
        with(live);
        live.tell(&self.access(agent, live));
        live.say(self.state(&agent.id, live));
    }

    fn rests(&self, agent: &str) {
        if let Some(live) = held(&self.live).get_mut(agent) {
            live.tell(&json!({ "type": "rest" }));
            live.working = live.running();
            live.say(self.state(agent, live));
        }
    }

    fn forget(&self, agent: &str) {
        held(&self.live).remove(agent);
    }

    fn removed(&self, store: &crate::store::Store, agent: &str) {
        self.forget(agent);
        let mut choices = held(&self.choices);
        if choices.without.remove(agent) {
            store.put_setting(SETTING, &serde_json::to_string(&*choices).unwrap_or_default());
        }
    }

    pub fn shows(&self, agent: &str) {
        if let Some(live) = held(&self.live).get(agent)
            && let Some(link) = live.links.get(&live.front)
        {
            let _ = link.say.send(json!({ "type": "show" }));
        }
    }

    pub fn answers(&self, agent: &str, id: u64, answer: Answer) -> bool {
        let answer = match answer {
            Answer::Hour => "hour",
            Answer::Always => "always",
            Answer::No => "no",
        };
        held(&self.live).get(agent).is_some_and(|live| {
            live.links
                .values()
                .find(|link| link.asking.as_ref().is_some_and(|asked| asked.id == id))
                .is_some_and(|link| link.say.send(json!({ "type": "answer", "id": id, "answer": answer })).is_ok())
        })
    }

    fn linked(&self) -> Vec<String> {
        held(&self.live).keys().cloned().collect()
    }
}

enum Heard {
    Nothing,
    Changed,
    Rests(u64),
    Stop,
    Resume,
}

pub async fn shown(engine: &Engine, id: &str) {
    let _alone = crate::terminal_agents::lock().await;
    let Some(mut agent) = engine.store.agent(id) else { return };
    let now = engine.computer.summary(id);
    if agent.computer != now {
        agent.computer = now;
        agent.revision = engine.store.next_revision();
        agent.updated_at = crate::now();
        engine.store.put_agent(&agent);
        engine.events.agent(&agent);
    }
}

pub async fn set(engine: &Engine, on: bool) {
    let kept = {
        let mut choices = held(&engine.computer.choices);
        choices.on = on;
        serde_json::to_string(&*choices).unwrap_or_default()
    };
    engine.store.put_setting(SETTING, &kept);
    for id in engine.computer.linked() {
        if let Some(agent) = engine.store.agent(&id) {
            engine.computer.turn(&agent, |_| {});
            shown(engine, &id).await;
        }
    }
}

pub async fn set_for(engine: &Engine, agent: &AgentRecord, on: bool) {
    let kept = {
        let mut choices = held(&engine.computer.choices);
        if on {
            choices.without.remove(&agent.id);
        } else {
            choices.without.insert(agent.id.clone());
        }
        serde_json::to_string(&*choices).unwrap_or_default()
    };
    engine.store.put_setting(SETTING, &kept);
    engine.computer.turn(agent, |_| {});
    shown(engine, &agent.id).await;
}

pub async fn stop(engine: &Engine, agent: &AgentRecord) {
    engine.computer.turn(agent, |live| {
        live.held = true;
        live.paused = false;
        live.working = false;
        live.tell(&json!({ "type": "stop" }));
    });
    shown(engine, &agent.id).await;
}

pub async fn pause(engine: &Engine, agent: &AgentRecord, on: bool) {
    engine.computer.turn(agent, |live| live.paused = on);
    shown(engine, &agent.id).await;
}

pub async fn go_on(engine: &Engine, id: &str) {
    let stopped = held(&engine.computer.live).get(id).is_some_and(|live| live.held);
    if stopped && let Some(agent) = engine.store.agent(id) {
        engine.computer.turn(&agent, |live| live.held = false);
        shown(engine, id).await;
    }
}

fn in_turn(engine: &Engine, id: &str) -> bool {
    engine.store.agent(id).is_some_and(|agent| matches!(agent.state, AgentState::Running | AgentState::WaitingUser))
}

pub fn agents(engine: &Engine) -> Vec<Value> {
    let agents = engine.store.agents();
    let live = held(&engine.computer.live);
    let choices = held(&engine.computer.choices);
    agents
        .iter()
        .filter(|agent| agent.state != AgentState::Ended)
        .map(|agent| {
            json!({
                "id": agent.id,
                "on": !choices.without.contains(&agent.id),
                "able": able(agent),
                "linked": live.get(&agent.id).is_some_and(|live| !live.links.is_empty()),
            })
        })
        .collect()
}

fn able(agent: &AgentRecord) -> bool {
    let takes = match agent.command.as_deref() {
        Some(command) => word_in(command).is_some_and(|word| named(&word).is_some_and(|name| TAKERS.contains(&name))),
        None => CONVERSATIONS.contains(&agent.runtime.kind.as_str()),
    };
    takes && !agent.sandbox
}

fn servers(engine: &Engine, agent: &AgentRecord) -> Option<(PathBuf, BTreeMap<&'static str, String>)> {
    if !engine.computer.on() || agent.sandbox {
        return None;
    }
    let data = std::path::absolute(&engine.data).ok()?;
    let environment = BTreeMap::from([
        ("MURMELLO_COMPUTER_LINK", engine.computer.socket.to_string_lossy().into_owned()),
        ("MURMELLO_AGENT", agent.id.clone()),
        ("MURMELLO_ENGINE_DATA", data.to_string_lossy().into_owned()),
    ]);
    Some((program()?, environment))
}

pub fn server(engine: &Engine, agent: &AgentRecord) -> Option<Value> {
    let (program, environment) = servers(engine, agent)?;
    Some(json!({ "command": program, "args": ["mcp"], "env": environment }))
}

struct Extra {
    flags: Vec<String>,
    environment: Option<(&'static str, String)>,
}

async fn extra(engine: &Engine, agent: &AgentRecord, word: &str) -> Option<Extra> {
    let (program, environment) = servers(engine, agent)?;
    match named(word)? {
        "claude" => {
            let folder = crate::drivers::folder(engine, &agent.id);
            let file = folder.join("tools.json");
            let words = json!({ "mcpServers": { SERVER: server(engine, agent)? } });
            std::fs::create_dir_all(&folder).ok()?;
            crate::drivers::write_private(&file, words.to_string().as_bytes()).ok()?;
            let file = std::path::absolute(file).ok()?;
            let flags = vec![format!("--disallowedTools={OWN_SERVER}"), format!("--mcp-config={}", file.display())];
            Some(Extra { flags, environment: None })
        }
        "codex" => {
            let environment: Vec<String> =
                environment.iter().map(|(name, value)| format!("{name}={}", json!(value))).collect();
            let table = format!(
                "mcp_servers.{SERVER}={{command={},args=[\"mcp\"],env={{{}}},tool_timeout_sec={TOOL_WITHIN}}}",
                json!(program),
                environment.join(",")
            );
            Some(Extra { flags: vec!["-c".to_owned(), table], environment: None })
        }
        "opencode" => {
            let words = json!({ "mcp": { SERVER: {
                "type": "local",
                "command": [program, "mcp"],
                "environment": environment,
                "enabled": true,
                "timeout": TOOL_WITHIN * 1000,
            } } });
            let flags = if shares_a_server(word).await { vec!["--standalone".to_owned()] } else { Vec::new() };
            Some(Extra { flags, environment: Some(("OPENCODE_CONFIG_CONTENT", words.to_string())) })
        }
        _ => None,
    }
}

async fn shares_a_server(word: &str) -> bool {
    let asked = tokio::process::Command::new(word)
        .arg("--version")
        .env("PATH", crate::runtimes::person_path().await)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let Ok(Ok(said)) = tokio::time::timeout(ASKED_WITHIN, asked).await else { return false };
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    let version = said.trim().rsplit(' ').next().unwrap_or("").trim_start_matches('v');
    version.split('.').next().and_then(|major| major.parse::<u32>().ok()).is_some_and(|major| major >= 2)
}

fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|each| each.is_ascii_alphanumeric() || each == '_')
    })
}

fn program_in(line: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    loop {
        from += line[from..].len() - line[from..].trim_start().len();
        let rest = &line[from..];
        let mut quote = None;
        let end = rest.find(|each: char| match quote {
            Some(open) => {
                if each == open {
                    quote = None;
                }
                false
            }
            None if each == '\'' || each == '"' => {
                quote = Some(each);
                false
            }
            None => each.is_whitespace() || ";|&()<>".contains(each),
        });
        let end = end.unwrap_or(rest.len());
        let word = &rest[..end];
        if word.is_empty() {
            return None;
        }
        if !is_assignment(word) {
            return Some((from, from + end));
        }
        from += end;
    }
}

fn named(word: &str) -> Option<&str> {
    Path::new(word.trim_matches(['\'', '"'])).file_name()?.to_str()
}

fn line_of(command: &[String]) -> Option<(&str, (usize, usize))> {
    match command {
        [shell, flag, line] if flag == "-c" && shell.ends_with("sh") => program_in(line).map(|at| (line.as_str(), at)),
        _ => None,
    }
}

fn word_in(command: &[String]) -> Option<String> {
    line_of(command).map(|(line, (from, to))| line[from..to].to_owned()).or_else(|| command.first().cloned())
}

pub async fn given(engine: &Engine, agent: &AgentRecord, command: &[String]) -> Vec<String> {
    let mut given = command.to_vec();
    let line = line_of(command);
    let Some(more) = (match word_in(command) {
        Some(word) => extra(engine, agent, &word).await,
        None => None,
    }) else {
        return given;
    };
    match line {
        Some((line, (_, to))) => {
            let flags: Vec<String> = more.flags.iter().map(|flag| quoted(flag)).collect();
            let space = if flags.is_empty() { "" } else { " " };
            given[2] = format!("{}{space}{}{}", &line[..to], flags.join(" "), &line[to..]);
        }
        None => {
            given.splice(1..1, more.flags);
        }
    }
    if let Some((name, value)) = more.environment {
        given.splice(0..0, ["/usr/bin/env".to_owned(), format!("{name}={value}")]);
    }
    given
}

async fn follow(engine: Arc<Engine>, stream: UnixStream) {
    let (mut reading, mut writing) = stream.into_split();
    let Ok(Some((WORDS, hello))) = read_frame(&mut reading).await else { return };
    let Ok(hello) = serde_json::from_slice::<Value>(&hello) else { return };
    let id = hello["agent"].as_str().filter(|id| hello["type"] == "hello" && crate::ids::is_agent(id));
    let Some(agent) = id.and_then(|id| engine.store.agent(id)).filter(|agent| agent.state != AgentState::Ended) else {
        return;
    };
    let (say, mut said) = mpsc::unbounded_channel::<Value>();
    let link = engine.computer.joins(&agent, say);
    let writer = tokio::spawn(async move {
        while let Some(words) = said.recv().await {
            if writing.write_all(&frame(WORDS, words.to_string().as_bytes())).await.is_err() {
                return;
            }
        }
    });
    listen(&engine, &agent.id, link, &mut reading).await;
    engine.computer.leaves(&agent.id, link);
    shown(&engine, &agent.id).await;
    writer.abort();
}

async fn listen(engine: &Arc<Engine>, id: &str, link: u64, reading: &mut OwnedReadHalf) {
    while let Ok(Some((kind, bytes))) = read_frame(reading).await {
        if kind == PICTURE {
            engine.computer.pictured(id, link, bytes);
            continue;
        }
        let Ok(words) = serde_json::from_slice::<Value>(&bytes) else { continue };
        match engine.computer.heard(id, link, &words) {
            Heard::Nothing => {}
            Heard::Changed => shown(engine, id).await,
            Heard::Rests(runs) => {
                let (engine, id) = (engine.clone(), id.to_owned());
                tokio::spawn(async move {
                    tokio::time::sleep(SETTLES).await;
                    if in_turn(&engine, &id) {
                        return;
                    }
                    engine.computer.settles(&id, runs);
                    shown(&engine, &id).await;
                });
            }
            Heard::Stop | Heard::Resume => {
                let Some(agent) = engine.store.agent(id) else { return };
                if words["type"] == "stop" {
                    stop(engine, &agent).await;
                } else {
                    pause(engine, &agent, false).await;
                }
            }
        }
    }
}

pub fn start(engine: &Arc<Engine>) {
    for mut agent in engine.store.agents() {
        if agent.computer.take().is_some() {
            engine.store.put_agent(&agent);
        }
    }
    if program().is_none() {
        return;
    }
    let socket = &engine.computer.socket;
    if let Some(folder) = socket.parent() {
        use std::os::unix::fs::DirBuilderExt as _;
        let _ = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder);
    }
    let _ = std::fs::remove_file(socket);
    let listener = match UnixListener::bind(socket) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("murmello-engine: computer use can't be reached at {}: {error}", socket.display());
            return;
        }
    };
    let accepting = engine.clone();
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => drop(tokio::spawn(follow(accepting.clone(), stream))),
                Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    });
    let engine = engine.clone();
    let mut events = engine.events.subscribe();
    tokio::spawn(async move {
        loop {
            let said = match events.recv().await {
                Ok(said) => said,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            let id = said.frame["agent"]["id"].as_str().or_else(|| said.frame["id"].as_str()).unwrap_or("");
            match said.frame["type"].as_str().unwrap_or("") {
                "agent.turn.started" => go_on(&engine, id).await,
                "agent.turn.ended" | "agent.failed" => {
                    engine.computer.rests(id);
                    shown(&engine, id).await;
                }
                "agent.ended" => engine.computer.forget(id),
                "agent.removed" => engine.computer.removed(&engine.store, id),
                _ => {}
            }
        }
    });
}

#[derive(Serialize)]
pub struct Permissions {
    pub accessibility: bool,
    pub screen: bool,
}

pub async fn permissions(ask: Option<Permission>) -> Option<Permissions> {
    let mut command = tokio::process::Command::new(program()?);
    command.arg("permissions").stdin(std::process::Stdio::null()).kill_on_drop(true);
    match ask {
        Some(Permission::Accessibility) => drop(command.arg("accessibility")),
        Some(Permission::Screen) => drop(command.arg("screen")),
        None => {}
    }
    let said = tokio::time::timeout(ASKED_WITHIN, command.output()).await.ok()?.ok()?;
    let said: Value = serde_json::from_slice(&said.stdout).ok()?;
    let now = Permissions { accessibility: said["accessibility"] == true, screen: said["screen"] == true };
    let (missing, pane) = match ask {
        Some(Permission::Accessibility) => (!now.accessibility, "Privacy_Accessibility"),
        Some(Permission::Screen) => (!now.screen, "Privacy_ScreenCapture"),
        None => (false, ""),
    };
    if missing {
        let pane = format!("x-apple.systempreferences:com.apple.preference.security?{pane}");
        let _ = tokio::process::Command::new("/usr/bin/open").arg(pane).status().await;
    }
    Some(now)
}

#[derive(Serialize, Deserialize)]
struct Allowed {
    name: String,
    until: u64,
}

#[derive(Serialize)]
pub struct AllowedApp {
    id: String,
    name: String,
    until: Option<String>,
}

const FOREVER: u64 = 1 << 52;

fn allowed_file(engine: &Engine) -> PathBuf {
    engine.data.join("computer").join("apps.json")
}

fn allowed(engine: &Engine) -> BTreeMap<String, Allowed> {
    std::fs::read(allowed_file(engine)).ok().and_then(|kept| serde_json::from_slice(&kept).ok()).unwrap_or_default()
}

pub fn apps(engine: &Engine) -> Vec<AllowedApp> {
    let now = jiff::Timestamp::now().as_second();
    let mut apps: Vec<AllowedApp> = allowed(engine)
        .into_iter()
        .filter_map(|(id, app)| {
            let until = i64::try_from(app.until).unwrap_or(i64::MAX);
            let until = if app.until >= FOREVER {
                None
            } else if until > now {
                Some(jiff::Timestamp::from_second(until).ok()?.to_string())
            } else {
                return None;
            };
            Some(AllowedApp { id, name: app.name, until })
        })
        .collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
    apps
}

pub fn disallow(engine: &Engine, id: &str) -> bool {
    let mut all = allowed(engine);
    if all.remove(id).is_none() {
        return false;
    }
    let words = serde_json::to_vec_pretty(&all).unwrap_or_default();
    crate::drivers::write_private(&allowed_file(engine), &words).is_ok()
}
