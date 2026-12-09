//! Starting the engine as the person logs in (`murmello engine autostart on|off`), set only when they ask.
//!
//! It is one file the system reads at login, which runs `murmello engine start`: a launchd agent on macOS
//! (`~/Library/LaunchAgents`), a systemd user unit on Linux (`~/.config/systemd/user`, wanted by the session's default
//! target). Nothing is asked of the system when it is set: the file takes effect at the next login, and taking it
//! away undoes it. The engine it starts is the same background process any other start makes, so stopping,
//! restarting and updating it work as they do without it.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const LABEL: &str = "io.github.murmello.engine";
const UNIT: &str = "murmello-engine.service";

fn mac() -> bool {
    cfg!(target_os = "macos")
}

/// The file the system reads at login, and for systemd the link that has the session want it.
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

/// Whether the engine starts at login.
pub fn is_on() -> bool {
    files().is_ok_and(|(file, wanted)| file.is_file() && wanted.is_none_or(|link| link.exists()))
}

/// The engine's own folders, where the person keeps them somewhere else: the engine started at login is that one.
fn kept() -> Vec<(&'static str, OsString)> {
    ["MURMELLO_HOME", "MURMELLO_ENGINE_DATA"]
        .into_iter()
        .filter_map(|name| Some((name, std::env::var_os(name).filter(|value| !value.is_empty())?)))
        .collect()
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A launchd agent that runs the command once, at login. The engine it starts is in a session of its own, and
/// `AbandonProcessGroup` has launchd leave what the command started when the command itself is done.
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

/// A word of a systemd unit's line, quoted.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
}

/// A systemd user unit that runs the command at login and counts as running after it: stopping the unit stops the
/// engine through its own command, and `KillMode=process` has systemd leave the hosts and terminals it started.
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

/// Has the engine start at login, through `command`: the file it wrote.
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

/// No longer has the engine start at login. Whether it did.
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
