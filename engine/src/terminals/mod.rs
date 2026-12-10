//! The shells beside each agent, which outlive the engine. Each terminal is a holder process
//! (`murmello-engine hold <dir> <socket>`) in a process group of its own: it holds the pseudo-terminal's master side,
//! the shell on its other side, a ring of recent output, the last commands the shell ran (`commands`) and a socket.
//! The engine starts holders, lists them and relays an app's connection to one; it never holds a terminal itself, so
//! the engine's restart or update, and the app's quit or crash, end none. On attach the holder replays its ring and
//! asks the program to redraw, so a terminal comes back exactly as it was. Closing it, or its shell's exit, is what
//! ends it.
//!
//! The wire between the engine and a holder: frames of a kind byte, a big-endian u32 length and the payload.
#![allow(unsafe_code)] // the child's controlling terminal, the window size and the foreground group are ioctls.

pub mod commands;
mod integration;
mod replay;
pub mod status;

use std::collections::VecDeque;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast;

/// The bytes of recent output a holder keeps, replayed to each client that attaches.
pub const RING: usize = 2 << 20;
/// How long a holder stays after its shell ended, so a client attaching late still sees the end.
pub const LINGER: Duration = Duration::from_secs(60);
/// A frame's largest payload.
const MAX_FRAME: usize = 1 << 20;
/// How long a holder just started is waited for until it answers: a computer under load starts a shell slowly.
const HOLDER_WITHIN: Duration = Duration::from_secs(30);

/// Frame kinds.
pub mod kind {
    /// Engine to holder: bytes typed.
    pub const INPUT: u8 = 0;
    /// Engine to holder: the window's size, `cols` and `rows` as two big-endian u16.
    pub const RESIZE: u8 = 1;
    /// Holder to engine: bytes the program wrote.
    pub const OUTPUT: u8 = 2;
    /// Holder to engine: the program ended, its exit code as a big-endian i32 (-1: a signal ended it).
    pub const EXIT: u8 = 3;
    /// Engine to holder: end the terminal.
    pub const CLOSE: u8 = 4;
    /// Engine to holder: send the ring as it is, without resizing or redrawing anything, then close.
    pub const SNAPSHOT: u8 = 6;
    /// Engine to holder: send the last commands the shell ran, then close; how many as a big-endian u16, then how
    /// many lines of each one's output as a big-endian u32. Holder to engine: first one byte, 1 when the shell marks
    /// its commands, then a frame for each command, as JSON (`commands::Command`), the oldest first.
    pub const COMMANDS: u8 = 7;
}

/// What a terminal was started with, kept in `<dir>/spec.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Spec {
    /// Names the holder's socket, which can't live in the terminal's folder: a socket's address holds 103 bytes.
    pub id: String,
    pub cwd: PathBuf,
    pub cols: u16,
    pub rows: u16,
    pub started_at: String,
    /// The program it runs in place of an interactive shell, and its arguments: a terminal agent's (`terminal_agents`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
}

/// A terminal as the engine finds it.
#[derive(Clone, Debug)]
pub struct Found {
    pub name: String,
    pub spec: Spec,
    /// Its holder answers.
    pub alive: bool,
    /// Its shell's exit code, once it ended (-1: a signal ended it).
    pub exit: Option<i32>,
    pub status: status::Statuses,
}

/// Where an engine keeps its terminals: their folders, and their holders' sockets.
#[derive(Clone, Debug)]
pub struct Places {
    /// `<data>/terminals`: a folder per agent, a folder per terminal in it.
    pub folders: PathBuf,
    /// A short folder of the person's own for the sockets.
    pub sockets: PathBuf,
}

impl Places {
    /// An engine's terminals: their folders in its data, their sockets among the engine's (`places::open_sockets`).
    pub fn new(data: &Path, sockets: PathBuf) -> Places {
        Places { folders: data.join("terminals"), sockets }
    }

    fn dir(&self, agent: &str, name: &str) -> PathBuf {
        self.folders.join(agent).join(name)
    }

    fn socket(&self, id: &str) -> PathBuf {
        self.sockets.join(format!("{id}.sock"))
    }
}

fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(kind);
    out.extend_from_slice(&u32::try_from(payload.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn resize_frame(cols: u16, rows: u16) -> Vec<u8> {
    frame(kind::RESIZE, &[cols.to_be_bytes(), rows.to_be_bytes()].concat())
}

pub fn input_frame(bytes: &[u8]) -> Vec<u8> {
    frame(kind::INPUT, bytes)
}

pub async fn read_frame<R: AsyncReadExt + Unpin>(reader: &mut R) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 5];
    match reader.read_exact(&mut head).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "a frame too large"));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    Ok(Some((head[0], payload)))
}

fn size_of(payload: &[u8]) -> Option<(u16, u16)> {
    (payload.len() == 4)
        .then(|| (u16::from_be_bytes([payload[0], payload[1]]), u16::from_be_bytes([payload[2], payload[3]])))
}

fn set_size(fd: RawFd, cols: u16, rows: u16) {
    let size = libc::winsize { ws_row: rows.max(1), ws_col: cols.max(1), ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCSWINSZ reads one `winsize` from the pointer, which lives across the call.
    unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &size) };
}

fn new_id() -> String {
    format!("trm-{}", &crate::ids::token()[..12])
}

fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let partial = path.with_extension("part");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(partial, path)
}

fn read_spec(dir: &Path) -> Option<Spec> {
    serde_json::from_slice(&std::fs::read(dir.join("spec.json")).ok()?).ok()
}

fn exit_of(dir: &Path) -> Option<i32> {
    std::fs::read_to_string(dir.join("exit")).ok()?.trim().parse().ok()
}

// -------------------------------------------------------------------------------------------------------------------
// The engine's side: start, list, read and close holders.

/// The terminal `name` of `agent` running in `cwd`, its holder started when it isn't (or its shell ended), running
/// `command` when there is one, else the person's shell. Returns its socket.
pub async fn ensure(
    places: &Places,
    agent: &str,
    name: &str,
    cwd: &Path,
    command: Option<&[String]>,
    cols: u16,
    rows: u16,
) -> Result<PathBuf, String> {
    let dir = places.dir(agent, name);
    if let Some(spec) = read_spec(&dir) {
        let socket = places.socket(&spec.id);
        if exit_of(&dir).is_none() && UnixStream::connect(&socket).await.is_ok() {
            return Ok(socket);
        }
        let _ = std::fs::remove_file(&socket);
        let _ = std::fs::remove_dir_all(&dir);
    }
    let command = command.map(<[String]>::to_vec);
    let spec = Spec { id: new_id(), cwd: cwd.to_path_buf(), cols, rows, started_at: crate::now(), command };
    start(places, &dir, &spec).await?;
    Ok(places.socket(&spec.id))
}

