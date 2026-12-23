use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Command;

use crate::allow;

const NAME: &str = "murmello-computer";

fn folder() -> PathBuf {
    allow::data().join("running")
}

fn runs(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

fn copied() -> std::io::Result<PathBuf> {
    let folder = folder();
    for left in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
        let pid = left.file_name().to_str().and_then(|name| name.parse::<i32>().ok());
        if pid.is_some_and(|pid| !runs(pid)) {
            std::fs::remove_dir_all(left.path())?;
        }
    }
    let own = folder.join(std::process::id().to_string());
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&own)?;
    let program = own.join(NAME);
    std::fs::copy(std::env::current_exe()?, &program)?;
    Ok(program)
}

pub fn start() {
    let own = std::process::id().to_string();
    if std::env::current_exe().is_ok_and(|program| program.parent().is_some_and(|at| at.ends_with(&own))) {
        return;
    }
    if let Ok(program) = copied() {
        let _ = Command::new(program).args(std::env::args_os().skip(1)).exec();
    }
}

pub fn end() {
    let _ = std::fs::remove_dir_all(folder().join(std::process::id().to_string()));
}
