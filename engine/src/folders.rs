//! The folders on this computer an agent could work in, found as the person types one (`GET /v1/folders`). A path is
//! read live, one folder at a time. A name is looked for in an index of the folders under the person's home, kept for
//! the engine's life and on disk between lives (`folders.tsv` in its data folder), and kept current by the system's
//! file events: `FSEvents` on macOS, one recursive watch on home; inotify on Linux, one watch on each folder indexed,
//! since a recursive watch there would put one on every folder under home, those the index skips included.
//!
//! The index starts the first time folders are asked for, never as the engine starts: an engine nobody asks never
//! reads the person's home (on macOS, reading it is what shows the system's folder-access prompts, which then come while
//! the person is choosing a folder). It loads what was kept and answers from it at once, scans home again on a thread
//! of its own, and from then on reads a folder again when an event says it changed.
//!
//! Everything here is blocking filesystem work, run off the engine's threads.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, RwLock};
use std::time::{Duration, Instant};

use notify::event::{CreateKind, ModifyKind, RemoveKind};
use notify::{EventKind, RecursiveMode, Watcher as _};
use serde::Serialize;

use crate::files::EXCLUDED;

/// The most folders an answer holds.
pub const MOST: usize = 50;
/// How deep under home the index goes: a folder this many levels down is indexed, but not what is inside it.
const DEPTH: usize = 8;
/// How deep under a repository's top folder the index goes: what is deeper is the repository's own business.
const REPOSITORY_DEPTH: u8 = 3;
/// The most folders the index holds; a scan is breadth-first, so it is the deepest that are left out.
const CAPACITY: usize = 200_000;
/// How long the events about a folder must be quiet before it is read again.
const QUIET: Duration = Duration::from_millis(300);
/// How often an index changed by events is written down, at most.
const WRITE_EVERY: Duration = Duration::from_secs(30);
/// How old a scan may be before an index the system couldn't watch whole is scanned again, when folders are asked for.
const RESCAN_UNWATCHED: Duration = Duration::from_mins(1);
/// The kept index's first line: another is a format this engine doesn't read, and the index is built again.
const FORMAT: &str = "murmello-folders 1";
/// Folders the system shows as one thing (an app, a library, a project bundle): never what an agent works in.
const PACKAGES: [&str; 8] =
    [".app", ".bundle", ".framework", ".photoslibrary", ".musiclibrary", ".tvlibrary", ".xcodeproj", ".xcworkspace"];
/// Linux has no recursive watch of its own: each folder indexed is watched.
const PER_FOLDER: bool = cfg!(target_os = "linux");

/// A folder as the person names it: a full path, their home (`~`), or one from it (`~/`). Whether it is there isn't
/// asked; none when it is none of these, or names home and there is none.
pub fn path_of(named: &str) -> Option<PathBuf> {
    match named.strip_prefix("~/") {
        Some(rest) => Some(dirs::home_dir()?.join(rest)),
        None if named == "~" => dirs::home_dir(),
        None if named.starts_with('/') => Some(PathBuf::from(named)),
        None => None,
    }
}

/// One folder found, as the interface writes it: `~` for home, `~/…` inside it, else its full path.
#[derive(Serialize)]
pub struct Found {
    pub path: String,
    /// It has a `.git`: a folder, or the file a linked worktree or a submodule has.
    pub repository: bool,
}

#[derive(Serialize)]
pub struct Folders {
    pub folders: Vec<Found>,
    /// A first scan, with no index kept from before, is still going: asking again shortly may find more.
    pub indexing: bool,
}

static DATA: OnceLock<PathBuf> = OnceLock::new();
static INDEX: OnceLock<Option<Arc<Index>>> = OnceLock::new();

/// Where the engine keeps its data, said as it starts; the index is only read and made once folders are asked for.
pub fn open(data: &Path) {
    let _ = DATA.set(data.to_owned());
}

