//! An agent's worktree: a checkout of its folder's repository of its own, on a branch of its own, so several agents
//! work on one repository without stepping on each other or on the person. Kept in the engine's data folder, one per
//! agent, for as long as the agent is.

use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::time::Instant;

use serde::{Deserialize, Serialize};

use crate::files::EXCLUDED;
use crate::model::{AgentWorktree, BaseWord, WorktreeBase};

pub enum Refused {
    NotARepository,
    BranchExists,
    Failed(String),
}

async fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output =
        Command::new("git").arg("-C").arg(folder).args(args).output().await.map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// The most letters of a branch named after its agent, after `murmello/`.
const MOST_BRANCH_WORDS: usize = 40;

/// The branch a new agent's work goes on when none is named: `murmello/` and its name in lowercase words. A name
/// can be a whole first message, so only the words that fit a short branch are taken, and never part of one unless
/// the first alone is too long.
pub fn branch_for(name: &str) -> String {
    let mut slug = String::new();
    for word in name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()) {
        if slug.is_empty() {
            slug.extend(word.chars().take(MOST_BRANCH_WORDS).map(|c| c.to_ascii_lowercase()));
        } else if slug.len() + 1 + word.len() <= MOST_BRANCH_WORDS {
            slug.push('-');
            slug.push_str(&word.to_ascii_lowercase());
        } else {
            break;
        }
    }
    if slug.is_empty() { "murmello/agent".to_owned() } else { format!("murmello/{slug}") }
}

/// What the base names, as git takes it.
async fn base_ref(folder: &Path, base: &WorktreeBase) -> Result<String, Refused> {
    match base {
        WorktreeBase::Branch { branch } => Ok(branch.clone()),
        WorktreeBase::Named(BaseWord::Default) => {
            match git(folder, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]).await {
                Ok(remote) => Ok(remote),
                Err(_) => Ok("HEAD".to_owned()),
            }
        }
        WorktreeBase::Named(BaseWord::Current) => Ok("HEAD".to_owned()),
    }
}

/// What the engine keeps beside an agent's worktree (`<data>/agents/<id>/worktree.json`): the repository it is a
/// worktree of, the local branch it lands in (none when it started from a detached commit), the commit it started at,
/// what a turn's end does with it and how its work lands, and its tip when it last landed (a squash leaves the branch
/// no ancestor of its base, yet landed), and how many of the files git ignores were copied into it when it was made,
/// and which of the checkout's folders it was given as links.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    pub repository: String,
    pub base: Option<String>,
    pub started_at: String,
    pub finish: String,
    pub method: String,
    #[serde(default)]
    pub landed_tip: Option<String>,
    #[serde(default)]
    pub copied: u64,
    #[serde(default)]
    pub linked: Vec<String>,
}

impl Kept {
    pub fn read(path: &Path) -> Option<Kept> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    pub fn write(&self, path: &Path) {
        if let (Some(parent), Ok(bytes)) = (path.parent(), serde_json::to_vec(self)) {
            let _ = std::fs::create_dir_all(parent);
            let _ = std::fs::write(path, bytes);
        }
    }
}

