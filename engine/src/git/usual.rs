//! What the engine knows of each agent's pull request: the branch that the open pull request of the branch its
//! repository is on asks to be merged into. With no base asked, a repository's changes are compared with that branch
//! before any other (`changes.sh` says the whole order). It is kept in memory alone and no route ever waits for it:
//! learned whenever a pull-request route answers, and read in the background (`gh pr view`) when changes are asked and
//! what is known is missing, of another branch, or older than `FRESH`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Failed, PULL_REQUEST, run};

/// How long what was learned stands before it is read again. That a branch has no pull request, that there is no
/// `gh` and that it is signed in to no one stand as long, so `gh` is asked no more often than this.
const FRESH: Duration = Duration::from_secs(300);
/// How long a background read may take.
const READ_WITHIN: Duration = Duration::from_secs(30);

struct Known {
    /// The branch it was learned for.
    head: String,
    /// What that branch's open pull request asks to be merged into; None when it has none open, or `gh` can't say.
    base: Option<String>,
    at: Instant,
}

/// By agent, then the repository's path in its folder.
static KNOWN: LazyLock<Mutex<HashMap<(String, String), Known>>> = LazyLock::new(Mutex::default);
/// The agents with a read in flight: each has one at a time.
static READING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

fn key(agent: &str, repository: &str) -> (String, String) {
    (agent.to_owned(), repository.to_owned())
}

/// The branch a pull request's base is known for, and that base: both empty when none is known.
pub(super) fn known(agent: &str, repository: &str) -> (String, String) {
    let known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    match known.get(&key(agent, repository)) {
        Some(Known { head, base: Some(base), .. }) => (head.clone(), base.clone()),
        _ => (String::new(), String::new()),
    }
}

/// What is now known of branch `head`: the base of its open pull request, or that it has none.
pub(super) fn learn(agent: &str, repository: &str, head: &str, base: Option<String>) {
    if head.is_empty() {
        return;
    }
    let learned = Known { head: head.to_owned(), base, at: Instant::now() };
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).insert(key(agent, repository), learned);
}

/// What is known is no longer so (a pull request was found open that this engine didn't open): the next ask reads it.
pub(super) fn forget(agent: &str, repository: &str) {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).remove(&key(agent, repository));
}

/// The base of a pull request as `gh pr view --json` says it, when it is open: one merged or closed is none.
pub(super) fn open_base(pull_request: Option<&Value>) -> Option<String> {
    let found = pull_request?;
    let open = found["state"].as_str().is_some_and(|state| state.eq_ignore_ascii_case("open"));
    found["baseRefName"].as_str().filter(|base| open && !base.is_empty()).map(str::to_owned)
}

/// Changes were asked with no base while the repository is on `branch`, which origin has: its pull request's base is
/// read in the background unless it is known and fresh, or the agent has a read in flight already. The ask that
/// started it is answered with what was known; a later one has what the read found.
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
            // The branch it was on as `gh` was asked, then `OPEN`, a tab and the base; or `none`, or `elsewhere`.
            Ok(Ok(said)) => {
                let mut lines = said.lines();
                let head = lines.next().unwrap_or_default();
                let base = lines.next().and_then(|line| line.strip_prefix("OPEN\t")).filter(|base| !base.is_empty());
                learn(&agent, &repository, head, base.map(str::to_owned));
            }
            Ok(Err(Failed::GhMissing | Failed::GhSignedOut)) => learn(&agent, &repository, &branch, None),
            // `gh` failed or took too long (no network, say): what was known of the branch stands, and it isn't
            // asked again until that is stale.
            Ok(Err(_)) | Err(_) => {
                let (head, base) = known(&agent, &repository);
                learn(&agent, &repository, &branch, Some(base).filter(|base| head == branch && !base.is_empty()));
            }
        }
        READING.lock().unwrap_or_else(PoisonError::into_inner).remove(&agent);
    });
}
