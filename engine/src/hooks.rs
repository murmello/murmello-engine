use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt as _;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::events::LIFECYCLE;
use crate::{ids, runtimes};

const LIMIT: Duration = Duration::from_secs(30);
const AT_ONCE: usize = 4;
const LOG_MAX: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Every {
    #[serde(rename = "*")]
    All,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum On {
    Every(Every),
    Named(Vec<String>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub on: On,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub command: Vec<String>,
}

impl Hook {
    fn runs_on(&self, kind: &str, agent: &str) -> bool {
        let named = match &self.on {
            On::Every(Every::All) => true,
            On::Named(kinds) => kinds.iter().any(|named| named == kind),
        };
        named && self.agent.as_deref().is_none_or(|only| only == agent)
    }
}

pub enum Refused {
    Invalid,
    Unwritten(String),
}

pub struct Hooks {
    data: Option<PathBuf>,
    list: RwLock<Vec<Hook>>,
    running: Arc<Semaphore>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    hooks: Vec<Hook>,
}

impl Default for Hooks {
    fn default() -> Self {
        Hooks { data: None, list: RwLock::default(), running: Arc::new(Semaphore::new(AT_ONCE)) }
    }
}

impl Hooks {
    pub fn open(data: &Path) -> Hooks {
        let path = data.join("hooks.json");
        let list = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<File>(&bytes).map_or_else(
                |why| {
                    eprintln!("murmello-engine: {}: {why}", path.display());
                    Vec::new()
                },
                |file| file.hooks,
            ),
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(why) => {
                eprintln!("murmello-engine: {}: {why}", path.display());
                Vec::new()
            }
        };
        Hooks { data: Some(data.to_owned()), list: RwLock::new(list), running: Arc::new(Semaphore::new(AT_ONCE)) }
    }

    pub fn list(&self) -> Vec<Hook> {
        self.list.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub async fn replace(&self, mut hooks: Vec<Hook>) -> Result<Vec<Hook>, Refused> {
        let path = runtimes::person_path().await;
        let mut given = std::collections::HashSet::new();
        for hook in &mut hooks {
            let id = hook.id.get_or_insert_with(ids::hook);
            if !ids::is_hook(id) || !given.insert(id.clone()) {
                return Err(Refused::Invalid);
            }
            if let On::Named(kinds) = &hook.on
                && (kinds.is_empty() || kinds.iter().any(|kind| !LIFECYCLE.contains(&kind.as_str())))
            {
                return Err(Refused::Invalid);
            }
            if hook.agent.as_deref().is_some_and(|agent| !ids::is_agent(agent)) {
                return Err(Refused::Invalid);
            }
            if hook.command.iter().any(|part| part.contains('\0'))
                || hook.command.first().is_none_or(|program| program_of(program, path).is_none())
            {
                return Err(Refused::Invalid);
            }
        }
        let mut list = self.list.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(data) = &self.data {
            write(data, &File { hooks: hooks.clone() }).map_err(Refused::Unwritten)?;
        }
        list.clone_from(&hooks);
        Ok(hooks)
    }

    pub fn fire(&self, kind: &str, agent: &str, frame: &Arc<Value>) {
        let matching: Vec<Hook> = self.list().into_iter().filter(|hook| hook.runs_on(kind, agent)).collect();
        if matching.is_empty() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        for hook in matching {
            let id = hook.id.clone().unwrap_or_default();
            let Ok(permit) = self.running.clone().try_acquire_owned() else {
                log(self.data.as_deref(), &format!("{id} {kind}: dropped, {AT_ONCE} hooks already run"));
                continue;
            };
            runtime.spawn(run(hook, kind.to_owned(), frame.clone(), self.data.clone(), permit));
        }
    }
}

fn program_of(program: &str, path: &str) -> Option<PathBuf> {
    if program.starts_with('/') {
        Some(PathBuf::from(program))
    } else if program.is_empty() || program.contains('/') {
        None
    } else {
        runtimes::find(program, path)
    }
}

async fn run(hook: Hook, kind: String, frame: Arc<Value>, data: Option<PathBuf>, _permit: OwnedSemaphorePermit) {
    let id = hook.id.clone().unwrap_or_default();
    let data = data.as_deref();
    let path = runtimes::person_path().await;
    let Some(program) = hook.command.first().and_then(|program| program_of(program, path)) else {
        log(data, &format!("{id} {kind}: couldn't start: {} isn't on the PATH", hook.command.join(" ")));
        return;
    };
    let (stdout, stderr) = match data.map(output).transpose() {
        Ok(Some((out, err))) => (Stdio::from(out), Stdio::from(err)),
        Ok(None) => (Stdio::null(), Stdio::null()),
        Err(why) => {
            log(data, &format!("{id} {kind}: couldn't start: {why}"));
            return;
        }
    };
    log(data, &format!("{id} {kind}: runs {}", program.display()));
    let mut command = tokio::process::Command::new(&program);
    command
        .args(&hook.command[1..])
        .current_dir(dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")))
        .env("MURMELLO_EVENT", &kind)
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(stderr)
        .process_group(0)
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(why) => {
            log(data, &format!("{id} {kind}: couldn't start {}: {why}", program.display()));
            return;
        }
    };
    let group = child.id().and_then(|pid| i32::try_from(pid).ok());
    let said = match tokio::time::timeout(LIMIT, told(&mut child, &frame)).await {
        Ok(Ok(status)) => format!("{id} {kind}: {status}"),
        Ok(Err(why)) => format!("{id} {kind}: {why}"),
        Err(_) => {
            if let Some(group) = group {
                let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(group), nix::sys::signal::Signal::SIGKILL);
            }
            let _ = child.wait().await;
            format!("{id} {kind}: killed after {} s", LIMIT.as_secs())
        }
    };
    log(data, &said);
}

async fn told(child: &mut tokio::process::Child, frame: &Value) -> std::io::Result<std::process::ExitStatus> {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(frame.to_string().as_bytes()).await;
    }
    child.wait().await
}

