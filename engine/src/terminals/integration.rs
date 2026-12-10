//! How a terminal's shell is taught to mark its commands (`commands`): with startup files of the holder's own, which
//! the shell reads in place of the person's. Each reads the person's first, from where they keep them and as the shell
//! itself would have, so nothing of theirs is changed and the shell starts as it does anywhere else; then the shell is
//! given two functions, one run before each prompt and one before each command, that write the marks. A shell this
//! doesn't know, or one whose files couldn't be written, starts as it always did and marks nothing.

use std::path::{Path, PathBuf};

/// How a shell is pointed at the holder's startup files.
pub enum Taught {
    /// zsh reads its startup files from the folder `ZDOTDIR` names: the four it reads as a login shell are there.
    Zsh { folder: PathBuf },
    /// bash reads the file it is handed with `--rcfile`, which only a shell that isn't a login one reads: the file
    /// reads what a login shell reads.
    Bash { file: PathBuf },
}

const ZSH: [(&str, &str); 4] = [
    (".zshenv", include_str!("shell/zshenv")),
    (".zprofile", include_str!("shell/zprofile")),
    (".zshrc", include_str!("shell/zshrc")),
    (".zlogin", include_str!("shell/zlogin")),
];
const BASH: &str = include_str!("shell/bashrc");

/// The startup files for the shell named `shell` (`zsh`, `bash`), written in the terminal's folder `dir`.
pub fn teach(shell: &str, dir: &Path) -> Option<Taught> {
    let folder = dir.join("shell");
    std::fs::create_dir_all(&folder).ok()?;
    match shell {
        "zsh" => {
            for (name, text) in ZSH {
                std::fs::write(folder.join(name), text).ok()?;
            }
            Some(Taught::Zsh { folder })
        }
        "bash" => {
            let file = folder.join("bashrc");
            std::fs::write(&file, BASH).ok()?;
            Some(Taught::Bash { file })
        }
        _ => None,
    }
}
