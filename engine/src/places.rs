use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub fn home() -> Result<PathBuf, String> {
    if let Some(folder) = std::env::var_os("MURMELLO_HOME").filter(|folder| !folder.is_empty()) {
        return Ok(PathBuf::from(folder));
    }
    dirs::home_dir().map(|home| home.join(".murmello")).ok_or_else(|| "no home folder".to_owned())
}

pub fn data() -> Result<PathBuf, String> {
    if let Some(folder) = std::env::var_os("MURMELLO_ENGINE_DATA").filter(|folder| !folder.is_empty()) {
        return Ok(PathBuf::from(folder));
    }
    Ok(home()?.join("data"))
}

pub fn make_data(data: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(data)
        .map_err(|error| format!("{}: {error}", data.display()))
}

pub fn log(data: &Path) -> PathBuf {
    data.join("engine.log")
}

pub fn program() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

pub fn shipped(release: &str, repository: &str) -> Option<PathBuf> {
    let program = program().ok()?;
    let beside = program.parent()?.join(release);
    let built = program.ancestors().nth(4).map(|root| root.join(repository));
    [Some(beside), built].into_iter().flatten().find(|path| path.is_file())
}

pub fn command() -> Result<PathBuf, String> {
    let stable = home()?.join("bin").join("murmello");
    if stable.exists() { Ok(stable) } else { program() }
}

static SOCKETS: OnceLock<PathBuf> = OnceLock::new();

fn sockets_here() -> PathBuf {
    std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from).join("murmello")
}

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

pub fn sockets() -> PathBuf {
    SOCKETS.get().cloned().unwrap_or_else(sockets_here)
}

pub struct Lock {
    _held: Option<std::fs::File>,
}

fn lock_file(data: &Path) -> PathBuf {
    data.join("engine.lock")
}

impl Lock {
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
        let _ = file.set_len(0).and_then(|()| file.write_all(std::process::id().to_string().as_bytes()));
        Ok(Lock { _held: Some(file) })
    }
}

pub fn holder(data: &Path) -> Option<u32> {
    let file = std::fs::File::open(lock_file(data)).ok()?;
    match file.try_lock() {
        Err(std::fs::TryLockError::WouldBlock) => {
            Some(std::fs::read_to_string(lock_file(data)).ok().and_then(|text| text.trim().parse().ok()).unwrap_or(0))
        }
        Ok(()) | Err(std::fs::TryLockError::Error(_)) => None,
    }
}
