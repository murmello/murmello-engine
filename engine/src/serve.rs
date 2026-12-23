use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use crate::api::{self, Engine};
use crate::events::Events;
use crate::{ids, places, store};

const ANSWERED_WITHIN: Duration = Duration::from_secs(5);
const LEFT_WITHIN: Duration = Duration::from_secs(2);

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
    let (generation, revision) = crate::contract_version();
    let said = serde_json::json!({
        "url": format!("http://127.0.0.1:{port}"),
        "token": token,
        "pid": std::process::id(),
        "version": crate::VERSION,
        "contract": { "generation": generation, "revision": revision },
    });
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

async fn run(data: std::path::PathBuf) -> Result<(), String> {
    let store = store::Store::open(&data)?;
    if crate::profiles::keep_workspace(&store, &data).is_none() {
        eprintln!("murmello-engine: the Workspace agent's profile couldn't be made");
    }
    let port: u16 = std::env::var("MURMELLO_ENGINE_PORT").ok().and_then(|port| port.parse().ok()).unwrap_or(0);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.map_err(|error| error.to_string())?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    let token = ids::token();
    let remote_token = ids::token();
    let level = crate::tokens::starting_level(&store, std::env::var("MURMELLO_REMOTE").ok().as_deref());
    announce(&data, "remote.json", port, &remote_token)?;
    announce(&data, "engine.json", port, &token)?;
    crate::updates::open(&data);
    crate::runtimes::load(&data).await;
    crate::folders::open(&data);
    let terminals = crate::terminals::Places::new(&data, places::open_sockets(&data));
    let approvals = std::sync::Mutex::default();
    let events = Events::open(&data)?;
    let level = tokio::sync::watch::Sender::new(level);
    let tool_servers = crate::tool_servers::ToolServers::default();
    let sign_ins = crate::profiles::SignIns::default();
    let computer = crate::computer::Computer::open(&store, &data);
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
        computer,
    });
    crate::computer::start(&engine);
    tokio::spawn(crate::drivers::pick_up(engine.clone()));
    crate::drivers::ask_models();
    crate::updates::start();
    crate::inbox::watch(engine.clone());
    crate::terminal_agents::watch(engine.clone());
    crate::ended::watch(engine.clone());
    eprintln!("murmello-engine {} listens on 127.0.0.1:{port}", crate::VERSION);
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
        () = async {
            told.notified().await;
            tokio::time::sleep(ANSWERED_WITHIN).await;
        } => Ok(()),
    }
}

pub fn serve() -> ExitCode {
    let failed = |why: &str| {
        eprintln!("murmello-engine: {why}");
        ExitCode::FAILURE
    };
    let data = match places::data() {
        Ok(data) => data,
        Err(why) => return failed(&why),
    };
    if let Err(why) = places::make_data(&data) {
        return failed(&why);
    }
    let _lock = match places::Lock::take(&data) {
        Ok(lock) => lock,
        Err(pid) => return failed(&format!("an engine already runs on {} (process {pid})", data.display())),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("a runtime");
    let ended = runtime.block_on(run(data));
    runtime.shutdown_timeout(LEFT_WITHIN);
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => failed(&why),
    }
}
