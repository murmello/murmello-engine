//! The Changes panel's git, in an agent's folder: its repositories, a repository's branches and what changed in it, and
//! what the person does there (switch, start, rename, delete, merge or rebase a branch; put a file or one part of it
//! back; commit; fetch, pull or push; a worktree added or removed; a pull request opened). Each is a small `sh` script
//! of its own (this folder's `.sh` files), run as the person with their own `git`, never with a token of the engine's:
//! a remote is reached only with the credentials the person's git (or GitHub CLI) already has, never asked for; this
//! module runs them and reads what they print.

pub mod turn;
mod usual;

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::model::AgentState;

const PRELUDE: &str = include_str!("prelude.sh");
const CHANGES: &str = include_str!("changes.sh");
const BRANCHES: &str = include_str!("branches.sh");
const BRANCH: &str = include_str!("branch.sh");
const REVERT: &str = include_str!("revert.sh");
const COMMIT: &str = include_str!("commit.sh");
const REPOSITORIES: &str = include_str!("repositories.sh");
const REMOTE: &str = include_str!("remote.sh");
const WORKTREES: &str = include_str!("worktrees.sh");
const PULL_REQUEST: &str = include_str!("pull_request.sh");

/// The most of a diff read, in bytes: the files that don't fit in it come without their lines.
pub const DIFF_LIMIT: usize = 2_000_000;
/// The most lines of one file that may have changed for it to come with them: a generated file would otherwise take
/// the room of all the others.
const FILE_LINES: u64 = 20_000;
/// In a diff that doesn't fit in the limit, the files where at most this many lines changed are read before the
/// others, whose room is what those leave.
const FIRST_LINES: u64 = 1_000;
/// How long a script may take.
const WITHIN: Duration = Duration::from_secs(120);

/// Why a script didn't do what it was asked, as the contract's refusal codes say it.
#[derive(Debug)]
pub enum Failed {
    /// Not a path in the folder, or not a repository.
    NotARepository,
    /// A file named that isn't one.
    NotAFile,
    BranchNotFound,
    CommitNotFound,
    HunkChanged,
    NothingToCommit,
    CommitRefused,
    BranchExists,
    BranchInUse,
    ChangesInTheWay,
    Uncommitted,
    Conflicts,
    BranchNameInvalid,
    BranchCurrent,
    FileNotChanged,
    /// The remote has commits this lacks: a pull comes first.
    Behind,
    NoRemote,
    /// The remote refused who the person is, or wanted to be told.
    RemoteRefused(String),
    /// No GitHub CLI on this computer.
    GhMissing,
    /// The GitHub CLI is signed in to no one.
    GhSignedOut,
    /// GitHub refused a merge: what it said.
    MergeRefused(String),
    /// Anything else: git itself failed, or the script couldn't run.
    Git(String),
}

/// The agent a repository is asked of: where it works, and what its usual base and its turn's mark are told from.
pub struct Whose {
    /// Its id: what is known of its pull request is kept by it.
    pub agent: String,
    /// Where it works: its worktree, else its folder.
    pub folder: PathBuf,
    /// Its own folder in the engine's data, where its turn's mark is kept.
    pub data: PathBuf,
    /// Where its worktree started, as `changes.sh` takes it: `branch:` and the branch's name, `default` for the
    /// repository's default branch, or nothing when it has no worktree or its worktree started from no branch.
    pub started: String,
}

/// A script run in the agent's folder, its arguments after it, with `stdin` given: what it printed.
async fn run(script: &str, folder: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String, Failed> {
    let text = format!("set -eu; cd /\n{PRELUDE}\n{script}");
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(text)
        .arg("sh")
        .arg(folder)
        .args(args)
        .stdin(if stdin.is_some() { std::process::Stdio::piped() } else { std::process::Stdio::null() })
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| Failed::Git(error.to_string()))?;
    if let (Some(bytes), Some(mut input)) = (stdin, child.stdin.take()) {
        let _ = input.write_all(bytes).await;
    }
    let output = tokio::time::timeout(WITHIN, child.wait_with_output())
        .await
        .map_err(|_| Failed::Git("git took too long".into()))?
        .map_err(|error| Failed::Git(error.to_string()))?;
    let said = String::from_utf8_lossy(&output.stdout).into_owned();
    let error = String::from_utf8_lossy(&output.stderr);
    match output.status.code() {
        Some(0) => Ok(said),
        Some(2) if error.contains("not a file") => Err(Failed::NotAFile),
        Some(2) => Err(Failed::NotARepository),
        Some(3) => Err(Failed::BranchNotFound),
        Some(4) => Err(Failed::CommitNotFound),
        Some(75) => Err(Failed::HunkChanged),
        Some(78) => Err(Failed::NothingToCommit),
        Some(79) => Err(Failed::CommitRefused),
        Some(80) => Err(Failed::BranchExists),
        Some(81) => Err(Failed::BranchInUse),
        Some(82) => Err(Failed::ChangesInTheWay),
        Some(83) => Err(Failed::Uncommitted),
        Some(84) => Err(Failed::Conflicts),
        Some(85) => Err(Failed::BranchNameInvalid),
        Some(86) => Err(Failed::BranchCurrent),
        Some(87) => Err(Failed::Behind),
        Some(88) => Err(Failed::NoRemote),
        Some(89) => Err(Failed::RemoteRefused(tail(&error))),
        Some(91) => Err(Failed::GhMissing),
        Some(92) => Err(Failed::GhSignedOut),
        Some(94) => Err(Failed::MergeRefused(tail(&error))),
        code => Err(Failed::Git(format!("git exited {code:?}: {}", tail(&error)))),
    }
}

fn tail(text: &str) -> String {
    let trimmed = text.trim();
    let start = trimmed.char_indices().rev().nth(299).map_or(0, |(at, _)| at);
    trimmed[start..].to_owned()
}

/// Who a commit made here is by when the repository names no one: the person, by their login name.
fn identity() -> (String, String) {
    let name = std::env::var("USER").ok().filter(|name| !name.is_empty()).unwrap_or_else(|| "murmello".into());
    let email = format!("{name}@localhost");
    (name, email)
}

