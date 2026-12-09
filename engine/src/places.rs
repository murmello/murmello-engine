//! Where the engine keeps what is its own, for one person. Nothing here belongs to an app.
//!
//! Its folder is `MURMELLO_HOME`, else `~/.murmello`:
//!
//! - `engine/versions/<version>/`: a release as it is installed (this program, the drivers, the command line), and
//!   `engine/current`, a link to the one in use;
//! - `bin/murmello`: the command's stable path, a link to the program of the release in use;
//! - `releases`: one line, the address `murmello engine update` looks at when it isn't told one;
//! - `data/`: what a running engine keeps and writes.
//!
//! The data folder is `MURMELLO_ENGINE_DATA` where set. It holds the store, each agent's folder, the terminals, the
//! coding agents' releases, where the engine listens (`engine.json`, `remote.json`), its lock (`engine.lock`) and its
//! log (`engine.log`). One data folder is one engine: an engine pointed at another folder runs beside the first, which
//! is how a build from the sources keeps apart from an installed one.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The engine's own folder.
pub fn home() -> Result<PathBuf, String> {
    if let Some(folder) = std::env::var_os("MURMELLO_HOME").filter(|folder| !folder.is_empty()) {
        return Ok(PathBuf::from(folder));
    }
    dirs::home_dir().map(|home| home.join(".murmello")).ok_or_else(|| "no home folder".to_owned())
}

/// Where a running engine keeps its data.
pub fn data() -> Result<PathBuf, String> {
    if let Some(folder) = std::env::var_os("MURMELLO_ENGINE_DATA").filter(|folder| !folder.is_empty()) {
        return Ok(PathBuf::from(folder));
    }
    Ok(home()?.join("data"))
}

/// Makes the data folder where there is none. It holds tokens and conversations: the person's alone from the moment
/// it is made.
pub fn make_data(data: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data)
        .map_err(|error| format!("{}: {error}", data.display()))
}

/// The engine's log: what it says of itself while it runs in the background.
pub fn log(data: &Path) -> PathBuf {
    data.join("engine.log")
}

/// This program, its links followed: the file of the release it is, whichever link it was started through. What an
/// engine starts from here (itself in the background, a terminal's holder) keeps running from that release when the
/// link moves on to a newer one.
pub fn program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

/// A file that comes with the engine: beside this program as a release lays it out (`release`), else in the
/// repository's own build (`repository`, from the repository's top) when this program is one.
pub fn shipped(release: &str, repository: &str) -> Option<PathBuf> {
    let program = program().ok()?;
    let beside = program.parent()?.join(release);
    // `engine/target/<profile>/murmello-engine` is four folders under the repository's top.
    let built = program.ancestors().nth(4).map(|root| root.join(repository));
    [Some(beside), built].into_iter().flatten().find(|path| path.is_file())
}

/// The command as others should call it: its stable path where an engine is installed in this folder, which follows
/// updates, else this program.
pub fn command() -> Result<PathBuf, String> {
    let stable = home()?.join("bin").join("murmello");
    if stable.exists() { Ok(stable) } else { program() }
}

static SOCKETS: OnceLock<PathBuf> = OnceLock::new();

/// The folder the environment gives for sockets: a short one of the person's own (a socket's address holds about a
/// hundred bytes, which a data folder's path could use up).
fn sockets_here() -> PathBuf {
    std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from).join("murmello")
}

/// Settles where this data folder's sockets are, as the engine starts. The folder is written down the first time
/// (`sockets`, one line) and read from there after: the hosts and holders that outlive an engine listen where the
/// engine that started them said, so the next engine must look in the same place even when it is started from a
/// session whose temporary folder is another (a terminal, the login item, SSH).
pub fn open_sockets(data: &Path) -> PathBuf {
    let note = data.join("sockets");
    let kept = std::fs::read_to_string(&note).ok().map(|text| PathBuf::from(text.trim())).filter(|at| at.is_absolute());
    let folder = kept.unwrap_or_else(|| {
        let here = sockets_here();
        if let Err(error) = std::fs::write(&note, format!("{}\n", here.display())) {
            eprintln!("murmello-engine: where its sockets are couldn't be written down: {error}");
        }
        here
    });
    SOCKETS.get_or_init(|| folder).clone()
}

/// Where the sockets of the hosts and holders are: as `open_sockets` settled it, else as the environment gives it.
pub fn sockets() -> PathBuf {
    SOCKETS.get().cloned().unwrap_or_else(sockets_here)
}

/// The lock an engine holds on its data folder for as long as it runs, so a second one never opens the same store.
/// The system lets go of it when the engine's process ends, however it ends. The file holds the engine's process id.
pub struct Lock {
    _held: Option<std::fs::File>,
}

fn lock_file(data: &Path) -> PathBuf {
    data.join("engine.lock")
}

impl Lock {
    /// Takes the folder's lock for this process, or says which process holds it (0 when it didn't say). On a disk
    /// that has no locks, or where the file can't be written, the engine runs without one rather than not at all.
    pub fn take(data: &Path) -> Result<Lock, u32> {
        use std::io::Write as _;
        let unlocked = |error: &dyn std::fmt::Display| {
            eprintln!("murmello-engine: its data folder couldn't be locked: {error}");
            Ok(Lock { _held: None })
        };
        let opened =
            std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lock_file(data));
        let mut file = match opened {
            Ok(file) => file,
            Err(error) => return unlocked(&error),
        };
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(holder(data).unwrap_or(0)),
            Err(std::fs::TryLockError::Error(error)) => return unlocked(&error),
        }
        // Whose it is, for whoever asks (`holder`). The lock holds without it.
        let _ = file.set_len(0).and_then(|()| file.write_all(std::process::id().to_string().as_bytes()));
        Ok(Lock { _held: Some(file) })
    }
}

/// The process that holds a data folder's lock (0 when it holds it without having said which it is); none when no
/// engine holds it.
pub fn holder(data: &Path) -> Option<u32> {
    let file = std::fs::File::open(lock_file(data)).ok()?;
    match file.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => {
            Some(std::fs::read_to_string(lock_file(data)).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(0))
        }
        // Taken just now, so nobody held it (dropping the file lets go of it again); or this disk has no locks.
        Ok(()) | Err(std::fs::TryLockError::Error(_)) => None,
    }
}
