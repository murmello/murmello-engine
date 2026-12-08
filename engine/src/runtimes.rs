//! The coding agents the engine drives, and what this computer has of each: found as the person's own terminal finds
//! them (on the `PATH` their shell sets, which an app opened from the Finder doesn't have), and asked their version.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::OnceCell;

use crate::model::RuntimeType;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Mode {
    pub id: String,
    pub name: String,
    pub description: String,
}

/// A model a runtime offers, as its installed program says it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The efforts it offers, where its runtime says them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

/// What each installed version offers, once asked (`drivers::models`): by runtime and version, for the engine's life.
type ModelsByVersion = HashMap<(RuntimeType, String), Vec<Model>>;
static MODELS: LazyLock<Mutex<ModelsByVersion>> = LazyLock::new(Mutex::default);

pub fn models_kept(kind: &RuntimeType, version: &str) -> Option<Vec<Model>> {
    MODELS.lock().ok()?.get(&(kind.clone(), version.to_owned())).cloned()
}

pub fn keep_models(kind: &RuntimeType, version: &str, models: Vec<Model>) {
    if let Ok(mut kept) = MODELS.lock() {
        kept.insert((kind.clone(), version.to_owned()), models);
    }
}

/// The program that drives a runtime: the drivers' own (`node main.mjs`), or one `drivers.json` names.
#[derive(Clone, Debug, Default)]
pub enum Driver {
    #[default]
    BuiltIn,
    Program(Vec<String>),
}

impl std::fmt::Display for Driver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Driver::BuiltIn => f.write_str("the drivers' own program"),
            Driver::Program(command) => write!(f, "{}", command.join(" ")),
        }
    }
}

/// A copy of a runtime's program the drivers hold: its version, the program (a full path), and, where it isn't the
/// copy the drivers were built with, what speaks to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copy {
    pub version: String,
    pub program: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
}

/// What the engine knows of a coding agent before looking at this computer, as its driver program says it
/// (`murmello-driver runtimes`).
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Known {
    #[serde(rename = "type")]
    pub kind: RuntimeType,
    pub name: String,
    pub program: String,
    /// The first release of each major its driver speaks: an older one of that major, or another major, is left alone.
    pub drives: Vec<String>,
    pub modes: Vec<Mode>,
    pub default_mode: String,
    /// Whether its driver can confine an agent of it (a sandboxed agent).
    #[serde(default)]
    pub sandbox: bool,
    /// The drivers hold a copy of its program, and the engine runs that one (`updates`), never the person's own. `own`
    /// is the copy the drivers were built with; none where this computer has none.
    #[serde(default)]
    pub own_copy: bool,
    #[serde(default)]
    pub own: Option<Copy>,
    #[serde(skip)]
    pub driver: Driver,
}

impl Known {
    /// Said well enough to drive: a program named plainly, at least one mode, and its default among them.
    fn sound(&self) -> bool {
        !self.name.trim().is_empty()
            && !self.program.is_empty()
            && !self.program.contains('/')
            && !self.modes.is_empty()
            && self.modes.iter().any(|mode| mode.id == self.default_mode)
    }
}

/// The engine's own runtime's id: an agent that is a program in a terminal the engine holds, its state read from what
/// the program reports (`terminal_agents`). No driver is asked of it, and none may take its id.
pub const TERMINAL: &str = "terminal";

/// Every runtime the drivers said as the engine started, for the engine's life; none until `load`.
static KNOWN: OnceCell<Vec<Known>> = OnceCell::const_new();

/// How long a driver program has to say its runtimes.
const SAY_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// The engine's runtimes learned, once: the drivers' own program asked first, then each program `<data>/drivers.json`
/// names (`[{ "command": ["/full/path", "argument", ...] }]`). An id already taken stays with the program that said it
/// first. A program that fails, is slow or says something else adds none; the others still count.
pub async fn load(data: &Path) {
    KNOWN
        .get_or_init(|| async {
            let mut drivers = vec![Driver::BuiltIn];
            drivers.extend(outside_drivers(data));
            // Asked all at once, so a slow program costs the engine's start its wait once, not once each.
            let said = futures_util::future::join_all(drivers.iter().map(ask_runtimes)).await;
            let mut known: Vec<Known> = Vec::new();
            for (driver, runtimes) in drivers.into_iter().zip(said) {
                for runtime in runtimes {
                    if runtime.kind.is_terminal() {
                        eprintln!("murmello-engine: {TERMINAL} is the engine's own; {driver} doesn't replace it");
                        continue;
                    }
                    if known.iter().any(|each| each.kind == runtime.kind) {
                        eprintln!("murmello-engine: {} is driven already; {driver} doesn't replace it", runtime.kind);
                        continue;
                    }
                    known.push(Known { driver: driver.clone(), ..runtime });
                }
            }
            known
        })
        .await;
}