#[derive(Serialize)]
pub struct Line {
    kind: &'static str,
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hunk {
    header: String,
    old_start: u64,
    old_lines: u64,
    new_start: u64,
    new_lines: u64,
    lines: Vec<Line>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangedFile {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    old_path: Option<String>,
    status: &'static str,
    binary: bool,
    additions: u64,
    deletions: u64,
    hunks: Vec<Hunk>,
    /// Its lines were left out, the diff being too large to show them all: no `hunks`, and the counts still hold.
    cut: bool,
}

#[derive(Serialize)]
pub struct Commit {
    sha: String,
    short: String,
    author: String,
    at: String,
    subject: String,
}

/// What a repository's changes are compared with when no base is asked, and which rule chose it.
#[derive(Serialize)]
pub struct Usual {
    base: Option<String>,
    from: &'static str,
}

/// The turn whose mark the agent has: when it began.
#[derive(Serialize)]
pub struct Turn {
    at: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Changes {
    repository: String,
    branch: Option<String>,
    head: Option<String>,
    default_branch: Option<String>,
    base: Option<String>,
    usual: Usual,
    merge_base: Option<String>,
    commit: Option<String>,
    uncommitted: bool,
    commits: Vec<Commit>,
    files: Vec<ChangedFile>,
    truncated: bool,
    turn: Option<Turn>,
    /// The repository's top folder, which a turn's mark is told by.
    #[serde(skip)]
    top: Option<String>,
    /// The diff didn't fit in the limit and came with no list of its files: those past the limit are missing.
    #[serde(skip)]
    short: bool,
}

/// What of a repository's changes is shown, where no commit is named.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Only {
    /// Everything since the branch left the base, committed or not.
    Everything,
    /// What isn't committed yet.
    Uncommitted,
    /// What changed in the folder since the agent's turn began.
    Turn,
}

#[derive(Serialize)]
pub struct Stat {
    repository: String,
    branch: Option<String>,
    base: Option<String>,
    files: u64,
    additions: u64,
    deletions: u64,
    uncommitted: bool,
}

#[derive(Serialize)]
pub struct Branch {
    name: String,
    local: bool,
    remote: bool,
    upstream: Option<String>,
    ahead: u64,
    behind: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_field_names, reason = "the contract names the list `branches`")]
pub struct Branches {
    repository: String,
    current: Option<String>,
    default_branch: Option<String>,
    branches: Vec<Branch>,
}

#[derive(Serialize)]
pub struct Repository {
    path: String,
    branch: Option<String>,
    dirty: bool,
    origin: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ahead: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    behind: Option<u64>,
}

fn sha(value: Option<&String>) -> Option<String> {
    value.filter(|value| value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())).cloned()
}

fn some(value: Option<&String>) -> Option<String> {
    value.filter(|value| !value.is_empty()).cloned()
}

/// The lines a script prints before its diff or its listing: each field by its name (its first), and the commits.
fn header(head: &str) -> (HashMap<String, String>, Vec<Commit>) {
    let mut fields = HashMap::new();
    let mut commits = Vec::new();
    for line in head.split('\n') {
        let Some((name, value)) = line.split_once('\t') else { continue };
        if name != "commit" || !value.contains('\x1f') {
            fields.entry(name.to_owned()).or_insert_with(|| value.to_owned());
            continue;
        }
        let parts: Vec<&str> = value.split('\x1f').collect();
        let [full, short, author, at, subject @ ..] = parts.as_slice() else { continue };
        let Ok(seconds) = at.parse::<i64>() else { continue };
        if sha(Some(&(*full).to_owned())).is_none() || short.is_empty() {
            continue;
        }
        let at = jiff::Timestamp::from_second(seconds).map(|time| time.to_string()).unwrap_or_default();
        commits.push(Commit {
            sha: (*full).to_owned(),
            short: (*short).to_owned(),
            author: (*author).to_owned(),
            at,
            subject: subject.join("\x1f"),
        });
    }
    (fields, commits)
}