/// The local branch a worktree lands in: the folder's own branch, the default branch's local name, or the one named.
async fn landing_branch(folder: &Path, base: &WorktreeBase) -> Option<String> {
    match base {
        WorktreeBase::Branch { branch } => Some(branch.clone()),
        WorktreeBase::Named(BaseWord::Current) => git(folder, &["symbolic-ref", "--short", "-q", "HEAD"]).await.ok(),
        WorktreeBase::Named(BaseWord::Default) => {
            if let Ok(remote) = git(folder, &["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]).await {
                return remote.strip_prefix("origin/").map(str::to_owned);
            }
            for name in ["main", "master", "trunk"] {
                if git(folder, &["show-ref", "-q", "--verify", &format!("refs/heads/{name}")]).await.is_ok() {
                    return Some(name.to_owned());
                }
            }
            None
        }
    }
}

/// The file at a repository's top level that names, in gitignore's syntax, which of the files git ignores a new
/// worktree gets a copy of. Claude Code reads a file of this name for its own worktrees, so one file serves both.
const INCLUDE_FILE: &str = ".worktreeinclude";
/// What a repository without that file is taken to name: its environment files, the ignored files a first build or
/// run most often needs.
const INCLUDE_DEFAULT: [&str; 2] = [".env", ".env.*"];
/// How long finding the files may take, all of git's work together: a pattern like `.env` is looked for at every
/// depth, and a large tree takes a while. What was found by then is still copied.
const INCLUDE_TIME: Duration = Duration::from_secs(10);
/// The most files copied into one worktree.
const INCLUDE_FILES: u64 = 1000;
/// The most bytes copied into one worktree: the copying stops at the first file that would go past it.
const INCLUDE_BYTES: u64 = 64 * 1024 * 1024;

/// Runs git at `top` with `input` on its standard input, and gives the NUL-separated entries it wrote. When `deadline`
/// passes first, git is stopped and the entries it finished by then are given. An exit code outside `ok` fails.
async fn git_entries(
    top: &Path,
    args: &[&str],
    input: Vec<u8>,
    ok: &[i32],
    deadline: Instant,
) -> Result<Vec<Vec<u8>>, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| error.to_string())?;
    let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err("git's pipes weren't opened".into());
    };
    // Written and read at once, so git never waits on a full pipe while the engine waits on git.
    tokio::spawn(async move {
        let _ = stdin.write_all(&input).await;
    });
    let said = tokio::spawn(async move {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text).await;
        text
    });
    let mut out = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    let read_all = loop {
        match tokio::time::timeout_at(deadline, stdout.read(&mut chunk)).await {
            Err(_) => break false,
            Ok(Ok(0)) => break true,
            Ok(Ok(count)) => out.extend_from_slice(&chunk[..count]),
            Ok(Err(error)) => return Err(error.to_string()),
        }
    };
    let ended = if read_all { tokio::time::timeout_at(deadline, child.wait()).await.ok() } else { None };
    let entries = |mut out: Vec<u8>| -> Vec<Vec<u8>> {
        out.truncate(out.iter().rposition(|&byte| byte == 0).map_or(0, |at| at + 1));
        out.split(|&byte| byte == 0).filter(|entry| !entry.is_empty()).map(<[u8]>::to_vec).collect()
    };
    let Some(status) = ended else {
        let _ = child.kill().await;
        return Ok(entries(out));
    };
    let status = status.map_err(|error| error.to_string())?;
    if status.code().is_some_and(|code| ok.contains(&code)) {
        Ok(entries(out))
    } else {
        let text = said.await.unwrap_or_default();
        Err(String::from_utf8_lossy(&text).trim().to_owned())
    }
}

/// The files of the checkout at `top` a new worktree gets a copy of, relative to `top`: those the include file names
/// that git doesn't track and does ignore (a file it doesn't ignore is the person's work in progress), outside the
/// folders the engine's file walk leaves out.
async fn included(top: &Path) -> Result<Vec<PathBuf>, String> {
    let deadline = Instant::now() + INCLUDE_TIME;
    let named = tokio::fs::metadata(top.join(INCLUDE_FILE)).await.is_ok_and(|meta| meta.is_file());
    // git runs at `top`, so the file is named relative to it.
    let from = format!("--exclude-from={INCLUDE_FILE}");
    let mut args = vec!["ls-files", "--others", "--ignored", "-z"];
    if named {
        args.push(&from);
    } else {
        for pattern in INCLUDE_DEFAULT {
            args.extend(["--exclude", pattern]);
        }
    }
    let listed = git_entries(top, &args, Vec::new(), &[0], deadline).await?;
    let candidates: Vec<Vec<u8>> = listed
        .into_iter()
        .filter(|entry| {
            let path = Path::new(OsStr::from_bytes(entry));
            !path.parent().is_some_and(|folders| {
                folders.components().any(|part| part.as_os_str().to_str().is_some_and(|name| EXCLUDED.contains(&name)))
            })
        })
        .collect();
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut input = Vec::new();
    for entry in candidates {
        input.extend_from_slice(&entry);
        input.push(0);
    }
    // check-ignore ends with 1 when none of the paths is ignored.
    let ignored = git_entries(top, &["check-ignore", "-z", "--stdin"], input, &[0, 1], deadline).await?;
    Ok(ignored.into_iter().map(|entry| PathBuf::from(OsString::from_vec(entry))).collect())
}

