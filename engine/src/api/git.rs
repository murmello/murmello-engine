//! An agent's repositories and git (`/v1/agents/{id}/repositories`, `/v1/agents/{id}/git/...`): read at any time; written
//! (a branch switched, started, renamed, deleted, merged or rebased; a file put back; a commit) only between its turns.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::json;

use super::{Answer, Body, Engine, INVALID_REQUEST, Params, Refusal, Shared, agent_of, idle_agent, ok};
use crate::drivers::{self, workplace};
use crate::git::{self, Failed, Inside, Only, Uncommitted, Worktree};
use crate::model::{AgentState, BaseWord, WorktreeBase};
use crate::worktree::Kept;

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/agents/{id}/repositories", get(repositories))
        .route("/v1/agents/{id}/git/branches", get(branches).post(create).patch(rename).delete(delete))
        .route("/v1/agents/{id}/git/switch", post(switch))
        .route("/v1/agents/{id}/git/merge", post(merge))
        .route("/v1/agents/{id}/git/rebase", post(rebase))
        .route("/v1/agents/{id}/git/changes", get(changes))
        .route("/v1/agents/{id}/git/stat", get(stat))
        .route("/v1/agents/{id}/git/commit", post(commit))
        .route("/v1/agents/{id}/git/revert", post(revert))
        .route("/v1/agents/{id}/git/fetch", post(fetch))
        .route("/v1/agents/{id}/git/pull", post(pull))
        .route("/v1/agents/{id}/git/push", post(push))
        .route("/v1/agents/{id}/git/worktrees", get(worktrees).post(add_worktree).delete(remove_worktree))
        .route("/v1/agents/{id}/git/worktrees/size", get(worktree_size))
        .route("/v1/agents/{id}/git/pull-request", get(pull_requests_ready).post(open_pull_request))
        .route("/v1/agents/{id}/git/pull-request/current", get(current_pull_request))
        .route("/v1/agents/{id}/git/pull-request/merge", post(merge_pull_request))
        .route("/v1/agents/{id}/git/pull-request/undraft", post(undraft_pull_request))
}

impl From<Failed> for Refusal {
    fn from(failed: Failed) -> Refusal {
        let code = match failed {
            Failed::NotARepository => return Refusal(StatusCode::NOT_FOUND, "not_a_repository"),
            Failed::NotAFile => return INVALID_REQUEST,
            Failed::BranchNotFound => return Refusal(StatusCode::NOT_FOUND, "git_branch_not_found"),
            Failed::CommitNotFound => return Refusal(StatusCode::NOT_FOUND, "git_commit_not_found"),
            Failed::FileNotChanged => return Refusal(StatusCode::NOT_FOUND, "git_file_not_changed"),
            Failed::BranchNameInvalid => return Refusal(StatusCode::BAD_REQUEST, "git_branch_name_invalid"),
            Failed::Git(why) => {
                eprintln!("murmello-engine: git failed: {why}");
                return Refusal(StatusCode::SERVICE_UNAVAILABLE, "git_failed");
            }
            Failed::HunkChanged => "git_hunk_changed",
            Failed::NothingToCommit => "git_nothing_to_commit",
            Failed::CommitRefused => "git_commit_refused",
            Failed::BranchExists => "git_branch_exists",
            Failed::BranchInUse => "git_branch_in_use",
            Failed::ChangesInTheWay => "git_changes_in_the_way",
            Failed::Uncommitted => "git_uncommitted",
            Failed::Conflicts => "git_conflicts",
            Failed::BranchCurrent => "git_branch_current",
            Failed::Behind => "git_behind",
            Failed::NoRemote => "git_no_remote",
            Failed::RemoteRefused(why) => {
                eprintln!("murmello-engine: the remote refused: {why}");
                return Refusal(StatusCode::FORBIDDEN, "git_remote_refused");
            }
            Failed::GhMissing => return Refusal(StatusCode::PRECONDITION_FAILED, "gh_missing"),
            Failed::GhSignedOut => return Refusal(StatusCode::PRECONDITION_FAILED, "gh_signed_out"),
            Failed::MergeRefused(why) => {
                eprintln!("murmello-engine: GitHub refused the merge: {why}");
                "git_merge_refused"
            }
        };
        Refusal(StatusCode::CONFLICT, code)
    }
}