/// The folders what was typed could become. Empty or `~`: home's own. A path (`~/…` or `/…`): the folders inside it
/// when it ends in `/`, else those beside it whose names begin as its last part does, then the indexed folders deeper
/// under the same one whose names hold that part. Anything else is a name, looked for in the index (`find_named`).
pub fn find(typed: &str) -> Folders {
    let index = INDEX.get_or_init(Index::start).clone();
    let text = typed.trim();
    let folders = if text.is_empty() || text == "~" || text.starts_with("~/") || text.starts_with('/') {
        find_path(index.as_deref(), if text.is_empty() { "~" } else { text })
    } else {
        find_named(index.as_deref(), text)
    };
    let indexing = index.as_deref().is_some_and(Index::indexing);
    if let Some(index) = &index {
        index.rescan_if_unwatched();
    }
    Folders { folders, indexing }
}

/// A path as `find` reads it, the way the desktop's own completion did: the base is written back as it was typed.
fn find_path(index: Option<&Index>, text: &str) -> Vec<Found> {
    let inside = text == "~" || text.ends_with('/');
    let cut = text.rfind('/').map_or(0, |at| at + 1);
    let written = if inside { text.trim_end_matches('/') } else { text[..cut].trim_end_matches('/') };
    let written = match written {
        "" if text.starts_with('/') => "/",
        "" => "~",
        written => written,
    };
    let begun = if inside { "" } else { &text[cut..] };
    let Some(folder) = path_of(written) else { return Vec::new() };
    let base = if written == "/" { "" } else { written };
    let mut found: Vec<Found> = live(&folder, begun)
        .into_iter()
        .map(|(name, repository)| Found { path: format!("{base}/{name}"), repository })
        .collect();
    if let Some(index) = index
        && !begun.is_empty()
        && found.len() < MOST
        && let Some(under) = index.relative(&folder)
    {
        let shown: HashSet<String> = found.iter().map(|each| each.path.clone()).collect();
        let deeper = index.search(&[], &begun.to_lowercase(), Some(&under), MOST);
        for (key, repository) in deeper {
            let rest = if under.is_empty() { key.as_str() } else { &key[under.len() + 1..] };
            let path = format!("{base}/{rest}");
            if found.len() < MOST && !shown.contains(&path) {
                found.push(Found { path, repository });
            }
        }
    }
    found
}

/// A name as `find` reads it: home's own folders whose names begin with it, read live (when it has no `/`), then the
/// indexed folders whose own name holds its last part and whose path holds each earlier part, in order, all in any
/// case. Those whose name is the part come first, then those whose name begins with it, then the rest; within each,
/// repositories first, then the shallower, then by path.
fn find_named(index: Option<&Index>, text: &str) -> Vec<Found> {
    let name = text.trim_end_matches('/');
    let mut found: Vec<Found> = Vec::new();
    if !name.contains('/')
        && let Some(home) = dirs::home_dir()
    {
        found.extend(
            live(&home, name).into_iter().map(|(name, repository)| Found { path: format!("~/{name}"), repository }),
        );
    }
    let lower = name.to_lowercase();
    let mut parts: Vec<&str> = lower.split('/').filter(|part| !part.is_empty()).collect();
    let (Some(index), Some(last)) = (index, parts.pop()) else { return found };
    let shown: HashSet<String> = found.iter().map(|each| each.path.clone()).collect();
    for (key, repository) in index.search(&parts, last, None, MOST) {
        let path = format!("~/{key}");
        if found.len() < MOST && !shown.contains(&path) {
            found.push(Found { path, repository });
        }
    }
    found
}

/// The folders in one folder whose names begin with `begun`, in any case, each with whether it is a repository, sorted
/// by name in any case: hidden ones only when `begun` begins with `.`, and a link to a folder counts. At most `MOST`.
fn live(folder: &Path, begun: &str) -> Vec<(String, bool)> {
    let Ok(entries) = fs::read_dir(folder) else { return Vec::new() };
    let begun = begun.to_lowercase();
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let shown = (begun.starts_with('.') || !name.starts_with('.')) && name.to_lowercase().starts_with(&begun);
            let kind = entry.file_type().ok()?;
            let folder =
                kind.is_dir() || (kind.is_symlink() && fs::metadata(entry.path()).is_ok_and(|meta| meta.is_dir()));
            (shown && folder).then_some(name)
        })
        .collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), name.clone()));
    names.truncate(MOST);
    names
        .into_iter()
        .map(|name| {
            let repository = fs::symlink_metadata(folder.join(&name).join(".git")).is_ok();
            (name, repository)
        })
        .collect()
}