/// The programs `drivers.json` names; none when there is no such file, or it can't be read as one.
fn outside_drivers(data: &Path) -> Vec<Driver> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Named {
        command: Vec<String>,
    }
    let path = data.join("drivers.json");
    let Ok(text) = std::fs::read_to_string(&path) else { return Vec::new() };
    let named = match serde_json::from_str::<Vec<Named>>(&text) {
        Ok(named) => named,
        Err(error) => {
            eprintln!("murmello-engine: {} isn't a list of driver commands: {error}", path.display());
            return Vec::new();
        }
    };
    named
        .into_iter()
        .filter_map(|named| {
            if named.command.first().is_some_and(|program| Path::new(program).is_absolute()) {
                Some(Driver::Program(named.command))
            } else {
                eprintln!("murmello-engine: a driver command in {} doesn't start with a full path", path.display());
                None
            }
        })
        .collect()
}

/// What one driver program says it drives (`<program> runtimes`), each runtime it says soundly.
async fn ask_runtimes(driver: &Driver) -> Vec<Known> {
    #[derive(Deserialize)]
    struct Said {
        runtimes: Vec<Known>,
    }
    let (program, arguments) = match crate::drivers::command(driver).await {
        Ok(command) => command,
        Err(why) => {
            eprintln!("murmello-engine: no runtimes from {driver}: {why}");
            return Vec::new();
        }
    };
    let asked = tokio::time::timeout(
        SAY_WITHIN,
        Command::new(program)
            .args(arguments)
            .arg("runtimes")
            .env("PATH", person_path().await)
            .current_dir(std::env::temp_dir())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let said = match asked {
        Err(_) => Err("it didn't answer in time".to_owned()),
        Ok(Err(error)) => Err(format!("it didn't start: {error}")),
        Ok(Ok(output)) if !output.status.success() => Err(format!("it ended with {}", output.status)),
        Ok(Ok(output)) => serde_json::from_slice::<Said>(&output.stdout).map_err(|error| format!("it said: {error}")),
    };
    match said {
        Ok(said) => said
            .runtimes
            .into_iter()
            .filter(|runtime| {
                let sound = runtime.sound();
                if !sound {
                    eprintln!("murmello-engine: {driver} said {} without a usable program or modes", runtime.kind);
                }
                sound
            })
            .collect(),
        Err(why) => {
            eprintln!("murmello-engine: no runtimes from {driver}: {why}");
            Vec::new()
        }
    }
}

fn registry() -> &'static [Known] {
    KNOWN.get().map_or(&[], Vec::as_slice)
}

/// The runtimes the drivers hold a copy of.
pub fn held() -> impl Iterator<Item = &'static Known> {
    registry().iter().filter(|known| known.own_copy)
}

/// A runtime the engine drives, by its id; none when no driver says it.
pub fn known(kind: &RuntimeType) -> Option<&'static Known> {
    registry().iter().find(|each| each.kind == *kind)
}

/// What an app shows of an agent of a runtime: its conversation, or its terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Surface {
    Conversation,
    Terminal,
}

/// A coding agent as `GET /v1/runtimes` says it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Runtime {
    #[serde(rename = "type")]
    pub kind: RuntimeType,
    pub name: &'static str,
    pub installed: Option<String>,
    pub drives: &'static [String],
    pub modes: &'static [Mode],
    /// None for the terminal runtime, which has no modes.
    pub default_mode: Option<&'static str>,
    /// Whether an agent of it can be made sandboxed.
    pub sandbox: bool,
    /// Its releases, for a runtime the drivers hold a copy of; none for one the person installs.
    pub update: Option<crate::updates::View>,
    pub surface: Surface,
    /// What its installed version offers, once the engine has asked it; empty until then.
    pub models: Vec<Model>,
    #[serde(skip)]
    pub program: Option<PathBuf>,
    /// For a held copy that isn't the one the drivers were built with: what speaks to its program.
    #[serde(skip)]
    pub library: Option<String>,
}

impl Runtime {
    /// Installed at a release its driver speaks.
    pub fn usable(&self) -> bool {
        self.installed.as_deref().is_some_and(|version| speaks(self.drives, version))
    }
}

/// How long the person's shell is given to say its environment.
const SHELL_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// The person's environment as their own terminal has it, read once: what their interactive login shell exports
/// (`.zshrc` included, where most people set `PATH`), else what their login shell alone exports, else the engine's own.
pub async fn person_environment() -> &'static HashMap<String, String> {
    static ENVIRONMENT: OnceCell<HashMap<String, String>> = OnceCell::const_new();
    ENVIRONMENT
        .get_or_init(|| async {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_owned());
            for flags in [&["-i", "-l", "-c"][..], &["-l", "-c"]] {
                if let Some(environment) = shell_environment(&shell, flags).await {
                    return environment;
                }
            }
            std::env::vars().collect()
        })
        .await
}

