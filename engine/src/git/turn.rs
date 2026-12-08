//! What changed in an agent's folder since its turn began, told from the folder itself rather than from what the
//! conversation says was edited: as a turn begins the folder is kept as a git tree (the mark), and when the changes
//! are asked the folder as it is then is made a tree the same way. What differs between the two is what changed since,
//! whatever changed it (a tool, a shell command, a formatter) and whether or not it was committed meanwhile.
//!
//! A tree holds the files git tracks as they are in the folder, and the files git doesn't know and doesn't ignore, but
//! for any over `UNTRACKED_BYTES` and any past the first `UNTRACKED_FILES` of the rest. Nothing is written into the
//! person's repository: the objects go to a store of the agent's own (`<agent>/turn/objects`), which reads the
//! repository's objects beside its own, and the index is the agent's too (`<agent>/turn/index`), begun each time as a
//! copy of the repository's so that a tracked file that didn't change isn't hashed again. `<agent>/turn/mark.json`
//! says the mark: its tree, the repository's top folder, and when the turn began.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::Failed;

/// The most files git doesn't know that a tree takes, and the largest of them it takes, in bytes.
const UNTRACKED_FILES: usize = 2_000;
const UNTRACKED_BYTES: u64 = 1_000_000;
/// How long making a tree may take, all of git's work together: a program still running then is stopped.
const WITHIN: Duration = Duration::from_secs(30);
/// How long after a turn began the engine may hear of it and still take its mark. Later than this the engine wasn't
/// following the conversation as the turn began (it tells of it now, having started again), and the folder as it was
/// then is gone.
const LATE_SECONDS: i64 = 10;

#[derive(Serialize, Deserialize)]
struct Mark {
    tree: String,
    /// The top folder of the repository the mark was taken in, with every link in its path followed.
    top: String,
    /// When the turn began.
    at: String,
}

impl Mark {
    fn read(turn: &Path) -> Option<Mark> {
        serde_json::from_slice(&fs::read(turn.join("mark.json")).ok()?).ok()
    }
}

/// The repository a folder is in: its top folder, where its objects are (the main checkout's, for a worktree) and its
/// index, each a full path.
struct Repository {
    top: PathBuf,
    objects: PathBuf,
    index: PathBuf,
}

impl Repository {
    /// None when the folder is in no repository's working tree.
    fn of(folder: &Path, deadline: Instant) -> Option<Repository> {
        let mut git = Command::new("git");
        git.arg("-C").arg(folder).args([
            "rev-parse",
            "--show-toplevel",
            "--git-path",
            "objects",
            "--git-path",
            "index",
        ]);
        let (Some(0), said) = run(&mut git, None, deadline, whole)? else { return None };
        let said = String::from_utf8(said).ok()?;
        let mut lines = said.lines();
        let top = fs::canonicalize(lines.next()?).ok()?;
        // Git says the two as they are reached from the folder, when they are inside it.
        let objects = fs::canonicalize(folder.join(lines.next()?)).ok()?;
        let index = folder.join(lines.next()?);
        Some(Repository { top, objects, index })
    }
}

/// Runs a program to its end, `input` written to it and its output handed to `read` as it comes. One still running at
/// `deadline` is stopped. Its exit code, None when it was stopped or a signal ended it (a closed pipe, when `read`
/// returned before the program had said everything), and what `read` made of its output.
fn run<T: Send>(
    command: &mut Command,
    input: Option<&[u8]>,
    deadline: Instant,
    read: impl FnOnce(ChildStdout) -> T + Send,
) -> Option<(Option<i32>, T)> {
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    let mut child = command.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let stdout = child.stdout.take()?;
    let stdin = child.stdin.take();
    std::thread::scope(|scope| {
        let reading = scope.spawn(move || read(stdout));
        if let (Some(mut stdin), Some(input)) = (stdin, input) {
            scope.spawn(move || {
                let _ = stdin.write_all(input);
            });
        }
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code(),
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };
        Some((code, reading.join().ok()?))
    })
}

/// All a program says, for one that says a line or three.
fn whole(said: ChildStdout) -> Vec<u8> {
    let mut all = Vec::new();
    let _ = said.take(1 << 16).read_to_end(&mut all);
    all
}

/// What a program says read and dropped, for one whose exit code is all that is wanted.
fn unread(mut said: ChildStdout) {
    let _ = std::io::copy(&mut said, &mut std::io::sink());
}

