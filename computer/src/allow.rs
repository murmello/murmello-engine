use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use core_foundation::base::TCFType;
use core_foundation::string::{CFString, CFStringRef};

const ASKED_FOR: f64 = 120.0;
const FOR_NOW: u64 = 60 * 60;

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

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFUserNotificationDisplayAlert(
        timeout: f64,
        flags: usize,
        icon: *const c_void,
        sound: *const c_void,
        localization: *const c_void,
        header: CFStringRef,
        message: CFStringRef,
        first: CFStringRef,
        second: CFStringRef,
        third: CFStringRef,
        response: *mut usize,
    ) -> i32;
}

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

fn kept() -> BTreeMap<String, u64> {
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

fn ask(name: &str) -> Option<u64> {
    let text = |words: &str| CFString::new(words);
    let header = text(&format!("Let an agent use {name}?"));
    let message = text(
        "It reads the app’s windows and works them behind what you’re doing. You keep the pointer and the keyboard.",
    );
    let (hour, always, no) = (text("Allow for an Hour"), text("Always Allow"), text("Don’t Allow"));
    let mut answer = 3_usize;
    let none = std::ptr::null();
    let error = unsafe {
        CFUserNotificationDisplayAlert(
            ASKED_FOR,
            0,
            none,
            none,
            none,
            header.as_concrete_TypeRef(),
            message.as_concrete_TypeRef(),
            no.as_concrete_TypeRef(),
            hour.as_concrete_TypeRef(),
            always.as_concrete_TypeRef(),
            &raw mut answer,
        )
    };
    match (error, answer & 3) {
        (0, 1) => Some(now() + FOR_NOW),
        (0, 2) => Some(u64::MAX),
        _ => None,
    }
}

pub fn may_use(bundle: &str, name: &str) -> Result<(), String> {
    let own = bundle.starts_with("io.github.murmello") || bundle.contains(".murmur");
    if own || NEVER.contains(&bundle) {
        return Err(format!("{name} is off limits here, and asking again won’t change it"));
    }
    if kept().get(bundle).is_some_and(|until| *until > now()) {
        return Ok(());
    }
    let until =
        ask(name).ok_or_else(|| format!("the person didn’t allow {name}: don’t ask again unless they say so"))?;
    let mut all = kept();
    all.insert(bundle.to_owned(), until);
    let text = serde_json::to_vec_pretty(&all).map_err(|error| error.to_string())?;
    keep("apps.json", &text).map_err(|error| error.to_string())
}