static LOG: Mutex<()> = Mutex::new(());

fn log_path(data: &Path) -> PathBuf {
    data.join("hooks.log")
}

fn output(data: &Path) -> std::io::Result<(std::fs::File, std::fs::File)> {
    let file = appended(data)?;
    let again = file.try_clone()?;
    Ok((file, again))
}

fn appended(data: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new().create(true).append(true).mode(0o600).open(log_path(data))
}

fn log(data: Option<&Path>, line: &str) {
    let Some(data) = data else {
        eprintln!("murmello-engine: hook {line}");
        return;
    };
    let _held = LOG.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cut_back(&log_path(data));
    if let Ok(mut file) = appended(data) {
        let _ = writeln!(file, "{} {line}", crate::now());
    }
}

fn cut_back(path: &Path) {
    if std::fs::metadata(path).is_ok_and(|metadata| metadata.len() > LOG_MAX)
        && let Ok(text) = std::fs::read(path)
    {
        let from = text.len().saturating_sub(usize::try_from(LOG_MAX / 2).unwrap_or(usize::MAX));
        let from = text[from..].iter().position(|&byte| byte == b'\n').map_or(from, |at| from + at + 1);
        if let Ok(mut file) = std::fs::OpenOptions::new().write(true).truncate(true).open(path) {
            let _ = file.write_all(&text[from..]);
        }
    }
}

fn write(data: &Path, file: &File) -> Result<(), String> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = data.join("hooks.json");
    let written = path.with_extension("json.new");
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&written)
        .map_err(|error| format!("{}: {error}", written.display()))?;
    let text = serde_json::to_string_pretty(file).map_err(|error| error.to_string())?;
    out.write_all(text.as_bytes()).map_err(|error| error.to_string())?;
    std::fs::rename(&written, &path).map_err(|error| error.to_string())
}