/// A path as a diff writes it: itself, or between quotes when it holds what a line can't carry (a quote, a backslash,
/// a tab, a newline, any other control character), each of those as C writes it.
fn unquoted(path: &str) -> String {
    let Some(inner) = path.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) else { return path.to_owned() };
    let mut bytes = Vec::with_capacity(inner.len());
    let mut rest = inner.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match rest.next() {
            Some(b'a') => bytes.push(0x07),
            Some(b'b') => bytes.push(0x08),
            Some(b't') => bytes.push(b'\t'),
            Some(b'n') => bytes.push(b'\n'),
            Some(b'v') => bytes.push(0x0b),
            Some(b'f') => bytes.push(0x0c),
            Some(b'r') => bytes.push(b'\r'),
            // A byte by its number, in three octal digits.
            Some(first @ b'0'..=b'3') => {
                let digit = |byte: Option<u8>| byte.map_or(0, |byte| byte.wrapping_sub(b'0') & 7);
                bytes.push(((first - b'0') << 6) | (digit(rest.next()) << 3) | digit(rest.next()));
            }
            Some(other) => bytes.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A side's path in a diff's `---`/`+++` line, or None for /dev/null.
fn side(line: &str) -> Option<String> {
    let rest = unquoted(line[4..].trim_end_matches('\t'));
    if rest == "/dev/null" {
        return None;
    }
    Some(rest.strip_prefix("a/").or_else(|| rest.strip_prefix("b/")).unwrap_or(&rest).to_owned())
}

fn hunk_header(line: &str) -> Option<(u64, u64, u64, u64, String)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let range = |text: &str| -> Option<(u64, u64)> {
        match text.split_once(',') {
            Some((start, lines)) => Some((start.parse().ok()?, lines.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        }
    };
    let (old_start, old_lines) = range(old)?;
    let (new_start, new_lines) = range(new)?;
    let header = format!("@@ -{old} +{new} @@");
    Some((old_start, old_lines, new_start, new_lines, header))
}

/// git's unified diff, file by file: their paths, how each changed, and its parts. Lines that aren't a diff's are skipped.
fn parse_diff(text: &str) -> Vec<ChangedFile> {
    let mut files: Vec<ChangedFile> = Vec::new();
    let mut file: Option<ChangedFile> = None;
    let mut in_hunk = false;
    let finish = |file: &mut Option<ChangedFile>, files: &mut Vec<ChangedFile>| {
        if let Some(done) = file.take()
            && !done.path.is_empty()
        {
            files.push(done);
        }
    };
    for line in text.split('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            finish(&mut file, &mut files);
            in_hunk = false;
            // The path until `---`/`+++` say it: the `b/` side of this line, read from its end (a path may hold spaces).
            let path = match rest.rfind(" \"b/") {
                Some(at) if rest.ends_with('"') => unquoted(&rest[at + 1..])[2..].to_owned(),
                _ => rest.rfind(" b/").map(|at| rest[at + 3..].to_owned()).unwrap_or_default(),
            };
            file = Some(ChangedFile {
                path,
                old_path: None,
                status: "modified",
                binary: false,
                additions: 0,
                deletions: 0,
                hunks: Vec::new(),
                cut: false,
            });
            continue;
        }
        let Some(current) = file.as_mut() else { continue };
        // Inside a part, every line that starts with a space, + or - is one of its lines: a file's own --- and +++
        // lines only come before its first part.
        if in_hunk && (line.starts_with(' ') || line.starts_with('+') || line.starts_with('-')) {
            let kind = match line.as_bytes()[0] {
                b'+' => "added",
                b'-' => "removed",
                _ => "context",
            };
            if kind == "added" {
                current.additions += 1;
            }
            if kind == "removed" {
                current.deletions += 1;
            }
            if let Some(hunk) = current.hunks.last_mut() {
                hunk.lines.push(Line { kind, text: line[1..].to_owned() });
            }
            continue;
        }
        if line.starts_with("new file mode") {
            current.status = "added";
        } else if line.starts_with("deleted file mode") {
            current.status = "deleted";
        } else if let Some(from) = line.strip_prefix("rename from ") {
            current.old_path = Some(unquoted(from));
            current.status = "renamed";
        } else if let Some(to) = line.strip_prefix("rename to ") {
            current.path = unquoted(to);
        } else if line.starts_with("Binary files ") {
            current.binary = true;
        } else if line.starts_with("--- ") {
            if side(line).is_none() {
                current.status = "added";
            } else if current.status != "renamed" {
                current.old_path = None;
            }
        } else if line.starts_with("+++ ") {
            match side(line) {
                None => current.status = "deleted",
                Some(to) => current.path = to,
            }
        } else if let Some((old_start, old_lines, new_start, new_lines, header)) = hunk_header(line) {
            in_hunk = true;
            current.hunks.push(Hunk { header, old_start, old_lines, new_start, new_lines, lines: Vec::new() });
        }
    }
    finish(&mut file, &mut files);
    files
}

/// The next record of a list, each ended by a NUL: `text` is left at what follows it.
fn record<'a>(text: &mut &'a str) -> Option<&'a str> {
    let (record, rest) = text.split_once('\0')?;
    *text = rest;
    Some(record)
}

/// The list `changes.sh` prints before a diff that isn't whole, and the diff after it. The list is git's
/// (`--raw --numstat -z`): first how each file changed (`:… M` and its path; a renamed one's two, old and new), then
/// each file's counts and its path (`3<TAB>1<TAB>path`; `-` for the counts of a binary one; a renamed one's two paths
/// in the two records after). A file git doesn't know has the counts of a diff from `/dev/null`. An empty record ends
/// it. Each file is as the diff has it when it leaves it out: without its lines, `cut` when it has any.
fn parse_listing(mut text: &str) -> (Vec<ChangedFile>, &str) {
    let mut how: HashMap<&str, &'static str> = HashMap::new();
    let mut files = Vec::new();
    while let Some(first) = record(&mut text).filter(|first| !first.is_empty()) {
        if first.starts_with(':') {
            let letter = first.rsplit(' ').next().and_then(|status| status.chars().next());
            // A renamed file's counts name it by both paths, which say what this would.
            if matches!(letter, Some('R' | 'C')) {
                record(&mut text);
                record(&mut text);
            } else if let Some(path) = record(&mut text) {
                let status = match letter {
                    Some('A') => "added",
                    Some('D') => "deleted",
                    _ => "modified",
                };
                how.insert(path, status);
            }
            continue;
        }
        let mut counts = first.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (counts.next(), counts.next(), counts.next()) else { continue };
        let (old, path) = if path.is_empty() {
            let (Some(old), Some(new)) = (record(&mut text), record(&mut text)) else { break };
            (Some(old), new)
        } else {
            (None, path)
        };
        let binary = added == "-" && removed == "-";
        let count = |text: &str| if binary { Some(0) } else { text.parse::<u64>().ok() };
        let (Some(additions), Some(deletions)) = (count(added), count(removed)) else { continue };
        let (status, old_path) = match old {
            Some("/dev/null") => ("added", None),
            Some(old) => ("renamed", Some(old.to_owned())),
            None => (how.get(path).copied().unwrap_or("modified"), None),
        };
        files.push(ChangedFile {
            path: path.to_owned(),
            old_path,
            status,
            binary,
            additions,
            deletions,
            hunks: Vec::new(),
            cut: additions + deletions > 0,
        });
    }
    (files, text)
}