/// One indexed folder. Its key in the index is its path from home, its parts joined by `/`.
struct Folder {
    repository: bool,
    /// How many levels below the top of the repository it is in it is (0 for that top); none outside one. Home is never
    /// taken as a repository's top here, so a home kept in git is indexed as deep as any other.
    inside: Option<u8>,
    /// The scan that last saw it: what the latest whole scan didn't see is gone once it ends.
    seen: u32,
    /// Its key in lower case, for looking names up in any case.
    lower: Box<str>,
}

/// What a folder holds, as the index reads it.
struct Read {
    repository: bool,
    /// The folders in it the index takes, by name.
    children: Vec<String>,
}

/// What the watcher's thread hands the worker.
#[derive(Default)]
struct Marks {
    /// Folders to read again, by key.
    folders: HashSet<String>,
    /// When the last was marked.
    last: Option<Instant>,
    /// A whole scan was asked for.
    rescan: bool,
}

struct Index {
    /// Home as the person names it, which answers are written from.
    home: PathBuf,
    /// Home where it really is: `FSEvents` reports real paths.
    real: PathBuf,
    /// Home's file system: a folder on another isn't entered.
    device: u64,
    /// Where it is kept; none without a data folder.
    kept: Option<PathBuf>,
    folders: RwLock<BTreeMap<String, Folder>>,
    /// An index there is to answer from: one kept, or a scan ended.
    built: AtomicBool,
    scanning: AtomicBool,
    /// A whole scan was asked for while one ran: another follows it.
    again: AtomicBool,
    /// The number of the latest whole scan.
    generation: AtomicU32,
    /// When the last whole scan ended.
    scanned: Mutex<Option<Instant>>,
    /// The system's limit on watches was reached: some folders aren't watched.
    unwatched: AtomicBool,
    /// Changed since it was last written.
    changed: AtomicBool,
    marks: Mutex<Marks>,
    woken: Condvar,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The key of a folder inside another: `name` in home, `parent/name` deeper.
fn child_key(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_owned() } else { format!("{parent}/{name}") }
}

/// How many levels below home a key is.
fn depth_of(key: &str) -> usize {
    if key.is_empty() { 0 } else { key.matches('/').count() + 1 }
}

