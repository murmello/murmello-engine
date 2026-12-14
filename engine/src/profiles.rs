use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc, watch};

use crate::model::{Profile, RuntimeType};
use crate::runtimes;
use crate::store::Store;

pub const OWN: &str = "own";
pub const WORKSPACE: &str = "prf-000000000000";
pub const WORKSPACE_NAME: &str = "Workspace agent";
const WORKSPACE_INSTRUCTIONS: &str = include_str!("workspace-agent.md");
pub const RUNTIME: &str = "claude-code";
pub const FOLDER_VARIABLE: &str = "CLAUDE_CONFIG_DIR";

#[derive(Clone, Debug)]
pub struct Place {
    pub directory: PathBuf,
    pub state: PathBuf,
}

pub async fn own() -> Option<Place> {
    let named = runtimes::person_environment().await.get(FOLDER_VARIABLE).filter(|named| !named.is_empty());
    if let Some(named) = named {
        let directory = PathBuf::from(named);
        return Some(Place { state: directory.join(".claude.json"), directory });
    }
    let home = dirs::home_dir()?;
    Some(Place { directory: home.join(".claude"), state: home.join(".claude.json") })
}

pub fn place(data: &Path, id: &str) -> Place {
    let directory = data.join("profiles").join(id);
    let directory = std::path::absolute(&directory).unwrap_or(directory);
    Place { state: directory.join(".claude.json"), directory }
}

pub fn keep_workspace(store: &Store, data: &Path) -> Option<Profile> {
    let place = place(data, WORKSPACE);
    if !place.directory.is_dir() {
        make(&place, None).ok()?;
        std::fs::write(place.directory.join("CLAUDE.md"), WORKSPACE_INSTRUCTIONS).ok()?;
    }
    if let Some(kept) = store.profile(WORKSPACE) {
        return Some(kept);
    }
    let now = crate::now();
    let profile = Profile {
        id: WORKSPACE.to_owned(),
        name: WORKSPACE_NAME.to_owned(),
        runtime: RuntimeType::new(RUNTIME)?,
        revision: store.next_revision(),
        created_at: now.clone(),
        updated_at: now,
        directory: place.directory.to_string_lossy().into_owned(),
    };
    store.put_profile(&profile);
    Some(profile)
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Holds {
    pub instructions: bool,
    pub skills: Vec<String>,
    pub subagents: Vec<String>,
    pub commands: Vec<String>,
    pub plugins: Vec<String>,
    pub servers: Vec<String>,
}

const MOST_NAMES: usize = 200;

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort_unstable();
    names.truncate(MOST_NAMES);
    names
}

fn names(folder: &Path, keep: impl Fn(&Path, &str) -> Option<String>) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    sorted(
        entries
            .filter_map(Result::ok)
            .filter_map(|entry| keep(&entry.path(), &entry.file_name().to_string_lossy()))
            .collect(),
    )
}

fn json_at(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn holds(place: &Place) -> Holds {
    let directory = &place.directory;
    let folder = |path: &Path, name: &str| (!name.starts_with('.') && path.is_dir()).then(|| name.to_owned());
    let document = |path: &Path, name: &str| name.strip_suffix(".md").filter(|_| path.is_file()).map(str::to_owned);
    let settings = json_at(&directory.join("settings.json"));
    let plugins = settings.as_ref().and_then(|settings| settings["enabledPlugins"].as_object()).map(|plugins| {
        plugins.iter().filter(|(_, on)| on.as_bool() == Some(true)).map(|(name, _)| name.clone()).collect()
    });
    let state = json_at(&place.state);
    let servers = state
        .as_ref()
        .and_then(|state| state["mcpServers"].as_object())
        .map(|servers| servers.keys().cloned().collect());
    Holds {
        instructions: std::fs::metadata(directory.join("CLAUDE.md")).is_ok_and(|file| file.len() > 0),
        skills: names(&directory.join("skills"), folder),
        subagents: names(&directory.join("agents"), document),
        commands: names(&directory.join("commands"), document),
        plugins: sorted(plugins.unwrap_or_default()),
        servers: sorted(servers.unwrap_or_default()),
    }
}

const TAKEN_FILES: [&str; 3] = ["settings.json", "CLAUDE.md", "keybindings.json"];
const TAKEN_FOLDERS: [&str; 6] = ["skills", "agents", "commands", "output-styles", "rules", "plugins"];
const PLUGIN_LISTS: [&str; 2] = ["plugins/installed_plugins.json", "plugins/known_marketplaces.json"];

pub fn make(new: &Place, from: Option<&Place>) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&new.directory)?;
    let Some(from) = from else { return Ok(()) };
    for name in TAKEN_FILES {
        let source = from.directory.join(name);
        if source.is_file() {
            std::fs::copy(&source, new.directory.join(name))?;
        }
    }
    for name in TAKEN_FOLDERS {
        let source = from.directory.join(name);
        if source.is_dir() {
            copy_folder(&source, &new.directory.join(name))?;
        }
    }
    for name in PLUGIN_LISTS {
        repoint(&new.directory.join(name), &from.directory, &new.directory)?;
    }
    let servers = json_at(&from.state)
        .and_then(|state| state.get("mcpServers").cloned())
        .filter(|servers| servers.as_object().is_some_and(|servers| !servers.is_empty()));
    if let Some(servers) = servers {
        write_private(&new.state, json!({ "mcpServers": servers }).to_string().as_bytes())?;
    }
    Ok(())
}

fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let pointed = std::fs::read_link(&source)?;
            std::os::unix::fs::symlink(from.join(pointed), &target)?;
        } else if kind.is_dir() {
            copy_folder(&source, &target)?;
        } else if kind.is_file() {
            std::fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

fn repoint(list: &Path, from: &Path, to: &Path) -> std::io::Result<()> {
    let Some(mut listed) = json_at(list) else { return Ok(()) };
    let olds: Vec<String> = [Some(from.to_path_buf()), std::fs::canonicalize(from).ok()]
        .into_iter()
        .flatten()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    moved(&mut listed, &olds, &to.to_string_lossy());
    std::fs::write(list, serde_json::to_vec_pretty(&listed)?)
}

fn moved(value: &mut Value, olds: &[String], new: &str) {
    match value {
        Value::String(text) => {
            let under = olds.iter().find_map(|old| {
                text.strip_prefix(old.as_str()).filter(|rest| rest.is_empty() || rest.starts_with('/'))
            });
            if let Some(rest) = under {
                let now = format!("{new}{rest}");
                *text = now;
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| moved(item, olds, new)),
        Value::Object(fields) => fields.values_mut().for_each(|field| moved(field, olds, new)),
        _ => {}
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?.write_all(bytes)
}

async fn claude(program: &Path, place: &Place, own: bool) -> tokio::process::Command {
    let person = runtimes::person_environment().await.iter().map(|(name, value)| (name.clone(), value.clone()));
    let environment: HashMap<String, String> =
        std::env::vars().chain(person).filter(|(name, _)| !name.starts_with("MURMELLO_")).collect();
    let mut command = tokio::process::Command::new(program);
    command.env_clear().envs(environment).env("PATH", runtimes::person_path().await);
    if !own {
        command.env(FOLDER_VARIABLE, &place.directory);
    }
    if let Some(home) = dirs::home_dir() {
        command.current_dir(home);
    }
    command.kill_on_drop(true);
    command
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub signed_in: bool,
    pub method: Option<String>,
    pub email: Option<String>,
    pub organization: Option<String>,
    pub subscription: Option<String>,
}

const STATUS_WITHIN: Duration = Duration::from_secs(8);
const SIGN_OUT_WITHIN: Duration = Duration::from_secs(20);

pub async fn account(program: &Path, place: &Place, own: bool) -> Option<Account> {
    let mut command = claude(program, place, own).await;
    command.args(["auth", "status", "--json"]).stdin(Stdio::null()).stderr(Stdio::null());
    let output = tokio::time::timeout(STATUS_WITHIN, command.output()).await.ok()?.ok()?;
    let said: Value = serde_json::from_slice(&output.stdout).ok()?;
    let text = |name: &str| said[name].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    Some(Account {
        signed_in: said["loggedIn"].as_bool()?,
        method: text("authMethod").filter(|method| method != "none"),
        email: text("email"),
        organization: text("orgName"),
        subscription: text("subscriptionType"),
    })
}

pub async fn sign_out(program: &Path, place: &Place, own: bool) -> bool {
    let mut command = claude(program, place, own).await;
    command.args(["auth", "logout"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    tokio::time::timeout(SIGN_OUT_WITHIN, command.status())
        .await
        .is_ok_and(|ended| ended.is_ok_and(|status| status.success()))
}

const SIGN_IN_WITHIN: Duration = Duration::from_secs(600);
const ADDRESS_WITHIN: Duration = Duration::from_secs(10);
const HEARD: usize = 16 * 1024;

struct Running {
    run: u64,
    address: watch::Receiver<Option<String>>,
    codes: mpsc::UnboundedSender<String>,
    stop: Arc<Notify>,
}

type Runs = Arc<Mutex<HashMap<String, Running>>>;

#[derive(Default)]
pub struct SignIns {
    runs: Runs,
    count: AtomicU64,
}

impl SignIns {
    fn runs(&self) -> MutexGuard<'_, HashMap<String, Running>> {
        self.runs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn under_way(&self, id: &str) -> Option<Option<String>> {
        self.runs().get(id).map(|running| running.address.borrow().clone())
    }

    pub async fn start(&self, id: &str, program: &Path, place: &Place, own: bool) -> Result<Option<String>, String> {
        let mut command = claude(program, place, own).await;
        command.args(["auth", "login"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut address = {
            let mut runs = self.runs();
            if let Some(running) = runs.get(id) {
                running.address.clone()
            } else {
                let child = command.spawn().map_err(|error| error.to_string())?;
                let (said, address) = watch::channel(None);
                let (codes, typed) = mpsc::unbounded_channel();
                let stop = Arc::new(Notify::new());
                let run = self.count.fetch_add(1, Ordering::Relaxed);
                runs.insert(id.to_owned(), Running { run, address: address.clone(), codes, stop: stop.clone() });
                tokio::spawn(follow(self.runs.clone(), id.to_owned(), run, child, said, typed, stop));
                address
            }
        };
        let _ = tokio::time::timeout(ADDRESS_WITHIN, address.wait_for(Option::is_some)).await;
        Ok(address.borrow().clone())
    }

    pub fn code(&self, id: &str, code: String) -> bool {
        self.runs().get(id).is_some_and(|running| running.codes.send(code).is_ok())
    }

    pub fn cancel(&self, id: &str) {
        if let Some(running) = self.runs().get(id) {
            running.stop.notify_one();
        }
    }
}

async fn follow(
    runs: Runs,
    id: String,
    run: u64,
    mut child: tokio::process::Child,
    said: watch::Sender<Option<String>>,
    mut typed: mpsc::UnboundedReceiver<String>,
    stop: Arc<Notify>,
) {
    let said = Arc::new(said);
    if let Some(output) = child.stdout.take() {
        tokio::spawn(listen(output, said.clone()));
    }
    if let Some(errors) = child.stderr.take() {
        tokio::spawn(listen(errors, said.clone()));
    }
    let mut input = child.stdin.take();
    let late = tokio::time::sleep(SIGN_IN_WITHIN);
    tokio::pin!(late);
    loop {
        tokio::select! {
            _ = child.wait() => break,
            () = stop.notified() => {
                let _ = child.kill().await;
                break;
            }
            () = &mut late => {
                let _ = child.kill().await;
                break;
            }
            Some(code) = typed.recv() => {
                if let Some(input) = input.as_mut() {
                    let _ = input.write_all(format!("{code}\n").as_bytes()).await;
                    let _ = input.flush().await;
                }
            }
        }
    }
    let mut runs = runs.lock().unwrap_or_else(PoisonError::into_inner);
    if runs.get(&id).is_some_and(|running| running.run == run) {
        runs.remove(&id);
    }
}

async fn listen(mut stream: impl AsyncRead + Unpin, said: Arc<watch::Sender<Option<String>>>) {
    let mut heard = Vec::new();
    let mut chunk = [0_u8; 1024];
    while let Ok(read @ 1..) = stream.read(&mut chunk).await {
        if heard.len() >= HEARD || said.borrow().is_some() {
            continue;
        }
        heard.extend_from_slice(&chunk[..read]);
        if let Some(address) = address_in(&String::from_utf8_lossy(&heard)) {
            said.send_replace(Some(address));
        }
    }
}

fn address_in(text: &str) -> Option<String> {
    let rest = &text[text.find("https://")?..];
    let end = rest.find(|c: char| c.is_whitespace() || c.is_control())?;
    Some(rest[..end].to_owned())
}