/// Every file of a list, with its lines where the diff has them: `shown` is the diff's files, `listed` those and the
/// ones it left out, all without lines. A file the list names once may be two of the diff's (one that became a link is
/// taken away, then added). A file only the diff names comes after the rest; with no list, the diff's files are all.
fn with_lines(listed: Vec<ChangedFile>, shown: Vec<ChangedFile>) -> Vec<ChangedFile> {
    if listed.is_empty() {
        return shown;
    }
    let mut places: HashMap<String, Vec<usize>> = HashMap::new();
    for (place, file) in shown.iter().enumerate() {
        places.entry(file.path.clone()).or_default().push(place);
    }
    let mut shown: Vec<Option<ChangedFile>> = shown.into_iter().map(Some).collect();
    let mut files = Vec::with_capacity(listed.len().max(shown.len()));
    for file in listed {
        match places.remove(&file.path) {
            Some(found) => files.extend(found.into_iter().filter_map(|place| shown[place].take())),
            None => files.push(file),
        }
    }
    files.extend(shown.into_iter().flatten());
    files
}

/// What `changes.sh` printed in `mode`, `diff` or `listed`. A file comes without its lines (`cut`) when more of them
/// changed than `FILE_LINES`, or when the diff, cut at its limit, doesn't have them all: the list says such a file,
/// and a diff that came without one is `short`, to be asked again `listed`.
fn parse_changes(repository: &str, output: &str, mode: &str) -> Changes {
    let (head, rest) = output.split_once(&format!("\n{mode}\n")).unwrap_or((output, ""));
    let (fields, commits) = header(head);
    let (listed, diff) = if mode == "listed" { parse_listing(rest) } else { (Vec::new(), rest) };
    // A diff that is all there ends with a line that says so.
    let (diff, whole) = match diff.strip_suffix("whole\n") {
        Some(diff) if diff.is_empty() || diff.ends_with('\n') => (diff, true),
        _ => (diff, false),
    };
    let mut shown = parse_diff(diff);
    // One cut at the limit ends inside the last file it has: what was read of that one is dropped.
    if !whole {
        shown.pop();
    }
    let mut files = with_lines(listed, shown);
    for file in &mut files {
        if file.additions + file.deletions > FILE_LINES {
            file.hunks.clear();
            file.cut = true;
        }
    }
    Changes {
        repository: repository.to_owned(),
        branch: some(fields.get("branch")),
        head: sha(fields.get("head")),
        default_branch: some(fields.get("default")),
        base: some(fields.get("base")),
        usual: Usual {
            base: some(fields.get("usual")),
            from: match fields.get("why").map(String::as_str) {
                Some("pull-request") => "pull-request",
                Some("worktree") => "worktree",
                _ => "default",
            },
        },
        merge_base: sha(fields.get("mergebase")),
        commit: sha(fields.get("commit")),
        uncommitted: fields.get("uncommitted").is_some_and(|value| value == "1"),
        commits,
        truncated: files.iter().any(|file| file.cut),
        files,
        turn: None,
        top: some(fields.get("top")),
        short: !whole && mode != "listed",
    }
}

fn parse_stat(repository: &str, output: &str) -> Stat {
    let (head, rest) = output.split_once("\nstat\n").unwrap_or((output, ""));
    let (fields, _) = header(head);
    let (mut files, mut additions, mut deletions) = (0, 0, 0);
    for line in rest.split('\n') {
        let mut parts = line.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let count = |text: &str| if text == "-" { Some(0) } else { text.parse::<u64>().ok() };
        let (Some(added), Some(removed)) = (count(added), count(removed)) else { continue };
        if path.is_empty() {
            continue;
        }
        files += 1;
        additions += added;
        deletions += removed;
    }
    Stat {
        repository: repository.to_owned(),
        branch: some(fields.get("branch")),
        base: some(fields.get("base")),
        files,
        additions,
        deletions,
        uncommitted: fields.get("uncommitted").is_some_and(|value| value == "1"),
    }
}