/// Whether a symlink at `relative` (from the repository's top) pointing to `target` stays inside the repository.
fn stays_inside(relative: &Path, target: &Path) -> bool {
    let mut depth = relative.parent().map_or(0, |folders| folders.components().count());
    for part in target.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return false,
        }
    }
    true
}

enum Copied {
    File(u64),
    Link,
    Skipped,
    Full,
}

/// One file copied from the checkout at `top` to the same place in the worktree at `root`, with `left` bytes still allowed.
fn copy_one(top: &Path, root: &Path, relative: &Path, left: u64) -> io::Result<Copied> {
    if !relative.components().all(|part| matches!(part, Component::Normal(_))) {
        return Ok(Copied::Skipped);
    }
    let source = top.join(relative);
    let meta = fs::symlink_metadata(&source)?;
    let link = if meta.file_type().is_symlink() {
        let target = fs::read_link(&source)?;
        if !stays_inside(relative, &target) {
            return Ok(Copied::Skipped);
        }
        Some(target)
    } else if meta.is_file() {
        if meta.len() > left {
            return Ok(Copied::Full);
        }
        None
    } else {
        return Ok(Copied::Skipped);
    };
    // The folders are made one at a time, and one that is there must be a folder, not a symlink, so nothing is written
    // outside the worktree through a link the checkout has.
    let mut folder = root.to_path_buf();
    for part in relative.parent().into_iter().flat_map(Path::components) {
        folder.push(part);
        match fs::symlink_metadata(&folder) {
            Ok(there) if there.is_dir() => {}
            Ok(_) => return Ok(Copied::Skipped),
            Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(&folder)?,
            Err(error) => return Err(error),
        }
    }
    let target = root.join(relative);
    if fs::symlink_metadata(&target).is_ok() {
        return Ok(Copied::Skipped);
    }
    if let Some(link) = link {
        std::os::unix::fs::symlink(link, &target)?;
        return Ok(Copied::Link);
    }
    let mut from = fs::File::open(&source)?;
    let mut to = OpenOptions::new().write(true).create_new(true).mode(meta.permissions().mode()).open(&target)?;
    let written = io::copy(&mut from, &mut to).and_then(|size| to.set_permissions(meta.permissions()).map(|()| size));
    match written {
        Ok(size) => Ok(Copied::File(size)),
        Err(error) => {
            let _ = fs::remove_file(&target);
            Err(error)
        }
    }
}

/// Copies `files` from the checkout at `top` into the worktree at `root`, within the limits, and counts those copied.
/// One that can't be copied is said and passed over.
fn copy_files(top: &Path, root: &Path, files: &[PathBuf]) -> u64 {
    let (mut copied, mut bytes) = (0, 0);
    for relative in files {
        if copied >= INCLUDE_FILES {
            break;
        }
        match copy_one(top, root, relative, INCLUDE_BYTES - bytes) {
            Ok(Copied::File(size)) => {
                copied += 1;
                bytes = (bytes + size).min(INCLUDE_BYTES);
            }
            Ok(Copied::Link) => copied += 1,
            Ok(Copied::Skipped) => {}
            Ok(Copied::Full) => break,
            Err(why) => eprintln!("murmello-engine: {} wasn't copied into a new worktree: {why}", relative.display()),
        }
    }
    copied
}

/// Gives the new worktree at `root` the files of the checkout at `top` that git ignores and the include file names, and
/// counts them. It never fails the worktree: what goes wrong is said on stderr.
async fn copy_included(top: &Path, root: &Path) -> u64 {
    let files = match included(top).await {
        Ok(files) => files,
        Err(why) => {
            eprintln!("murmello-engine: the ignored files for a new worktree couldn't be listed: {why}");
            return 0;
        }
    };
    if files.is_empty() {
        return 0;
    }
    let (top, root) = (top.to_path_buf(), root.to_path_buf());
    tokio::task::spawn_blocking(move || copy_files(&top, &root, &files)).await.unwrap_or(0)
}

/// The settings files that say which of a repository's folders a new worktree gets as links to the checkout's own,
/// not copies: Claude Code's, under `worktree.symlinkDirectories`. Claude Code reads that setting for its own
/// worktrees, so one setting serves both. The person's own file is read too (`~/.claude/settings.json`).
const LINK_SETTINGS: [&str; 2] = [".claude/settings.json", ".claude/settings.local.json"];
/// The most folders linked into one worktree.
const LINKS: usize = 50;