async fn start(places: &Places, dir: &Path, spec: &Spec) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt as _;
    let private = |path: &Path| std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path);
    private(dir).map_err(|error| error.to_string())?;
    private(&places.sockets).map_err(|error| error.to_string())?;
    write_whole(&dir.join("spec.json"), &serde_json::to_vec_pretty(spec).expect("a spec is JSON"))
        .map_err(|error| error.to_string())?;
    let socket = places.socket(&spec.id);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("holder.log"))
        .map_err(|error| error.to_string())?;
    let exe = crate::places::program()?;
    // Its own group: it outlives the engine, and its end is the shell's.
    let mut holder = std::process::Command::new(exe)
        .arg("hold")
        .arg(dir)
        .arg(&socket)
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone().map_err(|error| error.to_string())?)
        .stderr(log)
        .process_group(0)
        .spawn()
        .map_err(|error| format!("the terminal's holder didn't start: {error}"))?;
    let started = tokio::time::Instant::now();
    loop {
        if UnixStream::connect(&socket).await.is_ok() {
            // Waited for on a thread of its own, so one that ends while this engine runs leaves no zombie.
            std::thread::spawn(move || holder.wait());
            return Ok(());
        }
        if let Ok(Some(status)) = holder.try_wait() {
            return Err(format!("the terminal's holder ended before it answered ({status}){}", last_words(dir)));
        }
        if started.elapsed() >= HOLDER_WITHIN {
            std::thread::spawn(move || holder.wait());
            return Err(format!("the terminal's holder didn't answer within {HOLDER_WITHIN:?}{}", last_words(dir)));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The end of a holder's log, as an error says it, or nothing while it is empty. The log is the holder's own words
/// about itself, never the terminal's output.
fn last_words(dir: &Path) -> String {
    let Ok(log) = std::fs::read(dir.join("holder.log")) else { return String::new() };
    let text = String::from_utf8_lossy(&log[log.len().saturating_sub(600)..]).trim().to_owned();
    if text.is_empty() { String::new() } else { format!("; its log ends: {text}") }
}

/// The terminals of `agent`, the first started first. One whose holder is gone and whose shell ended longer than
/// `LINGER` ago, or that a restart of the computer took, is removed.
pub async fn list(places: &Places, agent: &str) -> Vec<Found> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(places.folders.join(agent)) else { return found };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(spec) = read_spec(&entry.path()) else { continue };
        let alive = UnixStream::connect(places.socket(&spec.id)).await.is_ok();
        let exit = exit_of(&entry.path());
        if !alive {
            let ended_long_ago = std::fs::metadata(entry.path().join("exit"))
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_none_or(|age| age > LINGER);
            if ended_long_ago {
                let _ = std::fs::remove_dir_all(entry.path());
                continue;
            }
        }
        let status = status::Statuses::read(&entry.path());
        found.push(Found { name, spec, alive, exit, status });
    }
    found.sort_by(|a, b| a.spec.started_at.cmp(&b.spec.started_at));
    found
}

/// The socket of a running terminal, or none.
pub async fn socket_of(places: &Places, agent: &str, name: &str) -> Option<PathBuf> {
    let dir = places.dir(agent, name);
    let socket = places.socket(&read_spec(&dir)?.id);
    UnixStream::connect(&socket).await.is_ok().then_some(socket)
}

/// What a terminal shows as plain text: its ring drawn on a screen tall enough to hold it all, so what was typed and
/// what came out read as they appeared, colours and cursor moves taken out. The last `lines`, and whether there were
/// more.
pub async fn read_text(places: &Places, agent: &str, name: &str, lines: usize) -> Option<(String, bool)> {
    let dir = places.dir(agent, name);
    let spec = read_spec(&dir)?;
    let mut stream = UnixStream::connect(places.socket(&spec.id)).await.ok()?;
    stream.write_all(&frame(kind::SNAPSHOT, &[])).await.ok()?;
    let mut ring = Vec::new();
    while let Ok(Some((kind::OUTPUT, bytes))) = read_frame(&mut stream).await {
        ring.extend_from_slice(&bytes);
    }
    let width = std::num::NonZero::new(spec.cols.max(20)).expect("at least 20 columns");
    let mut screen = vt100::Parser::new(std::num::NonZero::<u16>::MAX, width, 0);
    screen.process(&ring);
    let text = screen.screen().contents();
    let all: Vec<&str> = text.trim_end().lines().collect();
    let from = all.len().saturating_sub(lines);
    Some((all[from..].join("\n"), from > 0))
}

/// The last `count` commands the terminal's shell ran, the oldest first, each with the last `lines` lines of its
/// output, and whether its shell marks its commands at all. A holder started before commands were kept answers as one
/// whose shell marks none.
pub async fn read_commands(
    places: &Places,
    agent: &str,
    name: &str,
    count: u16,
    lines: u32,
) -> Option<(bool, Vec<commands::Command>)> {
    let spec = read_spec(&places.dir(agent, name))?;
    let mut stream = UnixStream::connect(places.socket(&spec.id)).await.ok()?;
    let asked = [count.to_be_bytes().as_slice(), lines.to_be_bytes().as_slice()].concat();
    stream.write_all(&frame(kind::COMMANDS, &asked)).await.ok()?;
    let Ok(Some((kind::COMMANDS, marked))) = read_frame(&mut stream).await else { return Some((false, Vec::new())) };
    let mut commands = Vec::new();
    while let Ok(Some((kind::COMMANDS, one))) = read_frame(&mut stream).await {
        commands.extend(serde_json::from_slice::<commands::Command>(&one).ok());
    }
    Some((marked == [1], commands))
}