/// Of the files git doesn't know and doesn't ignore, as `ls-files -z` lists them, those a tree takes: the first
/// `UNTRACKED_FILES` that are links, or files of at most `UNTRACKED_BYTES` that can be read. As `update-index -z`
/// reads them.
fn untracked(top: &Path, listed: ChildStdout) -> Vec<u8> {
    let mut taken = Vec::new();
    let mut files = 0;
    for path in BufReader::new(listed).split(0) {
        let Ok(path) = path else { break };
        let here = top.join(OsStr::from_bytes(&path));
        let Ok(found) = fs::symlink_metadata(&here) else { continue };
        let file = found.is_file() && found.len() <= UNTRACKED_BYTES && File::open(&here).is_ok();
        if !file && !found.file_type().is_symlink() {
            continue;
        }
        taken.extend_from_slice(&path);
        taken.push(0);
        files += 1;
        if files == UNTRACKED_FILES {
            break;
        }
    }
    taken
}

/// One of git's alternate object folders as the environment names it: quoted when the path holds what the list reads
/// as its own (the `:` between two folders, a leading `"`).
fn alternate(objects: &str) -> String {
    if objects.contains(':') || objects.starts_with('"') {
        format!("\"{}\"", objects.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        objects.to_owned()
    }
}

/// The folder as it is now, made a tree in the agent's store (`turn`): None when git failed or took past `deadline`.
fn tree(turn: &Path, repository: &Repository, deadline: Instant) -> Option<String> {
    let (objects, index) = (turn.join("objects"), turn.join("index"));
    fs::create_dir_all(&objects).ok()?;
    match fs::copy(&repository.index, &index) {
        // Git takes a file's size and times in an index at their word only when they are older than the index itself:
        // the copy keeps the time of the one it copies, so what git would look at again there it looks at again here.
        Ok(_) => {
            let written = fs::metadata(&repository.index).and_then(|index| index.modified()).ok()?;
            File::options().write(true).open(&index).and_then(|copy| copy.set_modified(written)).ok()?;
        }
        // A repository nothing was ever added to has no index: the tree starts from none.
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let _ = fs::remove_file(&index);
        }
        Err(_) => return None,
    }
    let alternates = alternate(repository.objects.to_str()?);
    let git = |args: &[&str]| {
        let mut git = Command::new("git");
        // A split index keeps part of itself in the repository's own folder: this one is written whole.
        git.arg("-C").arg(&repository.top).args(["-c", "core.splitIndex=false"]).args(args);
        git.env("GIT_OBJECT_DIRECTORY", &objects).env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &alternates);
        git.env("GIT_INDEX_FILE", &index);
        git
    };
    // The files git tracks, as they are now. A file that can't be read is left as the index has it (exit 1).
    let (Some(0 | 1), ()) = run(&mut git(&["add", "-u", "--ignore-errors"]), None, deadline, unread)? else {
        return None;
    };
    // The files it doesn't know: the listing is stopped once enough are taken, so its exit says nothing.
    let listing = &mut git(&["ls-files", "--others", "--exclude-standard", "-z"]);
    let (_, taken) = run(listing, None, deadline, |listed| untracked(&repository.top, listed))?;
    if Instant::now() >= deadline {
        return None;
    }
    if !taken.is_empty() {
        // `--remove`: one that went away since it was listed is passed over.
        let adding = &mut git(&["update-index", "--add", "--remove", "-z", "--stdin"]);
        let (Some(0), ()) = run(adding, Some(&taken), deadline, unread)? else { return None };
    }
    // `--missing-ok`: a repository may lack the objects of files it never checked out, which no tree here changes.
    let (Some(0), said) = run(&mut git(&["write-tree", "--missing-ok"]), None, deadline, whole)? else { return None };
    let tree = String::from_utf8(said).ok()?.trim().to_owned();
    (matches!(tree.len(), 40 | 64) && tree.bytes().all(|b| b.is_ascii_hexdigit())).then_some(tree)
}

/// The mark and everything its turn kept, gone.
fn forget(turn: &Path) {
    // The mark first: no reader is left with one whose objects are going.
    let _ = fs::remove_file(turn.join("mark.json"));
    let _ = fs::remove_dir_all(turn.join("objects"));
    let _ = fs::remove_file(turn.join("index"));
}