/// Each branch once by its name (origin's without `origin/`), latest first, with where it is and what it follows.
fn parse_branches(repository: &str, output: &str) -> Branches {
    let (head, rest) = output.split_once("\nrefs\n").unwrap_or((output, ""));
    let (fields, _) = header(head);
    let mut branches: Vec<Branch> = Vec::new();
    for line in rest.split('\n') {
        let mut parts = line.split('\t');
        let (reference, upstream, track) =
            (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
        let local = reference.starts_with("refs/heads/");
        let name = reference.strip_prefix("refs/heads/").or_else(|| reference.strip_prefix("refs/remotes/origin/"));
        let Some(name) = name.filter(|name| !name.is_empty() && *name != "HEAD") else { continue };
        let at = branches.iter().position(|each| each.name == name).unwrap_or_else(|| {
            branches.push(Branch {
                name: name.to_owned(),
                local: false,
                remote: false,
                upstream: None,
                ahead: 0,
                behind: 0,
            });
            branches.len() - 1
        });
        let branch = &mut branches[at];
        if local {
            // `ahead 1, behind 2`, either alone, `gone`, or nothing.
            let count = |word: &str| {
                track
                    .split(", ")
                    .find_map(|part| part.strip_prefix(word).and_then(|rest| rest.strip_prefix(' ')))
                    .and_then(|said| said.parse().ok())
                    .unwrap_or(0)
            };
            branch.local = true;
            branch.upstream = (!upstream.is_empty() && track != "gone").then(|| upstream.to_owned());
            branch.ahead = count("ahead");
            branch.behind = count("behind");
        } else {
            branch.remote = true;
        }
    }
    Branches {
        repository: repository.to_owned(),
        current: some(fields.get("current")),
        default_branch: some(fields.get("default")),
        branches,
    }
}

/// An origin as an answer may carry it: a URL's user and password left out, since a remote URL can hold a token.
/// An `ssh://` URL keeps its user, which names an account on the host and is no secret.
fn shown_origin(origin: &str) -> String {
    let Some((scheme, rest)) = origin.split_once("://") else { return origin.to_owned() };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let Some(at) = rest[..authority_end].rfind('@') else { return origin.to_owned() };
    let user = &rest[..at];
    let after = &rest[at + 1..];
    if scheme.eq_ignore_ascii_case("ssh") {
        let name = user.split(':').next().unwrap_or("");
        if !name.is_empty() {
            return format!("{scheme}://{name}@{after}");
        }
    }
    format!("{scheme}://{after}")
}

fn parse_repositories(output: &str) -> Vec<Repository> {
    let mut found: Vec<Repository> = Vec::new();
    for line in output.split('\n') {
        let fields: Vec<&str> = line.split('\t').collect();
        let [path, branch, dirty, origin, ahead, behind] = fields.as_slice() else { continue };
        if path.is_empty() {
            continue;
        }
        let count = |text: &str| text.parse::<u64>().ok().filter(|n| *n < 10_000_000);
        found.push(Repository {
            path: (*path).to_owned(),
            branch: (!branch.is_empty()).then(|| (*branch).to_owned()),
            dirty: *dirty == "1",
            origin: (!origin.is_empty()).then(|| shown_origin(origin)),
            ahead: count(ahead),
            behind: count(behind),
        });
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    found
}

/// The repositories in an agent's folder.
pub async fn repositories(folder: &Path) -> Result<Vec<Repository>, Failed> {
    // The listing runs in the folder itself, with no repository argument.
    let text = format!("set -eu; cd /\n{REPOSITORIES}");
    let output = tokio::time::timeout(
        WITHIN,
        Command::new("/bin/sh").arg("-c").arg(text).arg("sh").arg(folder).kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| Failed::Git("git took too long".into()))?
    .map_err(|error| Failed::Git(error.to_string()))?;
    if !output.status.success() {
        return Err(Failed::Git(tail(&String::from_utf8_lossy(&output.stderr))));
    }
    Ok(parse_repositories(&String::from_utf8_lossy(&output.stdout)))
}

/// What `changes.sh` says of a repository of an agent's, compared with `base` or, when none is asked, with its usual
/// base. Everything that defaults a base asks here (the changes, their totals, a file put back), so all of it defaults
/// alike: the script chooses the usual base from what this gives it, the base of the pull request known for the agent
/// and where its worktree started. An ask with no base also has that pull request read again in the background when
/// what is known of it is stale, never waiting for it. The pairs are a commit or a run of them (its newest, its
/// oldest), and the script's `MODE`, `ONLY` and `WHITESPACE`; `span` is the two trees a turn's changes are read from.
async fn compared(
    whose: &Whose,
    repository: &str,
    base: &str,
    (commit, since): (&str, &str),
    (mode, only, whitespace): (&str, &str, &str),
    span: Option<&turn::Span>,
) -> Result<String, Failed> {
    let (limit, first, most) = (DIFF_LIMIT.to_string(), FIRST_LINES.to_string(), FILE_LINES.to_string());
    let (head, head_base) = usual::known(&whose.agent, repository);
    // Its worktree is the folder's own repository: one deeper in the folder started from nothing the engine knows.
    let started = if repository == "." { whose.started.as_str() } else { "" };
    let trees = span.map_or(["", "", "", ""], |span| [&span.from, &span.to, &span.objects, &span.alternates]);
    let mut args = vec![repository, base, commit, mode, &limit, since, only, &head, &head_base, started];
    args.extend(trees);
    args.extend([whitespace, first.as_str(), most.as_str()]);
    let output = run(CHANGES, &whose.folder, &args, None).await?;
    let said = |name: &str| {
        let fields = output.lines().take_while(|line| *line != mode);
        fields.filter_map(|line| line.split_once('\t')).find_map(|(field, value)| (field == name).then_some(value))
    };
    // A pull request is of a branch origin has: one only here has none to read.
    let pushed = said("pushed") == Some("1");
    if let Some(branch) = said("branch").filter(|branch| base.is_empty() && pushed && !branch.is_empty()) {
        usual::read(&whose.folder, &whose.agent, repository, branch);
    }
    Ok(output)
}

/// The repository at `repository` compared with a base branch (`base`, else its usual one), with the branch's commits
/// since it left it. What changed: one commit (`commit`), or the run of commits from `since` to `commit` as one; else
/// what `only` says: what isn't committed yet, what changed in the folder since the agent's turn began (nothing when
/// it has no mark taken in this repository), or everything since the branch left the base. With `hide_whitespace`,
/// without the changes that are only of whitespace. Every file that changed is there, with its lines unless the diff
/// is too large for them (`parse_changes`).
pub async fn changes(
    whose: &Whose,
    repository: &str,
    base: &str,
    (commit, since): (&str, &str),
    only: Only,
    hide_whitespace: bool,
) -> Result<Changes, Failed> {
    let span = if only == Only::Turn { turn::since(&whose.data, &whose.folder).await? } else { None };
    let shown = match only {
        Only::Everything => "",
        Only::Uncommitted => "uncommitted",
        Only::Turn => "turn",
    };
    let whitespace = if hide_whitespace { "hide" } else { "" };
    let span = span.as_ref();
    let read = |mode: &'static str| async move {
        let output = compared(whose, repository, base, (commit, since), (mode, shown, whitespace), span).await?;
        Ok::<_, Failed>(parse_changes(repository, &output, mode))
    };
    let mut found = read("diff").await?;
    // The diff alone is all there is to read while it fits in the limit. One that doesn't is read again after the
    // list of its files, which costs git a second look at every one of them.
    if found.short {
        found = read("listed").await?;
    }
    let began = found.top.as_deref().and_then(|top| turn::began(&whose.data, Path::new(top)));
    found.turn = began.map(|at| Turn { at });
    // The mark is of the repository the agent works in: another one in its folder has no turn to show.
    if only == Only::Turn && found.turn.is_none() {
        found.files.clear();
        found.truncated = false;
    }
    Ok(found)
}

/// The strip's totals for a repository: its lines changed since it left its usual base.
pub async fn stat(whose: &Whose, repository: &str) -> Result<Stat, Failed> {
    let output = compared(whose, repository, "", ("", ""), ("stat", "", ""), None).await?;
    Ok(parse_stat(repository, &output))
}

pub async fn branches(folder: &Path, repository: &str) -> Result<Branches, Failed> {
    Ok(parse_branches(repository, &run(BRANCHES, folder, &[repository], None).await?))
}

/// One of the branch menu's operations: `switch`, `create`, `rename`, `delete`, `merge` or `rebase`, with its `a` and
/// `b` (`branch.sh` says each). The branches as they are after it, and whether it changed anything: a switch to the
/// branch the folder is on, or a merge or rebase of a branch this one already holds, changes nothing.
pub async fn branch(
    folder: &Path,
    repository: &str,
    operation: &str,
    a: &str,
    b: &str,
) -> Result<(Branches, bool), Failed> {
    let (name, email) = identity();
    let output = run(BRANCH, folder, &[repository, operation, a, b, &name, &email], None).await?;
    let changed = !output.lines().take_while(|line| *line != "refs").any(|line| line == "changed\t0");
    Ok((parse_branches(repository, &output), changed))
}

/// One part of one file as a patch git can apply in reverse: the file's header and that part alone.
fn hunk_patch(file: &ChangedFile, hunk: &Hunk) -> String {
    let old = file.old_path.as_deref().unwrap_or(&file.path);
    let from = if file.status == "added" { "/dev/null".to_owned() } else { format!("a/{old}") };
    let to = if file.status == "deleted" { "/dev/null".to_owned() } else { format!("b/{}", file.path) };
    let mut patch = format!("diff --git a/{old} b/{}\n--- {from}\n+++ {to}\n{}\n", file.path, hunk.header);
    for line in &hunk.lines {
        let mark = match line.kind {
            "added" => '+',
            "removed" => '-',
            _ => ' ',
        };
        let _ = writeln!(patch, "{mark}{}", line.text);
    }
    patch
}

/// A file put back as it was where the branch left `base` (its usual one unless named; the last commit without one),
/// its old path too for a rename, or one part of it when `hunk` names one as the person saw it (its index and header):
/// refused when that part isn't there any more.
pub async fn revert(
    whose: &Whose,
    repository: &str,
    file: &str,
    base: &str,
    hunk: Option<(usize, &str)>,
) -> Result<(), Failed> {
    let folder = whose.folder.as_path();
    let now = changes(whose, repository, base, ("", ""), Only::Everything, false).await?;
    let from = now.merge_base.clone().unwrap_or_else(|| "HEAD".into());
    let changed = now.files.iter().find(|each| each.path == file).ok_or(Failed::FileNotChanged)?;
    if let Some((index, header)) = hunk {
        let part = changed.hunks.get(index).filter(|part| part.header == header && !changed.binary);
        let part = part.ok_or(Failed::HunkChanged)?;
        let patch = hunk_patch(changed, part);
        run(REVERT, folder, &[repository, "patch", &from, &changed.path], Some(patch.as_bytes())).await?;
        return Ok(());
    }
    let mut paths = vec![changed.path.as_str()];
    if let Some(old) = changed.old_path.as_deref() {
        paths.push(old);
    }
    let mut args = vec![repository, "file", from.as_str()];
    args.extend(paths);
    run(REVERT, folder, &args, None).await?;
    Ok(())
}

/// Everything changed in a repository committed with `message`: the new commit.
pub async fn commit(folder: &Path, repository: &str, message: &str) -> Result<String, Failed> {
    let (name, email) = identity();
    let output = run(COMMIT, folder, &[repository, &name, &email], Some(message.as_bytes())).await?;
    let made = output.trim().lines().last().unwrap_or("").to_owned();
    if made.len() == 40 && made.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(made)
    } else {
        Err(Failed::Git("the commit printed no commit".into()))
    }
}

