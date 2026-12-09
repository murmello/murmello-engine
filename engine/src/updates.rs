//! Newer releases of a runtime's program, for a runtime the drivers hold a copy of (Claude Code). The engine never runs
//! a program the person installed for such a runtime: it runs the copy the drivers were built with, or a newer release
//! taken since. A release is looked for on a timer and when asked, and fetched and checked by the runtime's driver
//! (`murmello-driver update`, which runs the runtime's quick check against it). One that passes is the copy every
//! session started from then on runs. One that fails is held: the copy in use stays, and that release is left alone
//! until a newer one, a newer engine, or the person asking again.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::model::RuntimeType;
use crate::runtimes::{self, Copy, Known};

/// A release that failed its check, and why, in words for the person.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Held {
    pub version: String,
    pub reason: String,
    pub since: String,
    /// The engine's version that held it: a newer engine's driver may take it, so it is tried again.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    by: String,
}

/// What is kept of a runtime's releases, in `<data>/runtimes/<type>/state.json`, beside the releases themselves.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct State {
    /// Whether newer releases are looked for on the engine's own timer; they are when it isn't said.
    #[serde(skip_serializing_if = "Option::is_none")]
    auto: Option<bool>,
    /// The newest release taken; none while the copy the drivers were built with is the one in use.
    #[serde(skip_serializing_if = "Option::is_none")]
    current: Option<Copy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    held: Option<Held>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_at: Option<String>,
}

/// A runtime's releases as `GET /v1/runtimes` says them.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub auto: bool,
    /// A newer release is being looked for, fetched or checked now.
    pub checking: bool,
    pub held: Option<HeldView>,
    pub checked_at: Option<String>,
    /// Why the last look learned nothing (no network, no npm); none once a look does.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HeldView {
    pub version: String,
    pub reason: String,
    pub since: String,
}

static DATA: OnceLock<PathBuf> = OnceLock::new();
static STATES: LazyLock<Mutex<HashMap<String, State>>> = LazyLock::new(Mutex::default);
static CHECKING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
/// Why each runtime's last look learned nothing, until one does: for the engine's life only.
static PROBLEMS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);
/// One release is fetched and checked at a time.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How long after the engine starts the first look is, and how long between looks.
const FIRST_LOOK: Duration = Duration::from_mins(2);
const LOOK_EVERY: Duration = Duration::from_hours(6);
/// How long a driver has to fetch a release and check it.
const UPDATE_WITHIN: Duration = Duration::from_mins(30);

/// Where the engine keeps its data: said once, as it starts, before any runtime is looked at.
pub fn open(data: &Path) {
    let _ = DATA.set(data.to_owned());
}

/// Where a runtime's releases and their state are kept; none before `open`.
fn folder(kind: &RuntimeType) -> Option<PathBuf> {
    Some(DATA.get()?.join("runtimes").join(kind.as_str()))
}

fn state(kind: &RuntimeType) -> State {
    let Ok(mut states) = STATES.lock() else { return State::default() };
    if let Some(state) = states.get(kind.as_str()) {
        return state.clone();
    }
    let read = folder(kind)
        .and_then(|folder| std::fs::read_to_string(folder.join("state.json")).ok())
        .and_then(|text| serde_json::from_str::<State>(&text).ok())
        .unwrap_or_default();
    states.insert(kind.as_str().to_owned(), read.clone());
    read
}

/// A runtime's state changed and written whole, a new file put in the old one's place.
fn change(kind: &RuntimeType, change: impl FnOnce(&mut State)) {
    let mut next = state(kind);
    change(&mut next);
    if let Ok(mut states) = STATES.lock() {
        states.insert(kind.as_str().to_owned(), next.clone());
    }
    let Some(folder) = folder(kind) else { return };
    let written = std::fs::create_dir_all(&folder).and_then(|()| {
        let fresh = folder.join("state.json.new");
        std::fs::write(&fresh, serde_json::to_vec_pretty(&next).unwrap_or_default())?;
        std::fs::rename(&fresh, folder.join("state.json"))
    });
    if let Err(error) = written {
        eprintln!("murmello-engine: {kind}'s releases couldn't be written down: {error}");
    }
}

fn release(version: &str) -> Vec<u64> {
    version.split('.').map(|part| part.parse().unwrap_or(0)).collect()
}

/// The copy of a held runtime's program to run: the newest release taken, where it is newer than the one the drivers
/// were built with and still there, else that one; none when this computer has neither.
pub fn in_use(known: &Known) -> Option<Copy> {
    let there = |copy: &Copy| runtimes::is_executable(Path::new(&copy.program));
    let built = known.own.clone().filter(there);
    let taken = state(&known.kind).current.filter(there);
    match (taken, built) {
        (Some(taken), Some(built)) if release(&taken.version) <= release(&built.version) => Some(built),
        (taken, built) => taken.or(built),
    }
}

/// A held runtime's releases, as the runtimes' list says them; none for a runtime the person installs.
pub fn view(known: &Known) -> Option<View> {
    if !known.own_copy {
        return None;
    }
    let state = state(&known.kind);
    Some(View {
        auto: state.auto.unwrap_or(true),
        checking: CHECKING.lock().is_ok_and(|checking| checking.contains(known.kind.as_str())),
        held: state.held.map(|held| HeldView { version: held.version, reason: held.reason, since: held.since }),
        checked_at: state.checked_at,
        problem: PROBLEMS.lock().ok().and_then(|problems| problems.get(known.kind.as_str()).cloned()),
    })
}

pub fn set_auto(known: &Known, auto: bool) {
    change(&known.kind, |state| state.auto = Some(auto));
}

