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

const UNTRACKED_FILES: usize = 2_000;
const UNTRACKED_BYTES: u64 = 1_000_000;
const WITHIN: Duration = Duration::from_secs(30);
const LATE_SECONDS: i64 = 10;

#[derive(Serialize, Deserialize)]
struct Mark {
    tree: String,
    top: String,
    at: String,
}

impl Mark {
    fn read(turn: &Path) -> Option<Mark> {
        serde_json::from_slice(&fs::read(turn.join("mark.json")).ok()?).ok()
    }
}

struct Repository {
    top: PathBuf,
    objects: PathBuf,
    index: PathBuf,
}

impl Repository {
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
        let objects = fs::canonicalize(folder.join(lines.next()?)).ok()?;
        let index = folder.join(lines.next()?);
        Some(Repository { top, objects, index })
    }
}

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

fn whole(said: ChildStdout) -> Vec<u8> {
    let mut all = Vec::new();
    let _ = said.take(1 << 16).read_to_end(&mut all);
    all
}

fn unread(mut said: ChildStdout) {
    let _ = std::io::copy(&mut said, &mut std::io::sink());
}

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

fn alternate(objects: &str) -> String {
    if objects.contains(':') || objects.starts_with('"') {
        format!("\"{}\"", objects.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        objects.to_owned()
    }
}

fn tree(turn: &Path, repository: &Repository, deadline: Instant) -> Option<String> {
    let (objects, index) = (turn.join("objects"), turn.join("index"));
    fs::create_dir_all(&objects).ok()?;
    match fs::copy(&repository.index, &index) {
        Ok(_) => {
            let written = fs::metadata(&repository.index).and_then(|index| index.modified()).ok()?;
            File::options().write(true).open(&index).and_then(|copy| copy.set_modified(written)).ok()?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let _ = fs::remove_file(&index);
        }
        Err(_) => return None,
    }
    let alternates = alternate(repository.objects.to_str()?);
    let git = |args: &[&str]| {
        let mut git = Command::new("git");
        git.arg("-C").arg(&repository.top).args(["-c", "core.splitIndex=false"]).args(args);
        git.env("GIT_OBJECT_DIRECTORY", &objects).env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &alternates);
        git.env("GIT_INDEX_FILE", &index);
        git
    };
    let (Some(0 | 1), ()) = run(&mut git(&["add", "-u", "--ignore-errors"]), None, deadline, unread)? else {
        return None;
    };
    let listing = &mut git(&["ls-files", "--others", "--exclude-standard", "-z"]);
    let (_, taken) = run(listing, None, deadline, |listed| untracked(&repository.top, listed))?;
    if Instant::now() >= deadline {
        return None;
    }
    if !taken.is_empty() {
        let adding = &mut git(&["update-index", "--add", "--remove", "-z", "--stdin"]);
        let (Some(0), ()) = run(adding, Some(&taken), deadline, unread)? else { return None };
    }
    let (Some(0), said) = run(&mut git(&["write-tree", "--missing-ok"]), None, deadline, whole)? else { return None };
    let tree = String::from_utf8(said).ok()?.trim().to_owned();
    (matches!(tree.len(), 40 | 64) && tree.bytes().all(|b| b.is_ascii_hexdigit())).then_some(tree)
}

fn forget(turn: &Path) {
    let _ = fs::remove_file(turn.join("mark.json"));
    let _ = fs::remove_dir_all(turn.join("objects"));
    let _ = fs::remove_file(turn.join("index"));
}

fn mark(turn: &Path, folder: &Path, at: String) {
    let deadline = Instant::now() + WITHIN;
    forget(turn);
    let Some(repository) = Repository::of(folder, deadline) else { return };
    let (Some(top), Some(tree)) = (repository.top.to_str(), tree(turn, &repository, deadline)) else { return };
    let said = Mark { tree, top: top.to_owned(), at };
    let (written, place) = (turn.join("mark.json.new"), turn.join("mark.json"));
    if let Ok(bytes) = serde_json::to_vec(&said)
        && fs::write(&written, bytes).is_ok()
    {
        let _ = fs::rename(&written, &place);
    }
}

pub struct Span {
    pub from: String,
    pub to: String,
    pub objects: String,
    pub alternates: String,
}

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

static STORES: LazyLock<Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>> = LazyLock::new(Mutex::default);

fn store(turn: &Path) -> Arc<tokio::sync::Mutex<()>> {
    STORES.lock().unwrap_or_else(PoisonError::into_inner).entry(turn.to_owned()).or_default().clone()
}

fn kept_in(data: &Path) -> PathBuf {
    std::path::absolute(data).unwrap_or_else(|_| data.to_owned()).join("turn")
}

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

pub fn began(data: &Path, top: &Path) -> Option<String> {
    let mark = Mark::read(&kept_in(data))?;
    (fs::canonicalize(top).ok()? == Path::new(&mark.top)).then_some(mark.at)
}