/// What `shell` started with `flags` exports. The environment is printed NUL-separated between two copies of a random
/// marker, so whatever the person's profile prints on its own is left out. The shell runs in a session of its own,
/// without a terminal: an interactive shell would otherwise take over the terminal the engine was started from.
#[allow(unsafe_code)] // `setsid` between fork and exec.
async fn shell_environment(shell: &str, flags: &[&str]) -> Option<HashMap<String, String>> {
    let marker = crate::ids::random_hex(16);
    let print = if Path::new("/usr/bin/env").is_file() { "/usr/bin/env -0" } else { "env -0" };
    let mut command = Command::new(shell);
    command
        .args(flags)
        .arg(format!("printf %s {marker}; {print}; printf %s {marker}"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    // SAFETY: `setsid` is async-signal-safe, and nothing else runs in the child before it executes the shell.
    unsafe {
        command.pre_exec(|| nix::unistd::setsid().map(drop).map_err(std::io::Error::from));
    }
    let child = command.spawn().ok()?;
    let group = child.id().and_then(|pid| i32::try_from(pid).ok()).map(nix::unistd::Pid::from_raw);
    let Ok(output) = tokio::time::timeout(SHELL_WITHIN, child.wait_with_output()).await else {
        // What the profile started in the shell's session goes with it.
        if let Some(group) = group {
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
        }
        return None;
    };
    let stdout = output.ok()?.stdout;
    let marker = marker.as_bytes();
    let from = stdout.windows(marker.len()).position(|window| window == marker)? + marker.len();
    let to = stdout.windows(marker.len()).rposition(|window| window == marker)?;
    let said = stdout.get(from..to)?;
    let environment: HashMap<String, String> = said
        .split(|byte| *byte == 0)
        .filter_map(|pair| {
            let pair = String::from_utf8_lossy(pair);
            let (name, value) = pair.split_once('=')?;
            // The shell's own, which would be wrong in a program the engine starts.
            let own = ["_", "SHLVL", "PWD", "OLDPWD"].contains(&name);
            (!name.is_empty() && !own).then(|| (name.to_owned(), value.to_owned()))
        })
        .collect();
    (!environment.is_empty()).then_some(environment)
}

/// The person's `PATH`, from their shell's environment (`person_environment`), else the engine's own.
pub async fn person_path() -> &'static str {
    static PATH: OnceCell<String> = OnceCell::const_new();
    PATH.get_or_init(|| async {
        match person_environment().await.get("PATH") {
            Some(path) if !path.is_empty() => path.clone(),
            _ => std::env::var("PATH").unwrap_or_default(),
        }
    })
    .await
}

pub fn find(program: &str, path: &str) -> Option<PathBuf> {
    std::env::split_paths(path).map(|folder| folder.join(program)).find(|candidate| is_executable(candidate))
}

pub fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// The first `x.y.z` in what a program says of its version.
fn version_in(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .find(|word| word.split('.').count() == 3 && word.split('.').all(|part| !part.is_empty()))
        .map(str::to_owned)
}

fn release(version: &str) -> Vec<u64> {
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

/// Whether a driver that speaks from each of `drives` speaks `version`: the same major, at that release or newer.
pub fn speaks(drives: &[String], version: &str) -> bool {
    let have = release(version);
    drives.iter().any(|first| {
        let first = release(first);
        first.first() == have.first() && have >= first
    })
}

async fn look(known: &'static Known, path: &str) -> Runtime {
    let (program, installed, library) = if known.own_copy {
        // The copy the drivers hold, whichever the person may have installed themself.
        match crate::updates::in_use(known) {
            Some(copy) => (Some(PathBuf::from(copy.program)), Some(copy.version), copy.library),
            None => (None, None, None),
        }
    } else {
        let program = find(&known.program, path);
        let installed = match &program {
            Some(program) => Command::new(program)
                .arg("--version")
                .env("PATH", path)
                .output()
                .await
                .ok()
                .and_then(|output| version_in(&String::from_utf8_lossy(&output.stdout))),
            None => None,
        };
        (program, installed, None)
    };
    Runtime {
        kind: known.kind.clone(),
        name: &known.name,
        drives: &known.drives,
        modes: &known.modes,
        default_mode: Some(&known.default_mode),
        sandbox: known.sandbox,
        update: crate::updates::view(known),
        surface: Surface::Conversation,
        models: installed.as_deref().and_then(|version| models_kept(&known.kind, version)).unwrap_or_default(),
        installed,
        program,
        library,
    }
}

/// The terminal runtime: always there, as the engine's own part, so its version is the engine's.
fn terminal() -> Runtime {
    Runtime {
        kind: RuntimeType::new(TERMINAL).expect("a runtime's id"),
        name: "Terminal",
        installed: Some(crate::VERSION.to_owned()),
        drives: &[],
        modes: &[],
        default_mode: None,
        sandbox: false,
        update: None,
        surface: Surface::Terminal,
        models: Vec::new(),
        program: None,
        library: None,
    }
}

/// Every coding agent the engine drives, as this computer has it now, and the terminal runtime last.
pub async fn list() -> Vec<Runtime> {
    let path = person_path().await;
    let mut found = Vec::with_capacity(registry().len() + 1);
    for known in registry() {
        found.push(look(known, path).await);
    }
    found.push(terminal());
    found
}

/// One runtime as this computer has it now; none when the engine doesn't drive it.
pub async fn get(kind: &RuntimeType) -> Option<Runtime> {
    if kind.is_terminal() {
        return Some(terminal());
    }
    Some(look(known(kind)?, person_path().await).await)
}