/// A repository's folder, relative to the agent's: 1 to 4096 bytes, no NUL.
fn repository(path: &str) -> Result<&str, Refusal> {
    if path.is_empty() || path.len() > 4096 || path.contains('\0') { Err(INVALID_REQUEST) } else { Ok(path) }
}

/// A branch's name as the contract takes it: letters, digits and `._/-`, never a leading `-` nor `..`.
fn branch_name(name: &str) -> Result<&str, Refusal> {
    let plain = name.bytes().all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b));
    if (1..=200).contains(&name.len()) && plain && !name.starts_with('-') && !name.contains("..") {
        Ok(name)
    } else {
        Err(INVALID_REQUEST)
    }
}

fn folder(engine: &Engine, id: &str, writing: bool) -> Result<PathBuf, Refusal> {
    let agent = if writing { idle_agent(engine, id)? } else { agent_of(engine, id)? };
    Ok(workplace(&agent))
}

/// The agent asked of, for what is told from more than its folder: its changes' usual base, from the pull request
/// known for it and from where its worktree started, and its turn's changes, from the mark it keeps.
fn whose(engine: &Engine, id: &str, writing: bool) -> Result<git::Whose, Refusal> {
    let agent = if writing { idle_agent(engine, id)? } else { agent_of(engine, id)? };
    let data = drivers::folder(engine, id);
    let started = match agent.worktree.as_ref().map(|worktree| &worktree.base) {
        Some(WorktreeBase::Branch { branch }) => format!("branch:{branch}"),
        Some(WorktreeBase::Named(BaseWord::Default)) => "default".to_owned(),
        // Started from the branch the folder was on then: its record doesn't name it, what the engine keeps beside
        // the worktree does (none when the folder was on no branch).
        Some(WorktreeBase::Named(BaseWord::Current)) => {
            let landing = Kept::read(&data.join("worktree.json")).and_then(|kept| kept.base);
            landing.map(|branch| format!("branch:{branch}")).unwrap_or_default()
        }
        None => String::new(),
    };
    Ok(git::Whose { folder: workplace(&agent), data, agent: agent.id, started })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepositoryQuery {
    repository: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangesQuery {
    repository: String,
    base: Option<String>,
    commit: Option<String>,
    since: Option<String>,
    uncommitted: Option<String>,
    turn: Option<String>,
    whitespace: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BranchQuery {
    repository: String,
    branch: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchRequest {
    repository: String,
    branch: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    repository: String,
    name: String,
    from: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameRequest {
    repository: String,
    branch: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeRequest {
    repository: String,
    from: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RebaseRequest {
    repository: String,
    onto: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommitRequest {
    repository: String,
    message: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HunkChoice {
    index: usize,
    header: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RevertRequest {
    repository: String,
    file: String,
    base: Option<String>,
    hunk: Option<HunkChoice>,
}

async fn repositories(State(engine): Shared, Param(id): Param<String>) -> Answer {
    let folder = folder(&engine, &id, false)?;
    // A folder that isn't there, or holds no repository, has none.
    let found = git::repositories(&folder).await.unwrap_or_default();
    ok(StatusCode::OK, json!({ "repositories": found }))
}

async fn branches(State(engine): Shared, Param(id): Param<String>, Params(query): Params<RepositoryQuery>) -> Answer {
    let folder = folder(&engine, &id, false)?;
    let found = git::branches(&folder, repository(&query.repository)?).await?;
    ok(StatusCode::OK, json!({ "branches": found }))
}

async fn operation(engine: &Engine, id: &str, repo: &str, op: &str, a: &str, b: &str) -> Answer {
    let folder = folder(engine, id, true)?;
    let (found, changed) = git::branch(&folder, repository(repo)?, op, a, b).await?;
    ok(StatusCode::OK, json!({ "branches": found, "changed": changed }))
}

async fn switch(State(engine): Shared, Param(id): Param<String>, Body(body): Body<SwitchRequest>) -> Answer {
    operation(&engine, &id, &body.repository, "switch", branch_name(&body.branch)?, "").await
}

async fn create(State(engine): Shared, Param(id): Param<String>, Body(body): Body<CreateRequest>) -> Answer {
    operation(&engine, &id, &body.repository, "create", branch_name(&body.name)?, branch_name(&body.from)?).await
}

async fn rename(State(engine): Shared, Param(id): Param<String>, Body(body): Body<RenameRequest>) -> Answer {
    operation(&engine, &id, &body.repository, "rename", branch_name(&body.branch)?, branch_name(&body.name)?).await
}

async fn delete(State(engine): Shared, Param(id): Param<String>, Params(query): Params<BranchQuery>) -> Answer {
    operation(&engine, &id, &query.repository, "delete", branch_name(&query.branch)?, "").await
}

async fn merge(State(engine): Shared, Param(id): Param<String>, Body(body): Body<MergeRequest>) -> Answer {
    operation(&engine, &id, &body.repository, "merge", branch_name(&body.from)?, "").await
}

async fn rebase(State(engine): Shared, Param(id): Param<String>, Body(body): Body<RebaseRequest>) -> Answer {
    operation(&engine, &id, &body.repository, "rebase", branch_name(&body.onto)?, "").await
}

async fn changes(State(engine): Shared, Param(id): Param<String>, Params(query): Params<ChangesQuery>) -> Answer {
    let whose = whose(&engine, &id, false)?;
    let base = query.base.as_deref().map(branch_name).transpose()?.unwrap_or("");
    let plain =
        |sha: &str| sha.is_empty() || ((7..=40).contains(&sha.len()) && sha.bytes().all(|b| b.is_ascii_hexdigit()));
    let commit = query.commit.as_deref().unwrap_or("");
    let since = query.since.as_deref().unwrap_or("");
    // A run is named by its newest commit and its oldest: `since` alone names nothing.
    if !plain(commit) || !plain(since) || (commit.is_empty() && !since.is_empty()) {
        return Err(INVALID_REQUEST);
    }
    let flag = |said: Option<&str>| match said {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(INVALID_REQUEST),
    };
    let (uncommitted, turn) = (flag(query.uncommitted.as_deref())?, flag(query.turn.as_deref())?);
    // A turn's changes are one view of their own: no commit's, and not only what isn't committed.
    if turn && (uncommitted || !commit.is_empty()) {
        return Err(INVALID_REQUEST);
    }
    let only = match (turn, uncommitted) {
        (true, _) => Only::Turn,
        (false, true) => Only::Uncommitted,
        (false, false) => Only::Everything,
    };
    let hide_whitespace = match query.whitespace.as_deref() {
        None | Some("show") => false,
        Some("hide") => true,
        Some(_) => return Err(INVALID_REQUEST),
    };
    let found =
        git::changes(&whose, repository(&query.repository)?, base, (commit, since), only, hide_whitespace).await?;
    ok(StatusCode::OK, json!({ "changes": found }))
}

async fn stat(State(engine): Shared, Param(id): Param<String>, Params(query): Params<RepositoryQuery>) -> Answer {
    let whose = whose(&engine, &id, false)?;
    let found = git::stat(&whose, repository(&query.repository)?).await?;
    ok(StatusCode::OK, json!({ "stat": found }))
}

async fn commit(State(engine): Shared, Param(id): Param<String>, Body(body): Body<CommitRequest>) -> Answer {
    let folder = folder(&engine, &id, true)?;
    let message = body.message.trim();
    if message.is_empty() || message.chars().count() > 5000 || message.contains('\0') {
        return Err(INVALID_REQUEST);
    }
    let made = git::commit(&folder, repository(&body.repository)?, message).await?;
    ok(StatusCode::OK, json!({ "commit": made }))
}

async fn revert(State(engine): Shared, Param(id): Param<String>, Body(body): Body<RevertRequest>) -> Answer {
    let whose = whose(&engine, &id, true)?;
    let base = body.base.as_deref().map(branch_name).transpose()?.unwrap_or("");
    let hunk = body.hunk.as_ref().map(|hunk| (hunk.index, hunk.header.as_str()));
    if hunk.is_some_and(|(index, header)| index > 10_000 || header.is_empty() || header.len() > 200) {
        return Err(INVALID_REQUEST);
    }
    git::revert(&whose, repository(&body.repository)?, repository(&body.file)?, base, hunk).await?;
    ok(StatusCode::OK, json!({ "reverted": true }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RepositoryRequest {
    repository: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddWorktreeRequest {
    repository: String,
    branch: String,
    from: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorktreeQuery {
    repository: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveWorktreeQuery {
    repository: String,
    path: String,
    /// What becomes of what it holds uncommitted: `commit` (with `message`) or `discard`; refused when absent.
    uncommitted: Option<String>,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PullRequestRequest {
    repository: String,
    head: String,
    base: String,
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
}

/// A fetch or a push leaves the agent's files as they are, so either may be asked mid-turn; a pull changes them, so it
/// waits for the turn's end.
async fn remote(engine: &Engine, id: &str, repo: &str, op: &str, writing: bool) -> Answer {
    let folder = folder(engine, id, writing)?;
    let found = git::remote(&folder, repository(repo)?, op).await?;
    ok(StatusCode::OK, json!({ "branches": found }))
}

async fn fetch(State(engine): Shared, Param(id): Param<String>, Body(body): Body<RepositoryRequest>) -> Answer {
    remote(&engine, &id, &body.repository, "fetch", false).await
}

async fn pull(State(engine): Shared, Param(id): Param<String>, Body(body): Body<RepositoryRequest>) -> Answer {
    remote(&engine, &id, &body.repository, "pull", true).await
}

async fn push(State(engine): Shared, Param(id): Param<String>, Body(body): Body<RepositoryRequest>) -> Answer {
    remote(&engine, &id, &body.repository, "push", false).await
}

/// Every agent's places: where it works by its record, and where its session is now when that is elsewhere.
fn places(engine: &Engine) -> Vec<(Inside, Vec<PathBuf>)> {
    let agents = engine.store.agents().into_iter();
    let placed = agents.map(|agent| {
        let mut at = vec![git::real(&workplace(&agent))];
        at.extend(agent.directory.as_deref().map(|directory| git::real(directory.as_ref())));
        (Inside { id: agent.id, name: agent.name, state: agent.state }, at)
    });
    placed.collect()
}

/// A repository's worktrees answered, each with the agents that work in it: those with a place in it, in the deepest
/// worktree where one lies in another.
fn listed(engine: &Engine, mut found: Vec<Worktree>) -> Answer {
    let folders: Vec<PathBuf> = found.iter().map(|each| git::real(each.path())).collect();
    for (agent, at) in places(engine) {
        if let Some(index) = at.iter().find_map(|place| git::holding(&folders, place)) {
            found[index].found_in(agent);
        }
    }
    ok(StatusCode::OK, json!({ "worktrees": found }))
}

async fn worktrees(State(engine): Shared, Param(id): Param<String>, Params(query): Params<RepositoryQuery>) -> Answer {
    let folder = folder(&engine, &id, false)?;
    let found = git::worktrees(&folder, repository(&query.repository)?, "list", "", "").await?;
    listed(&engine, found)
}

/// Another worktree of the agent's repository, which its own folder doesn't move into: asked at any time.
async fn add_worktree(State(engine): Shared, Param(id): Param<String>, Body(body): Body<AddWorktreeRequest>) -> Answer {
    let folder = folder(&engine, &id, false)?;
    let from = body.from.as_deref().map(branch_name).transpose()?.unwrap_or("");
    let found = git::worktrees(&folder, repository(&body.repository)?, "add", branch_name(&body.branch)?, from).await?;
    listed(&engine, found)
}

/// A worktree an agent that hasn't ended works in stays: its folder would go from under it. One whose agents have all
/// ended may go.
async fn remove_worktree(
    State(engine): Shared,
    Param(id): Param<String>,
    Params(query): Params<RemoveWorktreeQuery>,
) -> Answer {
    let folder = folder(&engine, &id, false)?;
    let path = repository(&query.path)?;
    let message = query.message.as_deref().map_or("", str::trim);
    let uncommitted = match query.uncommitted.as_deref() {
        None if query.message.is_none() => Uncommitted::Refused,
        Some("discard") if query.message.is_none() => Uncommitted::Discarded,
        Some("commit") if !message.is_empty() && message.chars().count() <= 5000 && !message.contains('\0') => {
            Uncommitted::Committed(message)
        }
        _ => return Err(INVALID_REQUEST),
    };
    let asked = git::real(path.as_ref());
    let live = |(agent, at): &(Inside, Vec<PathBuf>)| {
        agent.state != AgentState::Ended && at.iter().any(|place| place.starts_with(&asked))
    };
    if places(&engine).iter().any(live) {
        return Err(Refusal(StatusCode::CONFLICT, "git_worktree_in_use"));
    }
    let found = git::remove_worktree(&folder, repository(&query.repository)?, path, uncommitted).await?;
    listed(&engine, found)
}

async fn worktree_size(
    State(engine): Shared,
    Param(id): Param<String>,
    Params(query): Params<WorktreeQuery>,
) -> Answer {
    let folder = folder(&engine, &id, false)?;
    let bytes = git::worktree_size(&folder, repository(&query.repository)?, repository(&query.path)?).await?;
    ok(StatusCode::OK, json!({ "bytes": bytes }))
}

async fn pull_requests_ready(
    State(engine): Shared,
    Param(id): Param<String>,
    Params(query): Params<RepositoryQuery>,
) -> Answer {
    let folder = folder(&engine, &id, false)?;
    let state = git::pull_requests_ready(&folder, repository(&query.repository)?).await?;
    ok(StatusCode::OK, json!({ "pullRequests": state }))
}

async fn open_pull_request(
    State(engine): Shared,
    Param(id): Param<String>,
    Body(body): Body<PullRequestRequest>,
) -> Answer {
    let whose = whose(&engine, &id, false)?;
    let title = body.title.trim();
    let plain = |text: &str, most: usize| text.chars().count() <= most && !text.contains('\0');
    if title.is_empty() || !plain(title, 300) || !plain(&body.body, 60_000) {
        return Err(INVALID_REQUEST);
    }
    let (head, base) = (branch_name(&body.head)?, branch_name(&body.base)?);
    if head == base {
        return Err(INVALID_REQUEST);
    }
    let (existed, url) =
        git::open_pull_request(&whose, repository(&body.repository)?, head, base, title, &body.body, body.draft)
            .await?;
    ok(StatusCode::OK, json!({ "pullRequest": { "url": url, "existed": existed } }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PullRequestQuery {
    repository: String,
    number: Option<String>,
}

/// A pull request's number as a query gives it: digits, from 1 up.
fn pull_request_number(asked: Option<&str>) -> Result<Option<u64>, Refusal> {
    let Some(asked) = asked else { return Ok(None) };
    let digits = (1..=10).contains(&asked.len()) && asked.bytes().all(|b| b.is_ascii_digit());
    asked.parse().ok().filter(|number| digits && *number > 0).map(Some).ok_or(INVALID_REQUEST)
}

/// A pull request as the routes answer it: the one shown, the others of its branch, and what its merge started.
fn shown(found: git::PullRequests) -> Answer {
    let branch = Some(found.branch).filter(|branch| !branch.is_empty());
    ok(
        StatusCode::OK,
        json!({
            "pullRequest": found.shown,
            "github": found.github,
            "branch": branch,
            "pullRequests": found.all,
            "runs": found.runs,
        }),
    )
}

/// A pull request of the agent's repository: the one asked by number, else the one of the branch it is on. Its state,
/// checks, reviews and comments as the GitHub CLI says them (only the fields asked of it), the others asked from its
/// branch, and the workflow runs its merge started; null when the branch has none.
async fn current_pull_request(
    State(engine): Shared,
    Param(id): Param<String>,
    Params(query): Params<PullRequestQuery>,
) -> Answer {
    let whose = whose(&engine, &id, false)?;
    let number = pull_request_number(query.number.as_deref())?;
    shown(git::pull_request(&whose, repository(&query.repository)?, number).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MergeRequestBody {
    repository: String,
    method: String,
    number: Option<u64>,
}

async fn merge_pull_request(
    State(engine): Shared,
    Param(id): Param<String>,
    Body(body): Body<MergeRequestBody>,
) -> Answer {
    let whose = whose(&engine, &id, false)?;
    if !["merge", "squash", "rebase"].contains(&body.method.as_str()) || body.number == Some(0) {
        return Err(INVALID_REQUEST);
    }
    let repository = repository(&body.repository)?;
    git::merge_pull_request(&whose.folder, repository, &body.method, body.number).await?;
    shown(git::pull_request(&whose, repository, body.number).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UndraftRequestBody {
    repository: String,
    number: Option<u64>,
}

async fn undraft_pull_request(
    State(engine): Shared,
    Param(id): Param<String>,
    Body(body): Body<UndraftRequestBody>,
) -> Answer {
    let whose = whose(&engine, &id, false)?;
    if body.number == Some(0) {
        return Err(INVALID_REQUEST);
    }
    let repository = repository(&body.repository)?;
    git::undraft_pull_request(&whose.folder, repository, body.number).await?;
    shown(git::pull_request(&whose, repository, body.number).await?)
}
