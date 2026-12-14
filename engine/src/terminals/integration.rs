use std::path::{Path, PathBuf};

pub enum Taught {
    Zsh { folder: PathBuf },
    Bash { file: PathBuf },
}

const ZSH: [(&str, &str); 4] = [
    (".zshenv", include_str!("shell/zshenv")),
    (".zprofile", include_str!("shell/zprofile")),
    (".zshrc", include_str!("shell/zshrc")),
    (".zlogin", include_str!("shell/zlogin")),
];
const BASH: &str = include_str!("shell/bashrc");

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
