use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{gate, live};

const ASKED_FOR: Duration = Duration::from_secs(120);
const LOOKS: Duration = Duration::from_millis(100);
const FOR_NOW: u64 = 60 * 60;
const FOREVER: u64 = 1 << 52;
const OWN: &str = "murmello-computer";

const NEVER: [&str; 24] = [
    "com.apple.Terminal",
    "com.googlecode.iterm2",
    "com.mitchellh.ghostty",
    "net.kovidgoyal.kitty",
    "com.github.wez.wezterm",
    "org.alacritty",
    "dev.warp.Warp-Stable",
    "com.cmuxterm.app",
    "co.zeit.hyper",
    "com.apple.keychainaccess",
    "com.apple.Passwords",
    "com.1password.1password",
    "com.agilebits.onepassword7",
    "com.bitwarden.desktop",
    "com.lastpass.LastPass",
    "com.dashlane.dashlanephonefinal",
    "org.keepassxc.keepassxc",
    "me.proton.pass.electron",
    "com.apple.SecurityAgent",
    "com.apple.UserNotificationCenter",
    "com.apple.universalaccessAuthWarn",
    "com.apple.coreservices.uiagent",
    "com.apple.loginwindow",
    "com.apple.accessibility.universalAccessAuthWarn",
];

pub fn data() -> PathBuf {
    let folder = |name: &str| std::env::var_os(name).filter(|each| !each.is_empty()).map(PathBuf::from);
    folder("MURMELLO_ENGINE_DATA")
        .or_else(|| folder("MURMELLO_HOME").map(|home| home.join("data")))
        .unwrap_or_else(|| folder("HOME").unwrap_or_default().join(".murmello").join("data"))
        .join("computer")
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

#[derive(Serialize, Deserialize)]
struct Allowed {
    name: String,
    until: u64,
}

fn kept() -> BTreeMap<String, Allowed> {
    std::fs::read(data().join("apps.json")).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

pub fn keep(name: &str, text: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
    let file = data().join(name);
    let folder = file.parent().map(PathBuf::from).unwrap_or_default();
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    let part = file.with_extension(format!("{}.part", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    let mut open = options.create(true).truncate(true).write(true).mode(0o600).open(&part)?;
    std::io::Write::write_all(&mut open, text)?;
    std::fs::rename(part, file)
}

static WAITING: LazyLock<Mutex<HashMap<u64, Sender<String>>>> = LazyLock::new(Mutex::default);

pub fn answered(id: u64, answer: &str) {
    if let Some(waiting) = WAITING.lock().unwrap_or_else(PoisonError::into_inner).remove(&id) {
        let _ = waiting.send(answer.to_owned());
    }
}

fn ask(name: &str, bundle: &str) -> Option<u64> {
    let (sender, answer) = channel();
    let id =
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0));
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).insert(id, sender);
    live::ask(id, name, bundle);
    let started = Instant::now();
    let said = loop {
        match answer.recv_timeout(LOOKS) {
            Ok(said) => break said,
            Err(RecvTimeoutError::Timeout) if !gate::stopped() && started.elapsed() < ASKED_FOR => {}
            Err(_) => break String::new(),
        }
    };
    WAITING.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
    live::asked(id);
    match said.as_str() {
        "hour" => Some(now() + FOR_NOW),
        "always" => Some(FOREVER),
        _ => None,
    }
}

pub fn may_use(bundle: &str, name: &str) -> Result<(), String> {
    let own = [bundle, name].contains(&OWN)
        || bundle.starts_with("io.github.murmello")
        || bundle.contains(".murmur");
    if own || NEVER.contains(&bundle) {
        return Err(format!("{name} is off limits here, and asking again won’t change it"));
    }
    if kept().get(bundle).is_some_and(|allowed| allowed.until > now()) {
        return Ok(());
    }
    let until = ask(name, bundle)
        .ok_or_else(|| format!("the person didn’t allow {name}: don’t ask again unless they say so"))?;
    let mut all = kept();
    all.insert(bundle.to_owned(), Allowed { name: name.to_owned(), until });
    let text = serde_json::to_vec_pretty(&all).map_err(|error| error.to_string())?;
    keep("apps.json", &text).map_err(|error| error.to_string())
}