/// A remote operation on the branch a repository is on: `fetch`, `pull` or `push` (`remote.sh` says each). The branches
/// as they are after it.
pub async fn remote(folder: &Path, repository: &str, operation: &str) -> Result<Branches, Failed> {
    Ok(parse_branches(repository, &run(REMOTE, folder, &[repository, operation], None).await?))
}

/// An agent that works in a worktree: its folder, or where its session is now, is in it.
#[derive(Serialize)]
pub struct Inside {
    pub id: String,
    pub name: String,
    pub state: AgentState,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools, reason = "each is a fact of its own the contract names")]
pub struct Worktree {
    path: String,
    branch: Option<String>,
    head: Option<String>,
    /// The repository's main folder, the one its other worktrees hang off.
    main: bool,
    /// The one the agent's folder is in.
    here: bool,
    locked: bool,
    /// Its folder is gone: git lists it until it is removed.
    gone: bool,
    /// How many of its files are changed or new and not committed; none where it couldn't be read.
    uncommitted: Option<u32>,
    /// The first of them, each as `git status --porcelain` says it.
    changed: Vec<String>,
    /// Commits it holds that the default branch lacks; none where the repository has no default branch.
    ahead: Option<u32>,
    /// On no branch: commits it holds that no branch, tag or remote does, which go with it.
    loose: u32,
    /// When its last commit was made, in seconds since 1970.
    committed_at: Option<u64>,
    /// The agents that work in it; the caller says them (`found_in`), the script knowing none.
    agents: Vec<Inside>,
    /// The programs running in it, by name, where this computer says. Never the agent's own worktree's: the script
    /// that asks runs there itself.
    programs: Vec<String>,
}

impl Worktree {
    pub fn path(&self) -> &Path {
        Path::new(&self.path)
    }

    pub fn found_in(&mut self, agent: Inside) {
        self.agents.push(agent);
    }
}

/// A folder as the computer names it, its links followed; as given where it isn't there.
pub fn real(folder: &Path) -> PathBuf {
    std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf())
}

/// Which of some folders a folder is in: the deepest of them, where one lies in another.
pub fn holding(folders: &[PathBuf], folder: &Path) -> Option<usize> {
    let within = folders.iter().enumerate().filter(|(_, each)| folder.starts_with(each));
    within.max_by_key(|(_, each)| each.components().count()).map(|(index, _)| index)
}

/// The most programs named for one worktree.
const PROGRAMS: usize = 6;