/// The folders the settings name for the checkout at `top`, relative to it, each once: only a name inside the
/// repository (no way up or out of it), and never git's own folder.
fn link_names(top: &Path) -> Vec<PathBuf> {
    let own = dirs::home_dir().map(|home| home.join(".claude/settings.json"));
    let files = own.into_iter().chain(LINK_SETTINGS.iter().map(|name| top.join(name)));
    let mut named: Vec<PathBuf> = Vec::new();
    for file in files {
        let settings = fs::read(&file).ok().and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
        let Some(list) = settings.as_ref().and_then(|settings| settings["worktree"]["symlinkDirectories"].as_array())
        else {
            continue;
        };
        for name in list.iter().filter_map(serde_json::Value::as_str) {
            let path = PathBuf::from(name.trim_end_matches('/'));
            let inside = path.components().all(|part| matches!(part, Component::Normal(_)));
            let gits = path.components().next().is_some_and(|first| first.as_os_str() == ".git");
            if inside && !gits && path.components().next().is_some() && !named.contains(&path) {
                named.push(path);
            }
        }
    }
    named.truncate(LINKS);
    named
}

/// Gives the new worktree at `root` the folders the settings name as links to the checkout's own at `top`, so a
/// worktree starts with what an install put there (`node_modules`) and takes no room for it. A folder is linked only
/// where the checkout has it, git ignores it (one git doesn't ignore is the person's work in progress) and the worktree
/// has nothing at that place. What a program then writes there is written in the checkout's folder. Gives the names
/// linked; it never fails the worktree.
async fn link_folders(top: &Path, root: &Path) -> Vec<String> {
    let mut linked = Vec::new();
    for name in link_names(top) {
        let (Some(said), source, place) = (name.to_str(), top.join(&name), root.join(&name)) else { continue };
        let ignored = git(top, &["check-ignore", "-q", "--", said]).await.is_ok();
        if !source.is_dir() || !ignored || place.symlink_metadata().is_ok() {
            continue;
        }
        let made = place
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| std::os::unix::fs::symlink(&source, &place));
        match made {
            Ok(()) => linked.push(said.to_owned()),
            Err(why) => eprintln!("murmello-engine: {said} wasn't linked into a new worktree: {why}"),
        }
    }
    if !linked.is_empty() {
        exclude_links(top, &linked).await;
    }
    linked
}

/// Names each link in the repository's own exclude file (`info/exclude`, which is never committed). A pattern that
/// ignores a folder (`node_modules/`) doesn't match a link of that name, so the link would show as a new file in the
/// worktree, and be committed with everything else.
async fn exclude_links(top: &Path, linked: &[String]) {
    let Ok(common) = git(top, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).await else { return };
    let file = Path::new(&common).join("info").join("exclude");
    let had = fs::read_to_string(&file).unwrap_or_default();
    let missing: Vec<String> = linked
        .iter()
        .map(|name| format!("/{name}"))
        .filter(|pattern| !had.lines().any(|line| line.trim() == pattern))
        .collect();
    if missing.is_empty() {
        return;
    }
    let mut next = had;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(&missing.join("\n"));
    next.push('\n');
    let written = file.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&file, next));
    if let Err(why) = written {
        eprintln!("murmello-engine: a new worktree's links couldn't be named in {}: {why}", file.display());
    }
}

/// The choices a new worktree is made with: what a turn's end does with it and how its work lands.
pub struct Choices {
    pub finish: Option<String>,
    pub method: Option<String>,
}

