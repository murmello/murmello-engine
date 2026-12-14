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

pub const DIFF_LIMIT: usize = 2_000_000;
const FILE_LINES: u64 = 20_000;
const FIRST_LINES: u64 = 1_000;
const WITHIN: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub enum Failed {
    NotARepository,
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
    Behind,
    NoRemote,
    RemoteRefused(String),
    GhMissing,
    GhSignedOut,
    MergeRefused(String),
    Git(String),
}

pub struct Whose {
    pub agent: String,
    pub folder: PathBuf,
    pub data: PathBuf,
    pub started: String,
}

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

#[derive(Serialize)]
pub struct Usual {
    base: Option<String>,
    from: &'static str,
}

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
    #[serde(skip)]
    top: Option<String>,
    #[serde(skip)]
    short: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Only {
    Everything,
    Uncommitted,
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

fn record<'a>(text: &mut &'a str) -> Option<&'a str> {
    let (record, rest) = text.split_once('\0')?;
    *text = rest;
    Some(record)
}

fn parse_listing(mut text: &str) -> (Vec<ChangedFile>, &str) {
    let mut how: HashMap<&str, &'static str> = HashMap::new();
    let mut files = Vec::new();
    while let Some(first) = record(&mut text).filter(|first| !first.is_empty()) {
        if first.starts_with(':') {
            let letter = first.rsplit(' ').next().and_then(|status| status.chars().next());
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

fn parse_changes(repository: &str, output: &str, mode: &str) -> Changes {
    let (head, rest) = output.split_once(&format!("\n{mode}\n")).unwrap_or((output, ""));
    let (fields, commits) = header(head);
    let (listed, diff) = if mode == "listed" { parse_listing(rest) } else { (Vec::new(), rest) };
    let (diff, whole) = match diff.strip_suffix("whole\n") {
        Some(diff) if diff.is_empty() || diff.ends_with('\n') => (diff, true),
        _ => (diff, false),
    };
    let mut shown = parse_diff(diff);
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

pub async fn repositories(folder: &Path) -> Result<Vec<Repository>, Failed> {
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
    let pushed = said("pushed") == Some("1");
    if let Some(branch) = said("branch").filter(|branch| base.is_empty() && pushed && !branch.is_empty()) {
        usual::read(&whose.folder, &whose.agent, repository, branch);
    }
    Ok(output)
}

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
    if found.short {
        found = read("listed").await?;
    }
    let began = found.top.as_deref().and_then(|top| turn::began(&whose.data, Path::new(top)));
    found.turn = began.map(|at| Turn { at });
    if only == Only::Turn && found.turn.is_none() {
        found.files.clear();
        found.truncated = false;
    }
    Ok(found)
}

pub async fn stat(whose: &Whose, repository: &str) -> Result<Stat, Failed> {
    let output = compared(whose, repository, "", ("", ""), ("stat", "", ""), None).await?;
    Ok(parse_stat(repository, &output))
}

pub async fn branches(folder: &Path, repository: &str) -> Result<Branches, Failed> {
    Ok(parse_branches(repository, &run(BRANCHES, folder, &[repository], None).await?))
}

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

pub async fn remote(folder: &Path, repository: &str, operation: &str) -> Result<Branches, Failed> {
    Ok(parse_branches(repository, &run(REMOTE, folder, &[repository, operation], None).await?))
}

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
    main: bool,
    here: bool,
    locked: bool,
    gone: bool,
    uncommitted: Option<u32>,
    changed: Vec<String>,
    ahead: Option<u32>,
    loose: u32,
    committed_at: Option<u64>,
    agents: Vec<Inside>,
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

pub fn real(folder: &Path) -> PathBuf {
    std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf())
}

pub fn holding(folders: &[PathBuf], folder: &Path) -> Option<usize> {
    let within = folders.iter().enumerate().filter(|(_, each)| folder.starts_with(each));
    within.max_by_key(|(_, each)| each.components().count()).map(|(index, _)| index)
}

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

pub async fn worktrees(
    folder: &Path,
    repository: &str,
    operation: &str,
    a: &str,
    b: &str,
) -> Result<Vec<Worktree>, Failed> {
    Ok(parse_worktrees(&run(WORKTREES, folder, &[repository, operation, a, b], None).await?))
}

pub enum Uncommitted<'a> {
    Refused,
    Committed(&'a str),
    Discarded,
}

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

pub async fn worktree_size(folder: &Path, repository: &str, path: &str) -> Result<u64, Failed> {
    let output = run(WORKTREES, folder, &[repository, "size", path], None).await?;
    let kilobytes: u64 = output.trim().parse().map_err(|_| Failed::Git("the size printed no number".into()))?;
    Ok(kilobytes.saturating_mul(1024))
}

pub async fn pull_requests_ready(folder: &Path, repository: &str) -> Result<String, Failed> {
    Ok(run(PULL_REQUEST, folder, &[repository, "ready"], None).await?.trim().to_owned())
}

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

pub struct PullRequests {
    pub branch: String,
    pub shown: Option<Value>,
    pub github: bool,
    pub all: Vec<Value>,
    pub runs: Option<Vec<Value>>,
}

const RUNS_WITHIN: i64 = 2 * 60 * 60;

fn in_state(pull_request: &Value, state: &str) -> bool {
    pull_request["state"].as_str().is_some_and(|said| said.eq_ignore_ascii_case(state))
}

fn place_of(pull_request: &Value) -> Option<&str> {
    let (place, _) = pull_request["url"].as_str()?.strip_prefix("https://")?.split_once("/pull/")?;
    let plain = |part: &str| {
        !part.is_empty()
            && !part.starts_with('-')
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    (place.split('/').count() == 3 && place.split('/').all(plain)).then_some(place)
}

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

pub async fn merge_pull_request(
    folder: &Path,
    repository: &str,
    method: &str,
    number: Option<u64>,
) -> Result<(), Failed> {
    let asked = number.map(|number| number.to_string()).unwrap_or_default();
    run(PULL_REQUEST, folder, &[repository, "merge", method, &asked], None).await.map(|_| ())
}

pub async fn undraft_pull_request(folder: &Path, repository: &str, number: Option<u64>) -> Result<(), Failed> {
    let asked = number.map(|number| number.to_string()).unwrap_or_default();
    run(PULL_REQUEST, folder, &[repository, "undraft", &asked], None).await.map(|_| ())
}