/// A look started on its own. It is marked as running from now, so what is answered next already says it.
pub fn look_soon(known: &'static Known, asked: bool) {
    if let Ok(mut checking) = CHECKING.lock() {
        checking.insert(known.kind.as_str().to_owned());
    }
    tokio::spawn(look(known, asked));
}

/// What a driver says of an update (`murmello-driver update`).
#[derive(Deserialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
enum Said {
    Current,
    Skipped {},
    Updated { copy: Copy },
    Held { version: String, reason: String },
}

/// Looks for a newer release of a held runtime now, and takes it if it passes its check. `asked`: the person asked, so
/// a release held before is tried again. One look runs at a time; this one waits its turn.
pub async fn look(known: &'static Known, asked: bool) {
    let kind = &known.kind;
    let (Some(folder), true) = (folder(kind), known.own_copy) else { return };
    if let Ok(mut checking) = CHECKING.lock() {
        checking.insert(kind.as_str().to_owned());
    }
    let _one = ONE.lock().await;
    let said = ask(known, &folder, asked).await;
    let now = crate::now();
    if let Ok(mut problems) = PROBLEMS.lock() {
        match &said {
            Ok(_) => problems.remove(kind.as_str()),
            Err(why) => problems.insert(kind.as_str().to_owned(), why.clone()),
        };
    }
    match said {
        Ok(Said::Updated { copy }) => {
            eprintln!("murmello-engine: {kind} {} passed its check and is the copy in use", copy.version);
            let mut keep = versions_running().await;
            keep.insert(copy.version.clone());
            change(kind, |state| {
                state.current = Some(copy);
                state.held = None;
                state.checked_at = Some(now);
            });
            forget_others(&folder, &keep);
            crate::drivers::ask_models();
        }
        Ok(Said::Held { version, reason }) => {
            eprintln!("murmello-engine: {kind} {version} is held: {reason}");
            change(kind, |state| {
                let since = match &state.held {
                    Some(held) if held.version == version => held.since.clone(),
                    _ => now.clone(),
                };
                state.held = Some(Held { version, reason, since, by: crate::VERSION.to_owned() });
                state.checked_at = Some(now);
            });
        }
        Ok(Said::Current | Said::Skipped {}) => change(kind, |state| state.checked_at = Some(now)),
        // Nothing learned (no network, no npm): the state stays, and the next look tries again.
        Err(why) => eprintln!("murmello-engine: {kind}'s releases couldn't be looked at: {why}"),
    }
    if let Ok(mut checking) = CHECKING.lock() {
        checking.remove(kind.as_str());
    }
}

/// What a driver says when it couldn't look at all.
#[derive(Deserialize)]
struct Failed {
    error: String,
}

async fn ask(known: &Known, folder: &Path, asked: bool) -> Result<Said, String> {
    let have = in_use(known).map_or_else(|| "0.0.0".to_owned(), |copy| copy.version);
    // A release this engine held is left alone on the timer's looks: only a newer engine's driver could take it.
    let skip = state(&known.kind).held.filter(|held| !asked && held.by == crate::VERSION).map(|held| held.version);
    let (driver, arguments) = crate::drivers::command(&known.driver).await?;
    // The check runs the program as the person, so with what their shell exports and none of the engine's own.
    let environment = runtimes::person_environment().await;
    let output = tokio::time::timeout(
        UPDATE_WITHIN,
        Command::new(driver)
            .args(arguments)
            .args(["update", known.kind.as_str()])
            .arg(folder)
            .arg(have)
            .args(skip)
            .env_clear()
            .envs(environment)
            .env("PATH", runtimes::person_path().await)
            .current_dir(std::env::temp_dir())
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "it took too long".to_owned())?
    .map_err(|error| format!("the driver didn't start: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
    if let Ok(failed) = serde_json::from_str::<Failed>(line) {
        return Err(failed.error);
    }
    serde_json::from_str::<Said>(line).map_err(|error| format!("the driver said: {error}"))
}

/// The versions the agents' hosts running now were started with. A host outlives the engine and starts its coding
/// agent again from the copy it was given, so that copy stays while the host does: each agent's folder says what its
/// host was given (`driver.json`), and a host that answers on its socket is running.
async fn versions_running() -> HashSet<String> {
    let mut running = HashSet::new();
    let Some(entries) = DATA.get().and_then(|data| std::fs::read_dir(data.join("agents")).ok()) else {
        return running;
    };
    for entry in entries.flatten() {
        if !crate::drivers::answers(&entry.file_name().to_string_lossy()).await {
            continue;
        }
        let given = std::fs::read_to_string(entry.path().join("driver.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        if let Some(version) = given.as_ref().and_then(|given| given["version"].as_str()) {
            running.insert(version.to_owned());
        }
    }
    running
}

/// The releases in `folder` removed, but for the versions in `keep`: each is a folder named by its version. One left
/// for a host that still runs it goes at a later update, once that host has ended.
fn forget_others(folder: &Path, keep: &HashSet<String>) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if entry.path().is_dir() && !keep.contains(entry.file_name().to_string_lossy().as_ref()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The timer: a first look a while after the engine starts, then one every few hours, for each held runtime whose
/// releases are taken on the engine's own. The first look is at once where a held runtime has no copy to run: an
/// engine installed by itself comes with the drivers and without the program they drive.
pub fn start() {
    tokio::spawn(async {
        if runtimes::held().all(|known| in_use(known).is_some()) {
            tokio::time::sleep(FIRST_LOOK).await;
        }
        loop {
            for known in runtimes::held() {
                if view(known).is_some_and(|view| view.auto) {
                    look(known, false).await;
                }
            }
            tokio::time::sleep(LOOK_EVERY).await;
        }
    });
}