/// Makes the worktree an agent works in, at `<worktrees>/<agent>`, and keeps what it was made from at `kept`. A branch
/// the person named must be new; one named for them (`named` false) takes the first free one of `<branch>`,
/// `<branch>-2`, `<branch>-3`…, so agents started in one folder under one name each get their own.
#[allow(clippy::too_many_arguments, reason = "each is one thing the worktree is made from")]
pub async fn make(
    folder: &Path,
    worktrees: &Path,
    agent: &str,
    base: WorktreeBase,
    branch: String,
    named: bool,
    choices: Choices,
    kept: &Path,
) -> Result<AgentWorktree, Refused> {
    let Ok(top) = git(folder, &["rev-parse", "--show-toplevel"]).await else {
        return Err(Refused::NotARepository);
    };
    let taken = |name: String| async move {
        git(folder, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")]).await.is_ok()
    };
    let mut branch = branch;
    if taken(branch.clone()).await {
        if named {
            return Err(Refused::BranchExists);
        }
        let mut free = None;
        for n in 2..1000 {
            let next = format!("{branch}-{n}");
            if !taken(next.clone()).await {
                free = Some(next);
                break;
            }
        }
        branch = free.ok_or(Refused::BranchExists)?;
    }
    let from = base_ref(folder, &base).await?;
    let landing = landing_branch(folder, &base).await;
    std::fs::create_dir_all(worktrees).map_err(|error| Refused::Failed(error.to_string()))?;
    let path: PathBuf = worktrees.join(agent);
    let target = path.to_string_lossy().into_owned();
    git(folder, &["worktree", "add", "-b", &branch, &target, &from]).await.map_err(Refused::Failed)?;
    let started_at = git(&path, &["rev-parse", "HEAD"]).await.unwrap_or_default();
    let copied = copy_included(Path::new(&top), &path).await;
    let linked = link_folders(Path::new(&top), &path).await;
    Kept {
        repository: top,
        base: landing,
        started_at,
        finish: choices.finish.unwrap_or_else(|| "ask".into()),
        method: choices.method.unwrap_or_else(|| "merge".into()),
        landed_tip: None,
        copied,
        linked,
    }
    .write(kept);
    Ok(AgentWorktree { path: target, base, branch, adopted: false })
}

/// Why a folder can't be taken up as an agent's worktree.
pub enum Unfit {
    /// It isn't a worktree of a repository beside its main checkout, on a branch.
    NotAWorktree,
    /// Its repository is neither in the agent's folder nor around it.
    Elsewhere,
}

/// Takes up a worktree an agent's own session moved into, as the engine's record of where the agent works: the
/// worktree at `path` must be one of a repository that is in the agent's `folder` or holds it. Its work lands in the
/// branch the repository's main checkout is on. Nothing is copied or linked into it: whoever made it did that.
pub async fn adopt(folder: &Path, path: &Path) -> Result<(AgentWorktree, Kept), Unfit> {
    let real = |path: &Path| fs::canonicalize(path).map_err(|_| Unfit::NotAWorktree);
    let path = real(path)?;
    let top = git(&path, &["rev-parse", "--show-toplevel"]).await.map_err(|_| Unfit::NotAWorktree)?;
    // The first worktree git lists is the repository's main checkout.
    let listed = git(&path, &["worktree", "list", "--porcelain"]).await.map_err(|_| Unfit::NotAWorktree)?;
    let main = listed.lines().next().and_then(|line| line.strip_prefix("worktree ")).ok_or(Unfit::NotAWorktree)?;
    let main = real(Path::new(main))?;
    if real(Path::new(&top))? != path || main == path {
        return Err(Unfit::NotAWorktree);
    }
    let folder = real(folder).map_err(|_| Unfit::Elsewhere)?;
    if !main.starts_with(&folder) && !folder.starts_with(&main) {
        return Err(Unfit::Elsewhere);
    }
    let branch = git(&path, &["symbolic-ref", "--short", "-q", "HEAD"]).await.map_err(|_| Unfit::NotAWorktree)?;
    let base = WorktreeBase::Named(BaseWord::Current);
    let landing = landing_branch(&main, &base).await;
    let started_at = match &landing {
        Some(landing) => git(&path, &["merge-base", &format!("refs/heads/{landing}"), "HEAD"]).await.ok(),
        None => None,
    };
    let started_at = match started_at {
        Some(commit) => commit,
        None => git(&path, &["rev-parse", "HEAD"]).await.unwrap_or_default(),
    };
    let kept = Kept {
        repository: main.to_string_lossy().into_owned(),
        base: landing,
        started_at,
        finish: "ask".into(),
        method: "merge".into(),
        landed_tip: None,
        copied: 0,
        linked: Vec::new(),
    };
    Ok((AgentWorktree { path: path.to_string_lossy().into_owned(), base, branch, adopted: true }, kept))
}

/// Lets an agent's worktree go: its checkout is removed, and its branch stays with the commits on it. `repository` is
/// its repository's main checkout, or any folder in it. Forced twice, which also removes one a coding agent locked
/// while its session was in it and never unlocked.
pub async fn remove(repository: &Path, worktree: &AgentWorktree) {
    let _ = git(repository, &["worktree", "remove", "--force", "--force", &worktree.path]).await;
}

/// Where a worktree stands against its base.
pub struct Status {
    pub branch: String,
    pub base: Option<String>,
    pub ahead: u64,
    pub behind: u64,
    pub changed: u64,
    pub conflicts: Vec<String>,
}

async fn conflicted(dir: &Path) -> Vec<String> {
    git(dir, &["diff", "--name-only", "--diff-filter=U", "-z"])
        .await
        .map(|text| text.split('\0').filter(|name| !name.is_empty()).map(str::to_owned).collect())
        .unwrap_or_default()
}

pub async fn status(worktree: &AgentWorktree, kept: &Kept) -> Result<Status, String> {
    let dir = Path::new(&worktree.path);
    let branch = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]).await.unwrap_or_else(|_| worktree.branch.clone());
    let changed =
        git(dir, &["status", "--porcelain=v1", "-z"]).await?.split('\0').filter(|line| !line.is_empty()).count();
    let (ahead, behind) = if let Some(base) = &kept.base {
        let counts = git(dir, &["rev-list", "--left-right", "--count", &format!("refs/heads/{base}...HEAD")]).await?;
        let mut parts = counts.split_whitespace().map(|n| n.parse::<u64>().unwrap_or(0));
        let behind = parts.next().unwrap_or(0);
        (parts.next().unwrap_or(0), behind)
    } else {
        let count = git(dir, &["rev-list", "--count", &format!("{}..HEAD", kept.started_at)]).await?;
        (count.parse().unwrap_or(0), 0)
    };
    Ok(Status {
        branch,
        base: kept.base.clone(),
        ahead,
        behind,
        changed: changed as u64,
        conflicts: conflicted(dir).await,
    })
}

