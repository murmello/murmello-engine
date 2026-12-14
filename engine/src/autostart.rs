use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const LABEL: &str = "io.github.murmello.engine";
const UNIT: &str = "murmello-engine.service";

fn mac() -> bool {
    cfg!(target_os = "macos")
}

fn files() -> Result<(PathBuf, Option<PathBuf>), String> {
    let home = dirs::home_dir().ok_or("no home folder")?;
    if mac() {
        return Ok((home.join("Library").join("LaunchAgents").join(format!("{LABEL}.plist")), None));
    }
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    let units = config.join("systemd").join("user");
    Ok((units.join(UNIT), Some(units.join("default.target.wants").join(UNIT))))
}

pub fn is_on() -> bool {
    files().is_ok_and(|(file, wanted)| file.is_file() && wanted.is_none_or(|link| link.exists()))
}

fn kept() -> Vec<(&'static str, OsString)> {
    ["MURMELLO_HOME", "MURMELLO_ENGINE_DATA"]
        .into_iter()
        .filter_map(|name| Some((name, std::env::var_os(name).filter(|value| !value.is_empty())?)))
        .collect()
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn plist(command: &Path, kept: &[(&str, OsString)]) -> String {
    let environment = if kept.is_empty() {
        String::new()
    } else {
        let pairs = kept.iter().fold(String::new(), |mut pairs, (name, value)| {
            let _ = writeln!(pairs, "    <key>{name}</key>\n    <string>{}</string>", xml(&value.to_string_lossy()));
            pairs
        });
        format!("  <key>EnvironmentVariables</key>\n  <dict>\n{pairs}  </dict>\n")
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{command}</string>
    <string>engine</string>
    <string>start</string>
  </array>
{environment}  <key>RunAtLoad</key>
  <true/>
  <key>AbandonProcessGroup</key>
  <true/>
</dict>
</plist>
"#,
        command = xml(&command.to_string_lossy()),
    )
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
}

fn unit(command: &Path, kept: &[(&str, OsString)]) -> String {
    let command = quoted(&command.to_string_lossy());
    let environment = kept.iter().fold(String::new(), |mut lines, (name, value)| {
        let _ = writeln!(lines, "Environment={}", quoted(&format!("{name}={}", value.to_string_lossy())));
        lines
    });
    format!(
        "[Unit]\nDescription=Murmello engine\n\n[Service]\nType=oneshot\nRemainAfterExit=yes\n{environment}\
         ExecStart={command} engine start\nExecStop={command} engine stop\nKillMode=process\n\n\
         [Install]\nWantedBy=default.target\n"
    )
}

pub fn on(command: &Path) -> Result<PathBuf, String> {
    let (file, wanted) = files()?;
    let said = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    let write = |path: &Path, text: String| {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| said(folder, error))?;
        }
        std::fs::write(path, text).map_err(|error| said(path, error))
    };
    let kept = kept();
    write(&file, if mac() { plist(command, &kept) } else { unit(command, &kept) })?;
    if let Some(link) = wanted {
        if let Some(folder) = link.parent() {
            std::fs::create_dir_all(folder).map_err(|error| said(folder, error))?;
        }
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(Path::new("..").join(UNIT), &link).map_err(|error| said(&link, error))?;
    }
    Ok(file)
}

pub fn off() -> Result<bool, String> {
    let (file, wanted) = files()?;
    let was = file.is_file();
    for path in [Some(file), wanted].into_iter().flatten() {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("{}: {error}", path.display())),
        }
    }
    Ok(was)
}