fn parse_worktrees(output: &str) -> Vec<Worktree> {
    let mut lines = output.lines();
    let here = lines.next().and_then(|line| line.strip_prefix("here\t")).unwrap_or("").to_owned();
    let mut found: Vec<Worktree> = Vec::new();
    let mut runs: Vec<(&str, &str)> = Vec::new();
    for line in lines {
        if let Some(path) = line.strip_prefix("worktree ") {
            found.push(Worktree {
                path: path.to_owned(),
                branch: None,
                head: None,
                main: found.is_empty(),
                here: path == here,
                locked: false,
                gone: false,
                uncommitted: None,
                changed: Vec::new(),
                ahead: None,
                loose: 0,
                committed_at: None,
                agents: Vec::new(),
                programs: Vec::new(),
            });
        } else if let Some(about) = line.strip_prefix("about\t") {
            let mut parts = about.split('\t');
            let path = parts.next().unwrap_or("");
            if let Some(told) = found.iter_mut().find(|each| each.path == path) {
                told.uncommitted = parts.next().and_then(|count| count.parse().ok());
                told.ahead = parts.next().and_then(|count| count.parse().ok());
                told.loose = parts.next().and_then(|count| count.parse().ok()).unwrap_or(0);
                told.committed_at = parts.next().and_then(|seconds| seconds.parse().ok());
            }
        } else if let Some((path, file)) = line.strip_prefix("file\t").and_then(|file| file.split_once('\t')) {
            if let Some(told) = found.iter_mut().find(|each| each.path == path) {
                told.changed.push(file.to_owned());
            }
        } else if let Some(run) = line.strip_prefix("runs\t").and_then(|run| run.split_once('\t')) {
            runs.push(run);
        } else if let Some(last) = found.last_mut() {
            if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                last.branch = Some(branch.to_owned());
            } else if let Some(head) = line.strip_prefix("HEAD ") {
                last.head = sha(Some(&head.to_owned()));
            } else if line == "locked" || line.starts_with("locked ") {
                last.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                last.gone = true;
            }
        }
    }
    let folders: Vec<PathBuf> = found.iter().map(|each| real(each.path())).collect();
    for (command, folder) in runs {
        let Some(told) = holding(&folders, Path::new(folder)).map(|index| &mut found[index]) else { continue };
        if !told.here && told.programs.len() < PROGRAMS && !told.programs.iter().any(|known| known == command) {
            told.programs.push(command.to_owned());
        }
    }
    found
}

/// A repository's worktrees and what each holds, after `add` (branch `a` from `b`) when asked, else as they are
/// (`list`).
pub async fn worktrees(
    folder: &Path,
    repository: &str,
    operation: &str,
    a: &str,
    b: &str,
) -> Result<Vec<Worktree>, Failed> {
    Ok(parse_worktrees(&run(WORKTREES, folder, &[repository, operation, a, b], None).await?))
}

/// What becomes of what a worktree holds uncommitted as it is removed: the removal is refused, it is committed to the
/// worktree's branch first with a message, or it goes with the folder.
pub enum Uncommitted<'a> {
    Refused,
    Committed(&'a str),
    Discarded,
}

/// A repository's worktrees after the one at `path` was removed.
pub async fn remove_worktree(
    folder: &Path,
    repository: &str,
    path: &str,
    uncommitted: Uncommitted<'_>,
) -> Result<Vec<Worktree>, Failed> {
    let (name, email) = identity();
    let (how, message) = match uncommitted {
        Uncommitted::Refused => ("", None),
        Uncommitted::Committed(message) => ("commit", Some(message.as_bytes())),
        Uncommitted::Discarded => ("discard", None),
    };
    let output = run(WORKTREES, folder, &[repository, "remove", path, how, &name, &email], message).await?;
    Ok(parse_worktrees(&output))
}

/// What the worktree at `path` takes on disk, in bytes.
pub async fn worktree_size(folder: &Path, repository: &str, path: &str) -> Result<u64, Failed> {
    let output = run(WORKTREES, folder, &[repository, "size", path], None).await?;
    let kilobytes: u64 = output.trim().parse().map_err(|_| Failed::Git("the size printed no number".into()))?;
    Ok(kilobytes.saturating_mul(1024))
}

/// Whether pull requests can be opened from here: `ready`, `missing` (no GitHub CLI) or `signed-out`.
pub async fn pull_requests_ready(folder: &Path, repository: &str) -> Result<String, Failed> {
    Ok(run(PULL_REQUEST, folder, &[repository, "ready"], None).await?.trim().to_owned())
}

/// A pull request of branch `head` into `base`, pushed first: whether it was opened now or was open already, and its
/// address. One opened now is `head`'s, into `base`: the usual base learns it. One open already may ask to go
/// elsewhere, so what was known is dropped and read again.
pub async fn open_pull_request(
    whose: &Whose,
    repository: &str,
    head: &str,
    base: &str,
    title: &str,
    body: &str,
    draft: bool,
) -> Result<(bool, String), Failed> {
    let args = [repository, "open", head, base, title, body, if draft { "1" } else { "0" }];
    let output = run(PULL_REQUEST, &whose.folder, &args, None).await?;
    let line = output.lines().last().unwrap_or("");
    let (state, url) = line.split_once('\t').unwrap_or(("", ""));
    if !url.starts_with("https://") {
        return Err(Failed::Git("the pull request printed no address".into()));
    }
    let existed = state == "exists";
    if existed {
        usual::forget(&whose.agent, repository);
    } else {
        usual::learn(&whose.agent, repository, head, Some(base.to_owned()));
    }
    Ok((existed, url.to_owned()))
}

/// A pull request and what stands around it, each as the GitHub CLI says it.
pub struct PullRequests {
    /// The branch the repository is on; empty when it is on none.
    pub branch: String,
    /// The one shown (`gh pr view --json`); None when the branch has none.
    pub shown: Option<Value>,
    /// The repository is on GitHub at all.
    pub github: bool,
    /// Every pull request asked from the shown one's branch, the latest first (`gh pr list --json`).
    pub all: Vec<Value>,
    /// The workflow runs the shown one's merge started (`gh run list --json`); None unless it is merged, or when they
    /// couldn't be read.
    pub runs: Option<Vec<Value>>,
}