/// Why updating or landing a worktree didn't happen, as the contract's refusal codes say it.
#[derive(Debug)]
pub enum Stopped {
    Dirty,
    NoBase,
    UpdateFailed(String),
    MergeFailed(String),
}

/// How an update or a landing went: the outcome's word, the files it stopped on, and the commit it landed.
pub struct Outcome {
    pub word: &'static str,
    pub conflicts: Vec<String>,
    pub commit: Option<String>,
}

/// The base brought into the agent's branch, in its own worktree: its uncommitted work must be committed first. A
/// merge that stops on conflicts is left in progress for the agent to resolve and commit.
pub async fn update(worktree: &AgentWorktree, kept: &Kept) -> Result<Outcome, Stopped> {
    let none = |word| Ok(Outcome { word, conflicts: Vec::new(), commit: None });
    let Some(base) = &kept.base else { return none("current") };
    let dir = Path::new(&worktree.path);
    let pending = conflicted(dir).await;
    if !pending.is_empty() {
        return Ok(Outcome { word: "conflicts", conflicts: pending, commit: None });
    }
    if status(worktree, kept).await.map_err(Stopped::UpdateFailed)?.changed > 0 {
        return Err(Stopped::Dirty);
    }
    let base_ref = format!("refs/heads/{base}");
    if git(dir, &["merge-base", "--is-ancestor", &base_ref, "HEAD"]).await.is_ok() {
        return none("current");
    }
    let message = format!("Merge {base} into {}", worktree.branch);
    match git(dir, &["merge", "--no-edit", "-m", &message, &base_ref]).await {
        Ok(_) => none("merged"),
        Err(said) => {
            let files = conflicted(dir).await;
            if files.is_empty() {
                Err(Stopped::UpdateFailed(said))
            } else {
                Ok(Outcome { word: "conflicts", conflicts: files, commit: None })
            }
        }
    }
}

/// The folder where `branch` is checked out now, if any (the person's checkout or another worktree).
async fn checked_out_at(top: &Path, branch: &str) -> Option<PathBuf> {
    let list = git(top, &["worktree", "list", "--porcelain"]).await.ok()?;
    let wanted = format!("branch refs/heads/{branch}");
    let mut folder = None;
    for line in list.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            folder = Some(PathBuf::from(path));
        } else if line == wanted {
            return folder;
        }
    }
    None
}