/// The mark taken anew for a turn that began at `at`, in place of the last turn's: none is left when the folder is in
/// no repository, or can't be made a tree in time.
fn mark(turn: &Path, folder: &Path, at: String) {
    let deadline = Instant::now() + WITHIN;
    forget(turn);
    let Some(repository) = Repository::of(folder, deadline) else { return };
    let (Some(top), Some(tree)) = (repository.top.to_str(), tree(turn, &repository, deadline)) else { return };
    let said = Mark { tree, top: top.to_owned(), at };
    // Written whole, then put in place: a reader finds the mark or none, never half of one.
    let (written, place) = (turn.join("mark.json.new"), turn.join("mark.json"));
    if let Ok(bytes) = serde_json::to_vec(&said)
        && fs::write(&written, bytes).is_ok()
    {
        let _ = fs::rename(&written, &place);
    }
}

/// The two trees whose difference is what changed since the turn began, and where git reads them from.
pub struct Span {
    pub from: String,
    pub to: String,
    pub objects: String,
    pub alternates: String,
}

/// The mark's tree and the folder's as it is now. None when there is no mark, or the folder is no longer in the
/// repository the mark was taken in (the agent moved into a worktree since).
fn span(turn: &Path, folder: &Path) -> Result<Option<Span>, Failed> {
    let deadline = Instant::now() + WITHIN;
    let Some(mark) = Mark::read(turn) else { return Ok(None) };
    let Some(repository) = Repository::of(folder, deadline).filter(|now| now.top == Path::new(&mark.top)) else {
        return Ok(None);
    };
    let to = tree(turn, &repository, deadline).ok_or_else(|| Failed::Git("the folder wasn't read in time".into()))?;
    let objects = turn.join("objects");
    let (Some(objects), Some(alternates)) = (objects.to_str(), repository.objects.to_str()) else {
        return Ok(None);
    };
    Ok(Some(Span { from: mark.tree, to, objects: objects.to_owned(), alternates: alternate(alternates) }))
}

/// Each agent's store, by its folder: a mark and a reading both write its index, so they take turns.
static STORES: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Mutex::default);

fn store(turn: &Path) -> Arc<tokio::sync::Mutex<()>> {
    STORES.lock().unwrap_or_else(PoisonError::into_inner).entry(turn.to_owned()).or_default().clone()
}

/// Where an agent's mark and store are, in its own folder (`data`) of the engine's.
fn kept_in(data: &Path) -> PathBuf {
    std::path::absolute(data).unwrap_or_else(|_| data.to_owned()).join("turn")
}

/// A turn of the agent's began, at `at` as its event says: the folder it works in (`folder`) is kept as the turn finds
/// it, on a thread of its own, so the conversation is never kept waiting. A turn the engine hears of late gets no
/// mark, and the last turn's goes: it isn't the last turn's any more.
pub fn begins(data: &Path, folder: PathBuf, at: Option<&str>) {
    let turn = kept_in(data);
    let said = at.and_then(|at| at.parse::<jiff::Timestamp>().ok());
    let late = said.is_some_and(|said| jiff::Timestamp::now().as_second() - said.as_second() > LATE_SECONDS);
    let at = at.filter(|_| said.is_some()).map_or_else(crate::now, str::to_owned);
    tokio::spawn(async move {
        let alone = store(&turn).lock_owned().await;
        let taking = tokio::task::spawn_blocking(move || {
            let _alone = alone;
            if late { forget(&turn) } else { mark(&turn, &folder, at) }
        });
        let _ = taking.await;
    });
}

/// What changed in the agent's folder since its turn began, as the two trees to compare: the folder is made a tree
/// now, off the async threads. None when there is no mark for the repository the folder is in.
pub async fn since(data: &Path, folder: &Path) -> Result<Option<Span>, Failed> {
    let (turn, folder) = (kept_in(data), folder.to_owned());
    let slow = || Failed::Git("the folder wasn't read in time".into());
    let alone = tokio::time::timeout(WITHIN, store(&turn).lock_owned()).await.map_err(|_| slow())?;
    let reading = tokio::task::spawn_blocking(move || {
        let _alone = alone;
        span(&turn, &folder)
    });
    reading.await.map_err(|_| slow())?
}

/// When the turn began whose mark the agent has, for a repository whose top folder is `top`; None when it has no mark
/// taken there.
pub fn began(data: &Path, top: &Path) -> Option<String> {
    let mark = Mark::read(&kept_in(data))?;
    (fs::canonicalize(top).ok()? == Path::new(&mark.top)).then_some(mark.at)
}
