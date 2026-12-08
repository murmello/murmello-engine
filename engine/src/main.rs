//! `murmello-engine`: the engine, started by the desktop app (or by hand) with no arguments.
//!
//! It keeps its data in `MURMELLO_ENGINE_DATA`, else the person's application-support folder. It listens on loopback, on
//! `MURMELLO_ENGINE_PORT` or a port of the system's choosing, and writes two files there, readable by the person alone,
//! each with the address and a token: `engine.json`, the owner's, for the apps on this computer, and `remote.json`, for
//! the app on another of the person's computers, held to this one's level (`tokens::Remote`). Both tokens are new at
//! each start. `MURMELLO_REMOTE` gives the level when none is kept yet. It ends on SIGINT or SIGTERM; the terminals it
//! started run on.
//!
//! `murmello-engine hold <dir> <socket>` is a terminal's holder (`terminals`), started by the engine.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use murmello_engine::api::{self, Engine};
use murmello_engine::events::Events;
use murmello_engine::{ids, store};

/// How long requests being answered are waited for once the engine is told to stop.
const ANSWERED_WITHIN: Duration = Duration::from_secs(5);
/// How long work still on the engine's threads is waited for after that.
const LEFT_WITHIN: Duration = Duration::from_secs(2);

fn data_folder() -> Result<PathBuf, String> {
    if let Some(folder) = std::env::var_os("MURMELLO_ENGINE_DATA") {
        return Ok(PathBuf::from(folder));
    }
    dirs::data_dir().map(|folder| folder.join("Murmello").join("Engine")).ok_or_else(|| "no data folder".to_owned())
}

/// Writes where the engine listens, a token and its process, to a file in its data folder readable by the person alone,
/// whole or not at all.
fn announce(data: &std::path::Path, file: &str, port: u16, token: &str) -> Result<(), String> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = data.join(file);
    let written = path.with_extension("json.new");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(&written)
        .map_err(|error| format!("{}: {error}", written.display()))?;
    let said =
        serde_json::json!({ "url": format!("http://127.0.0.1:{port}"), "token": token, "pid": std::process::id() });
    file.write_all(said.to_string().as_bytes()).map_err(|error| error.to_string())?;
    std::fs::rename(&written, &path).map_err(|error| error.to_string())
}

async fn stopped() {
    let mut terminate =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("a SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}

async fn run() -> Result<(), String> {
    let data = data_folder()?;
    let store = store::Store::open(&data)?;
    if murmello_engine::profiles::keep_workspace(&store, &data).is_none() {
        eprintln!("murmello-engine: the Workspace agent's profile couldn't be made");
    }
    let port: u16 = std::env::var("MURMELLO_ENGINE_PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(0);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.map_err(|error| error.to_string())?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    let token = ids::token();
    let remote_token = ids::token();
    let level = murmello_engine::tokens::starting_level(&store, std::env::var("MURMELLO_REMOTE").ok().as_deref());
    // `remote.json` first: once `engine.json` names this process, the other file already does too.
    announce(&data, "remote.json", port, &remote_token)?;
    announce(&data, "engine.json", port, &token)?;
    // The coding agents it drives, as the drivers say them: known before any agent is picked up or listed.
    murmello_engine::updates::open(&data);
    murmello_engine::runtimes::load(&data).await;
    // Where the folder index is kept; home is only read once folders are asked for.
    murmello_engine::folders::open(&data);
    let terminals = murmello_engine::terminals::Places::new(&data);
    let approvals = std::sync::Mutex::default();
    let events = Events::open(&data)?;
    let level = tokio::sync::watch::Sender::new(level);
    let tool_servers = murmello_engine::tool_servers::ToolServers::default();
    let sign_ins = murmello_engine::profiles::SignIns::default();
    let engine = Arc::new(Engine {
        store,
        events,
        data,
        token,
        remote_token,
        level,
        port,
        terminals,
        approvals,
        tool_servers,
        sign_ins,
    });
    // What was running before the engine stopped, or before the computer restarted, is followed again.
    tokio::spawn(murmello_engine::drivers::pick_up(engine.clone()));
    murmello_engine::drivers::ask_models();
    murmello_engine::updates::start();
    murmello_engine::inbox::watch(engine.clone());
    murmello_engine::terminal_agents::watch(engine.clone());
    murmello_engine::ended::watch(engine.clone());
    eprintln!("murmello-engine {} listens on 127.0.0.1:{port}", murmello_engine::VERSION);
    let told = Arc::new(tokio::sync::Notify::new());
    let stop = told.clone();
    let serving = async move {
        axum::serve(listener, api::router(engine))
            .with_graceful_shutdown(async move {
                stopped().await;
                stop.notify_one();
            })
            .await
    };
    tokio::select! {
        served = serving => served.map_err(|error| error.to_string()),
        // Told to stop: what is being answered gets a moment to finish, and a request that takes longer (one that
        // waits on a driver, say) is left unanswered rather than keeping the engine from ending.
        () = async {
            told.notified().await;
            tokio::time::sleep(ANSWERED_WITHIN).await;
        } => Ok(()),
    }
}

fn main() -> ExitCode {
    // `hold <dir> <socket>`: a terminal's holder, which the engine starts and which outlives it.
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let [command, dir, socket] = args.as_slice()
        && command == "hold"
    {
        return murmello_engine::terminals::hold_main(std::path::Path::new(dir), std::path::Path::new(socket));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
    let ended = runtime.block_on(run());
    // A stopped engine ends. Work still on its threads (a copy of many files, a program it waits on) gets a moment,
    // then is left: a runtime dropped as it is would wait for that work however long it takes, and one that never
    // ends would keep a stopped engine running with nothing listening.
    runtime.shutdown_timeout(LEFT_WITHIN);
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("murmello-engine: {why}");
            ExitCode::FAILURE
        }
    }
}