/// How long after a merge a workflow run on its commit is still taken as started by it, in seconds: time for a run
/// that follows another, and short enough that the scheduled runs of that while fit in one read.
const RUNS_WITHIN: i64 = 2 * 60 * 60;

/// Whether what `gh` printed of a pull request says it is in `state` (`OPEN`, `MERGED` or `CLOSED`).
fn in_state(pull_request: &Value, state: &str) -> bool {
    pull_request["state"].as_str().is_some_and(|said| said.eq_ignore_ascii_case(state))
}

/// The repository a pull request is asked into, as `gh` takes one (`host/owner/name`), from its address.
fn place_of(pull_request: &Value) -> Option<&str> {
    let (place, _) = pull_request["url"].as_str()?.strip_prefix("https://")?.split_once("/pull/")?;
    let plain = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    (place.split('/').count() == 3 && place.split('/').all(plain)).then_some(place)
}

/// What `view` printed: the branch the repository is on, pull request `number` (the branch's own with none), and
/// whether the repository is on GitHub.
async fn view(folder: &Path, repository: &str, number: Option<u64>) -> Result<(String, Option<Value>, bool), Failed> {
    let asked = number.map(|number| number.to_string()).unwrap_or_default();
    let output = run(PULL_REQUEST, folder, &[repository, "view", &asked], None).await?;
    let (branch, said) = output.split_once('\n').unwrap_or(("", &output));
    let (found, github) = match said.trim() {
        "none" => (None, true),
        "elsewhere" => (None, false),
        said => {
            let found = serde_json::from_str(said)
                .map_err(|error| Failed::Git(format!("gh printed no pull request: {error}")))?;
            (Some(found), true)
        }
    };
    Ok((branch.to_owned(), found, github))
}

/// Every pull request asked from the same branch as `shown`, the latest first, `shown` among them: itself alone when
/// the others can't be read.
async fn others(folder: &Path, repository: &str, shown: &Value) -> Vec<Value> {
    let head = (place_of(shown), shown["headRefName"].as_str(), shown["headRepositoryOwner"]["login"].as_str());
    let mut all: Vec<Value> = match head {
        (Some(place), Some(branch), Some(owner)) => {
            run(PULL_REQUEST, folder, &[repository, "list", place, branch, owner], None)
                .await
                .ok()
                .and_then(|said| serde_json::from_str(said.trim()).ok())
                .unwrap_or_default()
        }
        _ => Vec::new(),
    };
    if !all.iter().any(|each| each["number"] == shown["number"]) {
        let brief = ["number", "title", "url", "state", "isDraft", "baseRefName", "createdAt"];
        all.insert(0, brief.into_iter().map(|field| (field.to_owned(), shown[field].clone())).collect());
    }
    all
}

/// The workflow runs the merge of `shown` started: those of its merge commit on the branch it went into, begun by the
/// push or by what followed it, from a minute before it was merged (clocks differ) to `RUNS_WITHIN` after. None unless
/// it is merged, or when they can't be read.
async fn merge_runs(folder: &Path, repository: &str, shown: &Value) -> Option<Vec<Value>> {
    if !in_state(shown, "MERGED") {
        return None;
    }
    let commit = shown["mergeCommit"]["oid"]
        .as_str()
        .filter(|oid| oid.len() == 40 && oid.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let merged = shown["mergedAt"].as_str()?.parse::<jiff::Timestamp>().ok()?.as_second();
    let at = |seconds: i64| jiff::Timestamp::from_second(seconds).ok().map(|time| time.to_string());
    let within = format!("{}..{}", at(merged - 60)?, at(merged + RUNS_WITHIN)?);
    let (place, base) = (place_of(shown)?, shown["baseRefName"].as_str()?);
    let said = run(PULL_REQUEST, folder, &[repository, "runs", place, commit, base, &within], None).await.ok()?;
    serde_json::from_str(said.trim()).ok()
}

/// Pull request `number` of the repository, or with none the one of the branch it is on: one still open before a
/// later one that is merged or closed, else the one `gh` finds. With it, the others asked from its branch and, once it
/// is merged, what its merge started. Asked with no number, the usual base learns what it says: the branch an open
/// one asks to go into, or that the branch has none open.
pub async fn pull_request(whose: &Whose, repository: &str, number: Option<u64>) -> Result<PullRequests, Failed> {
    let folder = &whose.folder;
    let (branch, mut shown, github) = view(folder, repository, number).await?;
    let (mut all, mut runs) = (Vec::new(), None);
    if let Some(found) = &shown {
        (all, runs) = tokio::join!(others(folder, repository, found), merge_runs(folder, repository, found));
        let open = all.iter().find(|each| in_state(each, "OPEN")).and_then(|each| each["number"].as_u64());
        if let (None, false, Some(open)) = (number, in_state(found, "OPEN"), open)
            && let (_, Some(again), _) = view(folder, repository, Some(open)).await?
        {
            (shown, runs) = (Some(again), None);
        }
    }
    if number.is_none() {
        usual::learn(&whose.agent, repository, &branch, usual::open_base(shown.as_ref()));
    }
    Ok(PullRequests { branch, shown, github, all, runs })
}

/// Pull request `number` (with none, the one of the branch the repository is on), merged by `method` (merge, squash
/// or rebase).
pub async fn merge_pull_request(
    folder: &Path,
    repository: &str,
    method: &str,
    number: Option<u64>,
) -> Result<(), Failed> {
    let asked = number.map(|number| number.to_string()).unwrap_or_default();
    run(PULL_REQUEST, folder, &[repository, "merge", method, &asked], None).await.map(|_| ())
}

/// Pull request `number` (with none, the one of the branch the repository is on), a draft, marked ready for review.
pub async fn undraft_pull_request(folder: &Path, repository: &str, number: Option<u64>) -> Result<(), Failed> {
    let asked = number.map(|number| number.to_string()).unwrap_or_default();
    run(PULL_REQUEST, folder, &[repository, "undraft", &asked], None).await.map(|_| ())
}