fn parent_of(key: &str) -> &str {
    key.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Whether a folder's own folders are indexed: it isn't as deep as the index goes, nor as deep in a repository.
fn lists(depth: usize, inside: Option<u8>) -> bool {
    depth < DEPTH && inside.is_none_or(|levels| levels < REPOSITORY_DEPTH)
}

/// Whether a folder of this name is one the index enters: not hidden, not a cache or build output, not a package, and
/// named in plain text.
fn indexable(name: &str, in_home: bool) -> bool {
    !(name.starts_with('.')
        || EXCLUDED.contains(&name)
        || (in_home && cfg!(target_os = "macos") && name == "Library")
        || PACKAGES.iter().any(|ending| name.ends_with(ending))
        || name.chars().any(char::is_control))
}

impl Index {
    /// The index of the person's home, loaded from what was kept and brought up to date on a thread of its own; none
    /// when there is no home.
    fn start() -> Option<Arc<Index>> {
        let home = dirs::home_dir()?;
        let device = fs::metadata(&home).ok()?.dev();
        let real = fs::canonicalize(&home).unwrap_or_else(|_| home.clone());
        let index = Arc::new(Index {
            kept: DATA.get().map(|data| data.join("folders.tsv")),
            home,
            real,
            device,
            folders: RwLock::default(),
            built: AtomicBool::new(false),
            scanning: AtomicBool::new(false),
            again: AtomicBool::new(false),
            generation: AtomicU32::new(0),
            scanned: Mutex::new(None),
            unwatched: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            marks: Mutex::default(),
            woken: Condvar::new(),
            watcher: Mutex::new(None),
        });
        index.load();
        index.watch();
        let worker = index.clone();
        let _ = std::thread::Builder::new().name("folders".into()).spawn(move || worker.work());
        index.scan();
        Some(index)
    }

    fn indexing(&self) -> bool {
        self.scanning.load(Ordering::Relaxed) && !self.built.load(Ordering::Relaxed)
    }

    /// The key of a folder under home (empty for home), whether it is named from home as the person names it or from
    /// where home really is; none outside it, or for a path that isn't plain text.
    fn relative(&self, path: &Path) -> Option<String> {
        let rest = path.strip_prefix(&self.real).or_else(|_| path.strip_prefix(&self.home)).ok()?;
        let parts: Option<Vec<&str>> = rest.components().map(|part| part.as_os_str().to_str()).collect();
        Some(parts?.join("/"))
    }

    fn path(&self, key: &str) -> PathBuf {
        if key.is_empty() { self.home.clone() } else { self.home.join(key) }
    }

    /// The indexed folders whose own name holds `last` and whose path holds each of `earlier`, in order (all in lower
    /// case), under `under` when it is said and then at least two levels below it: at most `most`, best first.
    fn search(&self, earlier: &[&str], last: &str, under: Option<&str>, most: usize) -> Vec<(String, bool)> {
        let folders = self.folders.read().unwrap_or_else(PoisonError::into_inner);
        let entries: Box<dyn Iterator<Item = (&String, &Folder)>> = match under {
            Some("") => Box::new(folders.iter().filter(|(key, _)| key.contains('/'))),
            Some(under) => {
                let from = format!("{under}/");
                let base = depth_of(under);
                Box::new(
                    folders
                        .range(from.clone()..)
                        .take_while(move |(key, _)| key.starts_with(&from))
                        .filter(move |(key, _)| depth_of(key) >= base + 2),
                )
            }
            None => Box::new(folders.iter()),
        };
        let mut ranked: Vec<(u8, bool, usize, &str, bool)> = entries
            .filter_map(|(key, folder)| {
                let (path, name) = folder.lower.rsplit_once('/').unwrap_or(("", &folder.lower));
                let class = if name == last {
                    0
                } else if name.starts_with(last) {
                    1
                } else if name.contains(last) {
                    2
                } else {
                    return None;
                };
                let mut parts = path.split('/');
                if !earlier.iter().all(|wanted| parts.any(|part| part.contains(wanted))) {
                    return None;
                }
                Some((class, !folder.repository, depth_of(key), key.as_str(), folder.repository))
            })
            .collect();
        if ranked.len() > most {
            ranked.select_nth_unstable(most);
            ranked.truncate(most);
        }
        ranked.sort_unstable();
        ranked.into_iter().map(|(_, _, _, key, repository)| (key.to_owned(), repository)).collect()
    }

    /// What a folder holds that the index takes; an error when it can't be read (or is no longer there).
    fn read(&self, key: &str) -> std::io::Result<Read> {
        let mut read = Read { repository: false, children: Vec::new() };
        for entry in fs::read_dir(self.path(key))? {
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name == ".git" {
                read.repository = true;
                continue;
            }
            if !indexable(&name, key.is_empty()) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.dev() == self.device) {
                read.children.push(name);
            }
        }
        Ok(read)
    }

    /// Reads folders breadth-first from those given, indexing what each holds that the index takes, until the index
    /// is full. A folder that can't be read is dropped, with what was under it.
    fn walk(&self, from: Vec<String>, generation: u32) {
        let mut queue: std::collections::VecDeque<String> = from.into();
        while let Some(key) = queue.pop_front() {
            let Ok(read) = self.read(&key) else {
                if !key.is_empty() {
                    self.drop_folder(&key);
                }
                continue;
            };
            self.watch_folder(&key);
            let mut folders = self.folders.write().unwrap_or_else(PoisonError::into_inner);
            let inside = if key.is_empty() {
                None
            } else {
                let outer = folders.get(parent_of(&key)).and_then(|parent| parent.inside);
                let inside = if read.repository { Some(0) } else { outer.map(|levels| levels.saturating_add(1)) };
                if let Some(folder) = folders.get_mut(&key) {
                    folder.repository = read.repository;
                    folder.inside = inside;
                    folder.seen = generation;
                }
                inside
            };
            if !lists(depth_of(&key), inside) {
                continue;
            }
            for name in read.children {
                let child = child_key(&key, &name);
                if let Some(folder) = folders.get_mut(&child) {
                    folder.seen = generation;
                } else if folders.len() < CAPACITY {
                    let lower = child.to_lowercase().into_boxed_str();
                    folders.insert(child.clone(), Folder { repository: false, inside: None, seen: generation, lower });
                } else {
                    continue;
                }
                queue.push_back(child);
            }
            drop(folders);
            self.changed.store(true, Ordering::Relaxed);
        }
    }

    /// A whole scan of home, on a thread of its own, unless one runs; then another follows it.
    fn scan(self: &Arc<Self>) {
        if self.scanning.swap(true, Ordering::AcqRel) {
            self.again.store(true, Ordering::Relaxed);
            return;
        }
        let index = self.clone();
        let started = std::thread::Builder::new().name("folders-scan".into()).spawn(move || {
            loop {
                let generation = index.generation.fetch_add(1, Ordering::AcqRel) + 1;
                index.walk(vec![String::new()], generation);
                index
                    .folders
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .retain(|_, folder| folder.seen == generation);
                *locked(&index.scanned) = Some(Instant::now());
                index.built.store(true, Ordering::Relaxed);
                index.write();
                if !index.again.swap(false, Ordering::AcqRel) {
                    break;
                }
            }
            index.scanning.store(false, Ordering::Release);
        });
        if started.is_err() {
            self.scanning.store(false, Ordering::Release);
        }
    }

    /// An index the system couldn't watch whole is scanned again when folders are asked for, once its last scan is a
    /// minute old.
    fn rescan_if_unwatched(self: &Arc<Self>) {
        if !self.unwatched.load(Ordering::Relaxed) || self.scanning.load(Ordering::Relaxed) {
            return;
        }
        if locked(&self.scanned).is_none_or(|ended| ended.elapsed() >= RESCAN_UNWATCHED) {
            self.scan();
        }
    }

    /// Reads one folder again: what came into it is indexed (and scanned into), what went is dropped with everything
    /// under it, and whether it is a repository is read again. One that became or stopped being a repository is
    /// indexed again from it, since how deep the index goes under it changed.
    fn refresh(&self, key: &str) {
        let Ok(read) = self.read(key) else {
            if !key.is_empty() {
                self.drop_folder(key);
            }
            return;
        };
        let generation = self.generation.load(Ordering::Acquire);
        let (flipped, wanted, known) = {
            let folders = self.folders.read().unwrap_or_else(PoisonError::into_inner);
            if !key.is_empty() && !folders.contains_key(key) {
                return;
            }
            let flipped = folders.get(key).is_some_and(|folder| folder.repository != read.repository);
            let inside = if key.is_empty() {
                None
            } else if read.repository {
                Some(0)
            } else {
                folders.get(parent_of(key)).and_then(|parent| parent.inside).map(|levels| levels.saturating_add(1))
            };
            let wanted: Vec<String> = if lists(depth_of(key), inside) {
                read.children.iter().map(|name| child_key(key, name)).collect()
            } else {
                Vec::new()
            };
            (flipped, wanted, Self::children(&folders, key))
        };
        if flipped {
            for child in known {
                self.drop_folder(&child);
            }
            self.walk(vec![key.to_owned()], generation);
            return;
        }
        let wanted_set: HashSet<&String> = wanted.iter().collect();
        for gone in known.iter().filter(|child| !wanted_set.contains(child)) {
            self.drop_folder(gone);
        }
        let known_set: HashSet<&String> = known.iter().collect();
        let mut fresh: Vec<String> = Vec::new();
        {
            let mut folders = self.folders.write().unwrap_or_else(PoisonError::into_inner);
            for child in wanted.iter().filter(|child| !known_set.contains(child)) {
                if folders.len() >= CAPACITY {
                    break;
                }
                let lower = child.to_lowercase().into_boxed_str();
                folders.insert(child.clone(), Folder { repository: false, inside: None, seen: generation, lower });
                fresh.push(child.clone());
            }
        }
        if !fresh.is_empty() {
            self.walk(fresh, generation);
            self.changed.store(true, Ordering::Relaxed);
        }
    }

    /// The keys of the folders directly in one.
    fn children(folders: &BTreeMap<String, Folder>, key: &str) -> Vec<String> {
        if key.is_empty() {
            return folders.keys().filter(|child| !child.contains('/')).cloned().collect();
        }
        let from = format!("{key}/");
        folders
            .range(from.clone()..)
            .take_while(|(child, _)| child.starts_with(&from))
            .filter(|(child, _)| !child[from.len()..].contains('/'))
            .map(|(child, _)| child.clone())
            .collect()
    }

    /// A folder dropped from the index, and everything under it.
    fn drop_folder(&self, key: &str) {
        let from = format!("{key}/");
        let gone: Vec<String> = {
            let mut folders = self.folders.write().unwrap_or_else(PoisonError::into_inner);
            let mut gone: Vec<String> = folders
                .range(from.clone()..)
                .take_while(|(child, _)| child.starts_with(&from))
                .map(|(child, _)| child.clone())
                .collect();
            if folders.contains_key(key) {
                gone.push(key.to_owned());
            }
            for each in &gone {
                folders.remove(each);
            }
            gone
        };
        if gone.is_empty() {
            return;
        }
        self.changed.store(true, Ordering::Relaxed);
        if PER_FOLDER && let Some(watcher) = locked(&self.watcher).as_mut() {
            for each in &gone {
                let _ = watcher.unwatch(&self.path(each));
            }
        }
    }

    /// Starts watching home: on macOS, all of it; on Linux, home alone, and each folder as it is indexed.
    fn watch(self: &Arc<Self>) {
        let index = Arc::downgrade(self);
        let made = notify::recommended_watcher(move |happened: notify::Result<notify::Event>| {
            if let Some(index) = index.upgrade() {
                index.happened(happened);
            }
        });
        let Ok(mut watcher) = made else {
            self.unwatched.store(true, Ordering::Relaxed);
            return;
        };
        if !PER_FOLDER && watcher.watch(&self.home, RecursiveMode::Recursive).is_err() {
            self.unwatched.store(true, Ordering::Relaxed);
        }
        *locked(&self.watcher) = Some(watcher);
    }

    /// On Linux, a folder watched as it is indexed, until the system's limit on watches is reached.
    fn watch_folder(&self, key: &str) {
        if !PER_FOLDER || self.unwatched.load(Ordering::Relaxed) {
            return;
        }
        let Some(watcher) =
            locked(&self.watcher).as_mut().map(|watcher| watcher.watch(&self.path(key), RecursiveMode::NonRecursive))
        else {
            return;
        };
        if let Err(error) = watcher
            && matches!(error.kind, notify::ErrorKind::MaxFilesWatch)
        {
            self.unwatched.store(true, Ordering::Relaxed);
        }
    }

    /// An event, on the watcher's thread, handled cheaply: one about a plain file's contents, or a plain file made or
    /// removed, is let go (but a `.git` file, which makes a linked worktree's folder a repository, is not). For the
    /// rest, the folder it names and the folder that holds it are marked to be read again where the index has them.
    /// An event that says to scan again, or an error, asks for a whole scan.
    fn happened(&self, happened: notify::Result<notify::Event>) {
        let mut marks = locked(&self.marks);
        let event = match happened {
            Ok(event) if !event.need_rescan() => event,
            _ => {
                marks.rescan = true;
                drop(marks);
                self.woken.notify_one();
                return;
            }
        };
        let about_git = event.paths.iter().any(|path| path.file_name().is_some_and(|name| name == ".git"));
        let plain = matches!(
            event.kind,
            EventKind::Access(_)
                | EventKind::Create(CreateKind::File)
                | EventKind::Remove(RemoveKind::File)
                | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
        );
        if plain && !about_git {
            return;
        }
        let folders = self.folders.read().unwrap_or_else(PoisonError::into_inner);
        let mut marked = false;
        for path in &event.paths {
            for at in [Some(path.as_path()), path.parent()].into_iter().flatten() {
                if let Some(key) = self.relative(at)
                    && (key.is_empty() || folders.contains_key(&key))
                {
                    marks.folders.insert(key);
                    marked = true;
                }
            }
        }
        drop(folders);
        if marked {
            marks.last = Some(Instant::now());
            drop(marks);
            self.woken.notify_one();
        }
    }

    /// The worker: reads marked folders again once their events are quiet, starts a whole scan when one is asked for,
    /// and writes the index down after changes, at most every `WRITE_EVERY`.
    fn work(self: Arc<Self>) {
        let mut written = Instant::now();
        loop {
            let mut marks = locked(&self.marks);
            loop {
                if marks.rescan || !marks.folders.is_empty() {
                    break;
                }
                let wait = if self.changed.load(Ordering::Relaxed) {
                    WRITE_EVERY.saturating_sub(written.elapsed())
                } else {
                    WRITE_EVERY
                };
                if wait.is_zero() {
                    break;
                }
                marks = self.woken.wait_timeout(marks, wait).unwrap_or_else(PoisonError::into_inner).0;
            }
            while let Some(last) = marks.last
                && last.elapsed() < QUIET
            {
                let rest = QUIET.saturating_sub(last.elapsed());
                drop(marks);
                std::thread::sleep(rest);
                marks = locked(&self.marks);
            }
            let rescan = std::mem::take(&mut marks.rescan);
            let mut folders: Vec<String> = std::mem::take(&mut marks.folders).into_iter().collect();
            marks.last = None;
            drop(marks);
            if rescan {
                self.scan();
            }
            // The shallower first: a folder gone takes what was under it, which then needs no reading of its own.
            folders.sort_by_key(|key| depth_of(key));
            for key in folders {
                self.refresh(&key);
            }
            if self.changed.load(Ordering::Relaxed)
                && written.elapsed() >= WRITE_EVERY
                && !self.scanning.load(Ordering::Relaxed)
            {
                self.write();
                written = Instant::now();
            }
        }
    }

    /// The index kept: its format, the home it is of, then a line for each folder, `1` or `0` for whether it is a
    /// repository and then its key. Written whole beside the old one, then put in its place.
    fn write(&self) {
        let Some(kept) = &self.kept else { return };
        let Some(home) = self.home.to_str() else { return };
        let mut text = format!("{FORMAT}\n{home}\n");
        {
            let folders = self.folders.read().unwrap_or_else(PoisonError::into_inner);
            text.reserve(folders.len() * 48);
            for (key, folder) in folders.iter() {
                text.push(if folder.repository { '1' } else { '0' });
                text.push_str(key);
                text.push('\n');
            }
        }
        self.changed.store(false, Ordering::Relaxed);
        let fresh = kept.with_extension("tsv.new");
        let written = fs::File::create(&fresh)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .and_then(|()| fs::rename(&fresh, kept));
        if let Err(error) = written {
            eprintln!("murmello-engine: the folder index couldn't be written down: {error}");
        }
    }

    /// The index kept from before, when it is of this format and this home; else none, and the first scan builds one.
    fn load(&self) {
        let Some(text) = self.kept.as_ref().and_then(|kept| fs::read_to_string(kept).ok()) else { return };
        let mut lines = text.lines();
        if lines.next() != Some(FORMAT) || lines.next() != self.home.to_str() {
            return;
        }
        let mut folders: BTreeMap<String, Folder> = BTreeMap::new();
        // Written in order, so each folder comes after the one that holds it.
        for line in lines {
            let (repository, key) = match line.split_at_checked(1) {
                Some(("1", key)) => (true, key),
                Some(("0", key)) => (false, key),
                _ => continue,
            };
            if key.is_empty() || folders.len() >= CAPACITY {
                continue;
            }
            let outer = folders.get(parent_of(key)).and_then(|parent| parent.inside);
            let inside = if repository { Some(0) } else { outer.map(|levels| levels.saturating_add(1)) };
            let lower = key.to_lowercase().into_boxed_str();
            folders.insert(key.to_owned(), Folder { repository, inside, seen: 0, lower });
        }
        *self.folders.write().unwrap_or_else(PoisonError::into_inner) = folders;
        self.built.store(true, Ordering::Relaxed);
    }
}