/// The terminal ended: its shell's group hung up, then killed. Returns once the holder has done it.
pub async fn close(places: &Places, agent: &str, name: &str) {
    let dir = places.dir(agent, name);
    if let Some(spec) = read_spec(&dir)
        && let Ok(mut stream) = UnixStream::connect(places.socket(&spec.id)).await
    {
        let _ = stream.write_all(&frame(kind::CLOSE, &[])).await;
        let mut rest = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut rest)).await;
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Every terminal of `agent` ended, as the agent is deleted.
pub async fn close_all(places: &Places, agent: &str) {
    for terminal in list(places, agent).await {
        close(places, agent, &terminal.name).await;
    }
    let _ = std::fs::remove_dir_all(places.folders.join(agent));
}

// -------------------------------------------------------------------------------------------------------------------
// The holder.

struct Shared {
    ring: Mutex<VecDeque<u8>>,
    exit: Mutex<Option<i32>>,
    output: broadcast::Sender<Vec<u8>>,
    /// Becomes true when the shell ends, so every attached client is told then, not only at its next output.
    ended: tokio::sync::watch::Receiver<bool>,
    master: OwnedFd,
    /// The terminal's other side, kept for the holder's life: macOS drops output still unread when the last copy
    /// closes, which would lose a quick program's last words.
    _slave: OwnedFd,
    /// The shell's pid, which leads its session and process group.
    child: i32,
    dir: PathBuf,
    /// What the running program has said it is doing (`status`), and its output being read for it.
    said: Mutex<status::Statuses>,
    scanner: Mutex<status::Scanner>,
    /// The commands the shell ran, as it marked them (`commands`).
    commands: Mutex<commands::Commands>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    /// The program is gone: what it said goes with it, and anything held of a sequence it never finished is shown.
    fn forget_status(&self) {
        let rest = locked(&self.scanner).rest();
        if !rest.is_empty() {
            show(self, rest);
        }
        let mut said = locked(&self.said);
        *said = status::Statuses::default();
        said.write(&self.dir);
    }
}

/// The person's base environment (home, name and shell from the password database; Homebrew's path first), and their
/// shell.
fn person_environment() -> (Vec<(String, String)>, String) {
    let mut env = vec![(
        "PATH".to_owned(),
        "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".to_owned(),
    )];
    let mut shell = "/bin/zsh".to_owned();
    if let Ok(Some(user)) = nix::unistd::User::from_uid(nix::unistd::getuid()) {
        shell = user.shell.to_string_lossy().into_owned();
        env.push(("HOME".into(), user.dir.to_string_lossy().into_owned()));
        env.push(("USER".into(), user.name.clone()));
        env.push(("LOGNAME".into(), user.name));
        env.push(("SHELL".into(), shell.clone()));
    }
    for name in ["TMPDIR", "LANG"] {
        if let Ok(value) = std::env::var(name) {
            env.push((name.into(), value));
        }
    }
    env.push(("TERM".into(), "xterm-256color".into()));
    env.push(("COLORTERM".into(), "truecolor".into()));
    (env, shell)
}

/// A word the shell reads back as exactly `word`: single-quoted, each `'` in it closed, escaped and opened again.
fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', "'\\''"))
}

