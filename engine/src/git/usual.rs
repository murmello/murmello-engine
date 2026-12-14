use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Failed, PULL_REQUEST, run};

const FRESH: Duration = Duration::from_secs(300);
const READ_WITHIN: Duration = Duration::from_secs(30);

struct Known {
    head: String,
    base: Option<String>,
    at: Instant,
}

static KNOWN: LazyLock<Mutex<HashMap<(String, String), Known>>> = LazyLock::new(Mutex::default);
static READING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn key(agent: &str, repository: &str) -> (String, String) {
    (agent.to_owned(), repository.to_owned())
}

pub(super) fn known(agent: &str, repository: &str) -> (String, String) {
    let known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    match known.get(&key(agent, repository)) {
        Some(Known { head, base: Some(base), .. }) => (head.clone(), base.clone()),
        _ => (String::new(), String::new()),
    }
}

pub(super) fn learn(agent: &str, repository: &str, head: &str, base: Option<String>) {
    if head.is_empty() {
        return;
    }
    let learned = Known { head: head.to_owned(), base, at: Instant::now() };
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).insert(key(agent, repository), learned);
}

pub(super) fn forget(agent: &str, repository: &str) {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).remove(&key(agent, repository));
}

pub(super) fn open_base(pull_request: Option<&Value>) -> Option<String> {
    let found = pull_request?;
    let open = found["state"].as_str().is_some_and(|state| state.eq_ignore_ascii_case("open"));
    found["baseRefName"].as_str().filter(|base| open && !base.is_empty()).map(str::to_owned)
}

pub(super) fn read(folder: &Path, agent: &str, repository: &str, branch: &str) {
    {
        let known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh = |known: &Known| known.head == branch && known.at.elapsed() < FRESH;
        if known.get(&key(agent, repository)).is_some_and(fresh) {
            return;
        }
    }
    if !READING.lock().unwrap_or_else(PoisonError::into_inner).insert(agent.to_owned()) {
        return;
    }
    let (folder, agent) = (folder.to_owned(), agent.to_owned());
    let (repository, branch) = (repository.to_owned(), branch.to_owned());
    tokio::spawn(async move {
        let said = tokio::time::timeout(READ_WITHIN, run(PULL_REQUEST, &folder, &[&repository, "base"], None)).await;
        match said {
            Ok(Ok(said)) => {
                let mut lines = said.lines();
                let head = lines.next().unwrap_or_default();
                let base = lines.next().and_then(|line| line.strip_prefix("OPEN\t")).filter(|base| !base.is_empty());
                learn(&agent, &repository, head, base.map(str::to_owned));
            }
            Ok(Err(Failed::GhMissing | Failed::GhSignedOut)) => learn(&agent, &repository, &branch, None),
            Ok(Err(_)) | Err(_) => {
                let (head, base) = known(&agent, &repository);
                learn(&agent, &repository, &branch, Some(base).filter(|base| head == branch && !base.is_empty()));
            }
        }
        READING.lock().unwrap_or_else(PoisonError::into_inner).remove(&agent);
    });
}