/// The agent's branch landed in its base. Its worktree must be clean. Checked with `merge-tree` before anything
/// changes; lands as a fast-forward of the base to a commit made here, in the folder where the base is checked out only
/// when git can move it there without touching the person's uncommitted work, else directly on the branch.
pub async fn merge(worktree: &AgentWorktree, kept: &mut Kept, squash: bool, message: &str) -> Result<Outcome, Stopped> {
    let Some(base) = kept.base.clone() else { return Err(Stopped::NoBase) };
    let top = PathBuf::from(&kept.repository);
    let dir = Path::new(&worktree.path);
    let now = status(worktree, kept).await.map_err(Stopped::MergeFailed)?;
    if now.changed > 0 || !now.conflicts.is_empty() {
        return Err(Stopped::Dirty);
    }
    let base_ref = format!("refs/heads/{base}");
    let old =
        git(&top, &["rev-parse", "--verify", &format!("{base_ref}^{{commit}}")]).await.map_err(|_| Stopped::NoBase)?;
    let tip = git(dir, &["rev-parse", "--verify", "HEAD^{commit}"]).await.map_err(Stopped::MergeFailed)?;
    if git(&top, &["merge-base", "--is-ancestor", &tip, &old]).await.is_ok() {
        return Ok(Outcome { word: "nothing", conflicts: Vec::new(), commit: None });
    }
    let fast_forward = git(&top, &["merge-base", "--is-ancestor", &old, &tip]).await.is_ok();
    let new = if fast_forward && !squash {
        tip.clone()
    } else {
        let output = Command::new("git")
            .arg("-C")
            .arg(&top)
            .args(["merge-tree", "--write-tree", "--name-only", "-z", &old, &tip])
            .output()
            .await
            .map_err(|error| Stopped::MergeFailed(error.to_string()))?;
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let mut fields = text.split('\0');
        let tree = fields.next().unwrap_or_default().trim().to_owned();
        match output.status.code() {
            Some(0) => {}
            Some(1) => {
                let files = fields.take_while(|field| !field.is_empty()).map(str::to_owned).collect();
                return Ok(Outcome { word: "conflicts", conflicts: files, commit: None });
            }
            _ => return Err(Stopped::MergeFailed(String::from_utf8_lossy(&output.stderr).into_owned())),
        }
        let mut args = vec!["commit-tree", tree.as_str(), "-p", old.as_str()];
        if !squash {
            args.extend(["-p", tip.as_str()]);
        }
        args.extend(["-m", message]);
        git(&top, &args).await.map_err(Stopped::MergeFailed)?
    };
    if let Some(folder) = checked_out_at(&top, &base).await {
        git(&folder, &["merge", "--ff-only", "--no-edit", &new]).await.map_err(Stopped::MergeFailed)?;
    } else {
        let note = format!("murmello: land {}", worktree.branch);
        git(&top, &["update-ref", "-m", &note, &base_ref, &new, &old]).await.map_err(Stopped::MergeFailed)?;
    }
    // The agent's branch goes on from what landed, so it has nothing left to land: a squash's branch moves to that
    // commit, a merge's is fast-forwarded to it. Its worktree is clean (checked above), so nothing is lost.
    let follow: [&str; 3] =
        if squash { ["reset", "--keep", new.as_str()] } else { ["merge", "--ff-only", new.as_str()] };
    let _ = git(dir, &follow).await;
    kept.landed_tip = Some(tip);
    Ok(Outcome { word: "landed", conflicts: Vec::new(), commit: Some(new) })
}

/// What an agent made before its choices were kept has them worked out now: its repository, and its base's branch.
pub async fn kept_for(folder: &Path, worktree: &AgentWorktree) -> Kept {
    let repository =
        git(folder, &["rev-parse", "--show-toplevel"]).await.unwrap_or_else(|_| folder.to_string_lossy().into_owned());
    let dir = Path::new(&worktree.path);
    let base = landing_branch(folder, &worktree.base).await;
    let started_at = match &base {
        Some(base) => git(dir, &["merge-base", &format!("refs/heads/{base}"), "HEAD"]).await.unwrap_or_default(),
        None => git(dir, &["rev-parse", "HEAD"]).await.unwrap_or_default(),
    };
    Kept {
        repository,
        base,
        started_at,
        finish: "ask".into(),
        method: "merge".into(),
        landed_tip: None,
        copied: 0,
        linked: Vec::new(),
    }
}