/// The person's login shell on the terminal `slave`, in its own session with that terminal as its controlling one,
/// in `cwd`. With a `command`, the shell reads the person's profile as an interactive one does (where most people set
/// `PATH`), then replaces itself with the program, so the program's end is the terminal's and its exit code is said.
/// With none, the shell is taught to mark its commands when it is one that can be (`integration`), with files kept in
/// the terminal's folder `dir`.
fn spawn_shell(
    slave: &OwnedFd,
    dir: &Path,
    cwd: &Path,
    command: Option<&[String]>,
) -> std::io::Result<std::process::Child> {
    let (env, shell) = person_environment();
    let name =
        Path::new(&shell).file_name().map_or_else(|| "zsh".to_owned(), |name| name.to_string_lossy().into_owned());
    let mut program = std::process::Command::new(&shell);
    program.env_clear().envs(env);
    // A login shell, as a terminal app starts it.
    let mut login = true;
    match command {
        Some(command) => {
            let words: Vec<String> = command.iter().map(|word| quoted(word)).collect();
            program.arg("-i").arg("-c").arg(format!("exec {}", words.join(" ")));
        }
        None => match integration::teach(&name, dir) {
            Some(integration::Taught::Zsh { folder }) => {
                program.env("ZDOTDIR", folder);
            }
            Some(integration::Taught::Bash { file }) => {
                program.arg("--rcfile").arg(file);
                login = false;
            }
            None => {}
        },
    }
    program
        .arg0(if login { format!("-{name}") } else { name })
        .current_dir(cwd)
        .stdin(std::process::Stdio::from(slave.try_clone()?))
        .stdout(std::process::Stdio::from(slave.try_clone()?))
        .stderr(std::process::Stdio::from(slave.try_clone()?));
    // SAFETY: between fork and exec only async-signal-safe calls: a new session, and the terminal as its controlling
    // one, by its stdin.
    unsafe {
        program.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::ioctl(libc::STDIN_FILENO, libc::TIOCSCTTY.into(), 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    program.spawn()
}

/// Closed in every program the holder starts: a program that held the master side itself would never be hung up when
/// the holder goes.
fn close_on_exec(fd: &OwnedFd) -> std::io::Result<()> {
    // SAFETY: F_SETFD on a descriptor this process owns.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Bytes on the terminal: kept in the ring and sent to every attached client under one lock, so a client that
/// attaches gets each byte once, in its replay or live.
fn show(shared: &Shared, bytes: Vec<u8>) {
    let mut ring = locked(&shared.ring);
    ring.extend(bytes.iter().copied());
    let over = ring.len().saturating_sub(RING);
    ring.drain(..over);
    let _ = shared.output.send(bytes);
}

/// The terminal's width now.
fn cols(fd: RawFd) -> u16 {
    let mut size = libc::winsize { ws_row: 0, ws_col: 0, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCGWINSZ writes one `winsize` to the pointer, which lives across the call.
    unsafe { libc::ioctl(fd, libc::TIOCGWINSZ, &raw mut size) };
    size.ws_col
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

/// `murmello-engine hold <dir> <socket>`: holds the terminal `<dir>/spec.json` names until its shell ends (and
/// `LINGER` after), serving the engine on `<socket>`.
pub fn hold_main(dir: &Path, socket: &Path) -> ExitCode {
    let Some(spec) = read_spec(dir) else {
        eprintln!("murmello-engine hold: no terminal at {}", dir.display());
        return ExitCode::from(2);
    };
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
    match runtime.block_on(hold(dir, socket, &spec)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("murmello-engine hold {}: {error}", dir.display());
            ExitCode::from(1)
        }
    }
}

/// Waits for the shell; its end is written down, then said to every client.
fn watch_shell(shared: Arc<Shared>, mut child: std::process::Child, ended: tokio::sync::watch::Sender<bool>) {
    std::thread::spawn(move || {
        use std::os::unix::process::ExitStatusExt as _;
        let code =
            child.wait().map_or(-1, |status| status.code().unwrap_or(if status.signal().is_some() { -1 } else { 0 }));
        let _ = std::fs::write(shared.dir.join("exit"), format!("{code}\n"));
        *locked(&shared.exit) = Some(code);
        shared.forget_status();
        let _ = ended.send(true);
    });
}

/// The shell's output, read on a thread (a blocking read of the master), into the ring and to every client; read for
/// what the program says it is doing, and for the commands the shell marks, on the way.
fn read_output(shared: Arc<Shared>) -> std::io::Result<()> {
    let fd = shared.master.try_clone()?;
    std::thread::spawn(move || {
        let mut reader = std::fs::File::from(fd);
        let mut buffer = vec![0u8; 64 << 10];
        loop {
            use std::io::{Read as _, Write as _};
            let read = match reader.read(&mut buffer) {
                // Every copy of the other side closed as the shell's session ended: the holder ends on its own.
                Ok(0) | Err(_) => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                Ok(n) => n,
            };
            // The program's question to the terminal is answered here and shown to no client; everything else is
            // shown as it came.
            let (shown, found) = locked(&shared.scanner).feed(&buffer[..read]);
            // How much of what is shown the running command has been given as its output: everything but the marks.
            let mut given = 0;
            for (at, one) in found {
                match one {
                    status::Found::Query(asked) => {
                        let _ = (&reader).write_all(&status::answer(asked));
                    }
                    // A report read after its program ended (its last output) is nobody's.
                    status::Found::Report(_) if locked(&shared.exit).is_some() => {}
                    status::Found::Report(report) => {
                        let mut said = locked(&shared.said);
                        if said.take(report, now_ms()) {
                            said.write(&shared.dir);
                        }
                    }
                    status::Found::Mark(mark) => {
                        let mut commands = locked(&shared.commands);
                        commands.output(&shown[given..at.start]);
                        given = at.end;
                        commands.mark(mark, &crate::now(), cols(shared.master.as_raw_fd()));
                    }
                }
            }
            locked(&shared.commands).output(&shown[given..]);
            if !shown.is_empty() {
                show(&shared, shown);
            }
        }
    });
    Ok(())
}

async fn hold(dir: &Path, socket_path: &Path, spec: &Spec) -> std::io::Result<()> {
    let size = nix::pty::Winsize { ws_row: spec.rows.max(1), ws_col: spec.cols.max(1), ws_xpixel: 0, ws_ypixel: 0 };
    let pty = nix::pty::openpty(Some(&size), None).map_err(std::io::Error::from)?;
    close_on_exec(&pty.master)?;
    close_on_exec(&pty.slave)?;
    let child = spawn_shell(&pty.slave, dir, &spec.cwd, spec.command.as_deref())?;
    std::fs::write(dir.join("pid"), format!("{}\n", child.id()))?;
    let (output, _) = broadcast::channel(256);
    let (ended_tx, mut ended_rx) = tokio::sync::watch::channel(false);
    let shared = Arc::new(Shared {
        ring: Mutex::new(VecDeque::new()),
        exit: Mutex::new(None),
        output,
        ended: ended_rx.clone(),
        master: pty.master,
        _slave: pty.slave,
        child: i32::try_from(child.id()).unwrap_or(i32::MAX),
        dir: dir.to_path_buf(),
        said: Mutex::default(),
        scanner: Mutex::default(),
        commands: Mutex::default(),
    });
    // Nothing is said yet: what a holder before this one left in the folder was another program's.
    status::Statuses::default().write(dir);
    watch_shell(shared.clone(), child, ended_tx);
    read_output(shared.clone())?;

    let _ = std::fs::remove_file(socket_path);
    let listener = UnixListener::bind(socket_path)?;
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(socket_path, std::fs::Permissions::from_mode(0o600))?;
    }
    let own = nix::unistd::getuid().as_raw();
    // Once the shell ended, clients are still served for `LINGER` (they see its last output and its end); then it goes.
    let mut leave_at: Option<tokio::time::Instant> = None;
    loop {
        let leave = async {
            match leave_at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { continue };
                if stream.peer_cred().map(|cred| cred.uid()).ok() != Some(own) {
                    continue;
                }
                tokio::spawn(serve_client(shared.clone(), stream));
            }
            // Looked at only until the shell ended: its sender is gone then, and would answer at once, forever.
            changed = ended_rx.changed(), if leave_at.is_none() => {
                if changed.is_err() || *ended_rx.borrow() {
                    leave_at = leave_at.or(Some(tokio::time::Instant::now() + LINGER));
                }
            }
            () = leave => {
                let _ = std::fs::remove_file(socket_path);
                return Ok(());
            }
        }
    }
}

async fn serve_client(shared: Arc<Shared>, stream: UnixStream) {
    let (mut reader, mut writer) = stream.into_split();
    // The first frame: the client's size, a snapshot or the last commands asked for, or a close.
    let Ok(Some((first, payload))) = read_frame(&mut reader).await else { return };
    if first == kind::CLOSE {
        hang_up(&shared).await;
        return;
    }
    if first == kind::COMMANDS {
        let Ok([count_high, count_low, lines @ ..]) = <[u8; 6]>::try_from(payload) else { return };
        let (count, lines) = (u16::from_be_bytes([count_high, count_low]), u32::from_be_bytes(lines));
        let (marked, last) = {
            let kept = locked(&shared.commands);
            (kept.marked(), kept.last(usize::from(count), usize::try_from(lines).unwrap_or(usize::MAX)))
        };
        let mut answer = frame(kind::COMMANDS, &[u8::from(marked)]);
        for command in last {
            answer.extend(frame(kind::COMMANDS, &serde_json::to_vec(&command).expect("a command is JSON")));
        }
        let _ = writer.write_all(&answer).await;
        return;
    }
    let ring = || replay::replayable(&locked(&shared.ring).iter().copied().collect::<Vec<u8>>());
    if first == kind::SNAPSHOT {
        let _ = writer.write_all(&frame(kind::OUTPUT, &ring())).await;
        return;
    }
    if let (kind::RESIZE, Some((cols, rows))) = (first, size_of(&payload)) {
        set_size(shared.master.as_raw_fd(), cols, rows);
    }
    // The ring and the live output from one moment (`show`), then the ring replayed without the questions programs
    // asked the terminal: this client would answer them again, into whatever program runs now (`replay`).
    let (mut live, replayed) = {
        let held = locked(&shared.ring);
        (shared.output.subscribe(), replay::replayable(&held.iter().copied().collect::<Vec<u8>>()))
    };
    if writer.write_all(&frame(kind::OUTPUT, &replayed)).await.is_err() {
        return;
    }
    redraw(&shared);
    let exit_now = *locked(&shared.exit);
    if let Some(code) = exit_now {
        let _ = writer.write_all(&frame(kind::EXIT, &code.to_be_bytes())).await;
        return;
    }
    let to_client = {
        let shared = shared.clone();
        let mut ended = shared.ended.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    received = live.recv() => match received {
                        Ok(bytes) => {
                            if writer.write_all(&frame(kind::OUTPUT, &bytes)).await.is_err() {
                                return;
                            }
                        }
                        // A client too slow for the stream is let go; it can attach again for the ring.
                        Err(_) => return,
                    },
                    changed = ended.changed() => {
                        if changed.is_err() || !*ended.borrow() {
                            continue;
                        }
                        // What the shell wrote just before it ended reaches the reader a moment later: given that
                        // moment, then sent, then its end.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        while let Ok(bytes) = live.try_recv() {
                            if writer.write_all(&frame(kind::OUTPUT, &bytes)).await.is_err() {
                                return;
                            }
                        }
                        let code = locked(&shared.exit).unwrap_or(-1);
                        let _ = writer.write_all(&frame(kind::EXIT, &code.to_be_bytes())).await;
                        return;
                    }
                }
            }
        })
    };
    let Ok(fd) = shared.master.try_clone() else { return };
    let mut input = std::fs::File::from(fd);
    while let Ok(Some((kind_of, payload))) = read_frame(&mut reader).await {
        match kind_of {
            kind::INPUT => {
                use std::io::Write as _;
                if input.write_all(&payload).is_err() {
                    break;
                }
            }
            kind::RESIZE => {
                if let Some((cols, rows)) = size_of(&payload) {
                    set_size(shared.master.as_raw_fd(), cols, rows);
                }
            }
            kind::CLOSE => {
                hang_up(&shared).await;
                break;
            }
            _ => {}
        }
    }
    to_client.abort();
}

/// The program asked to draw itself again: its terminal's foreground group signalled as a resize would.
fn redraw(shared: &Shared) {
    // SAFETY: tcgetpgrp reads the master's foreground process group.
    let group = unsafe { libc::tcgetpgrp(shared.master.as_raw_fd()) };
    if group > 0 {
        let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(group), nix::sys::signal::Signal::SIGWINCH);
    }
}

/// The terminal ended: its shell's session hung up, then killed if it is still there two seconds later. Returns once
/// the shell's end is written in the terminal's folder.
async fn hang_up(shared: &Shared) {
    let group = nix::unistd::Pid::from_raw(shared.child);
    let ended = |within: u32| async move {
        for _ in 0..within {
            if locked(&shared.exit).is_some() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    };
    let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGHUP);
    if ended(40).await {
        return;
    }
    let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
    ended(20).await;
}
