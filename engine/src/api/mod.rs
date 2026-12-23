mod agents;
mod computer;
mod conversation;
mod engine;
mod files;
mod folders;
mod fork;
mod git;
mod history;
mod hooks;
mod inbox;
mod messages;
mod ports;
mod profiles;
mod terminals;
mod tool_servers;
mod workspace;
mod worktree;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use subtle::ConstantTimeEq;

use crate::events::Events;
use crate::store::Store;
use crate::tokens::{Caller, Remote, Scope};

pub struct Engine {
    pub store: Store,
    pub events: Events,
    pub data: PathBuf,
    pub token: String,
    pub remote_token: String,
    pub level: tokio::sync::watch::Sender<Remote>,
    pub port: u16,
    pub terminals: crate::terminals::Places,
    pub approvals: std::sync::Mutex<std::collections::HashMap<String, serde_json::Value>>,
    pub tool_servers: crate::tool_servers::ToolServers,
    pub sign_ins: crate::profiles::SignIns,
    pub computer: crate::computer::Computer,
}

pub type Shared = State<Arc<Engine>>;

#[derive(Debug)]
pub struct Refusal(pub StatusCode, pub &'static str);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, axum::Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

pub type Answer = Result<Response, Refusal>;

pub fn ok(status: StatusCode, body: serde_json::Value) -> Answer {
    Ok((status, axum::Json(body)).into_response())
}

pub const INVALID_REQUEST: Refusal = Refusal(StatusCode::BAD_REQUEST, "invalid_request");
pub const AGENT_NOT_FOUND: Refusal = Refusal(StatusCode::NOT_FOUND, "agent_not_found");
pub const AGENT_BUSY: Refusal = Refusal(StatusCode::CONFLICT, "agent_busy");

pub fn agent_of(engine: &Engine, id: &str) -> Result<crate::model::AgentRecord, Refusal> {
    if !crate::ids::is_agent(id) {
        return Err(AGENT_NOT_FOUND);
    }
    engine.store.agent(id).ok_or(AGENT_NOT_FOUND)
}

pub fn idle_agent(engine: &Engine, id: &str) -> Result<crate::model::AgentRecord, Refusal> {
    let agent = agent_of(engine, id)?;
    if matches!(agent.state, crate::model::AgentState::Running | crate::model::AgentState::WaitingUser) {
        return Err(AGENT_BUSY);
    }
    Ok(agent)
}

pub struct Params<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> axum::extract::FromRequestParts<S> for Params<T> {
    type Rejection = Refusal;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, state: &S) -> Result<Self, Refusal> {
        axum::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Query(value)| Params(value))
            .map_err(|_| INVALID_REQUEST)
    }
}

pub struct Body<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = Refusal;

    async fn from_request(request: Request, state: &S) -> Result<Self, Refusal> {
        let parsed: Result<axum::Json<T>, JsonRejection> = axum::Json::from_request(request, state).await;
        parsed.map(|axum::Json(value)| Body(value)).map_err(|_| INVALID_REQUEST)
    }
}

async fn checked(State(engine): Shared, mut request: Request, next: Next) -> Response {
    let host = request.headers().get(header::HOST).and_then(|value| value.to_str().ok()).unwrap_or("");
    let name = host.rsplit_once(':').filter(|(_, port)| port.parse::<u16>().is_ok()).map_or(host, |(name, _)| name);
    if name != "127.0.0.1" && name != "localhost" {
        return Refusal(StatusCode::MISDIRECTED_REQUEST, "wrong_host").into_response();
    }
    let presented = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    let caller = if bool::from(presented.as_bytes().ct_eq(engine.token.as_bytes())) {
        Caller::owner()
    } else if bool::from(presented.as_bytes().ct_eq(engine.remote_token.as_bytes())) {
        Caller::remote(engine.level.subscribe())
    } else if let Some(caller) = crate::tokens::driver(&engine.store, presented) {
        caller
    } else {
        return Refusal(StatusCode::UNAUTHORIZED, "unauthorized").into_response();
    };
    if !reaches(&caller, request.method(), request.uri().path()) {
        return Refusal(StatusCode::FORBIDDEN, "forbidden").into_response();
    }
    request.extensions_mut().insert(caller);
    next.run(request).await
}

const NEEDS: &[(&str, &str, &[Scope])] = &[
    ("GET", "/v1/engine", &[]),
    ("GET", "/v1/remote", &[]),
    ("GET", "/v1/agents/{}/conversation", &[Scope::Read]),
    ("POST", "/v1/agents/{}/attachments", &[Scope::Send]),
    ("POST", "/v1/agents/{}/messages", &[Scope::Send]),
    ("POST", "/v1/agents/{}/worktree", &[Scope::Peer]),
    ("DELETE", "/v1/agents/{}/worktree", &[Scope::Peer]),
    ("PUT", "/v1/agents/{}/directory", &[Scope::Peer]),
    ("PUT", "/v1/agents/{}/title", &[Scope::Peer]),
    ("GET", "/v1/agents/{}/tool-servers", &[Scope::Peer]),
    ("POST", "/v1/workspace-agent", &[Scope::Start]),
    ("*", "/v1/agents/{}/workspace/**", &[Scope::Peer]),
    ("GET", "/v1/agents/{}/terminals/{}", &[Scope::Terminal]),
    ("DELETE", "/v1/agents/{}/terminals/{}", &[Scope::Terminal]),
    ("GET", "/v1/agents/{}/terminals/{}/output", &[Scope::Terminal, Scope::Peer]),
    ("GET", "/v1/agents/{}/terminals/{}/commands", &[Scope::Terminal, Scope::Peer]),
    ("POST", "/v1/agents/{}/terminals/{}/input", &[Scope::Terminal]),
    ("GET", "/v1/agents/{}/ports/{}/stream", &[Scope::Terminal]),
    ("*", "/v1/hooks/**", &[Scope::Admin]),
    ("*", "/v1/tool-servers", &[Scope::Admin]),
    ("GET", "/v1/computer", &[Scope::Read]),
    ("*", "/v1/computer/**", &[Scope::Admin]),
    ("PUT", "/v1/agents/{}/computer", &[Scope::Admin]),
    ("POST", "/v1/agents/{}/computer/answer", &[Scope::Answer]),
    ("*", "/v1/runtimes/{}/update", &[Scope::Admin]),
    ("PUT", "/v1/remote", &[Scope::Admin]),
    ("POST", "/v1/agents", &[Scope::Start]),
    ("DELETE", "/v1/agents/{}", &[Scope::Start]),
    ("POST", "/v1/agents/{}/purge", &[Scope::Start]),
    ("POST", "/v1/agents/{}/start", &[Scope::Start]),
    ("POST", "/v1/agents/{}/restart", &[Scope::Start]),
    ("POST", "/v1/agents/{}/fork", &[Scope::Start]),
    ("GET", "/v1/folders", &[Scope::Start]),
    ("GET", "/v1/profiles/**", &[Scope::Read]),
    ("*", "/v1/profiles/**", &[Scope::Start]),
];

fn needs(method: &Method, path: &str) -> &'static [Scope] {
    let segments: Vec<&str> = path.split('/').collect();
    let matches = |pattern: &str| {
        let wanted: Vec<&str> = pattern.split('/').collect();
        if wanted.last() == Some(&"**") {
            let fixed = &wanted[..wanted.len() - 1];
            return segments.len() >= fixed.len() && fits(fixed, &segments[..fixed.len()]);
        }
        wanted.len() == segments.len() && fits(&wanted, &segments)
    };
    NEEDS
        .iter()
        .find(|(wanted, pattern, _)| (*wanted == "*" || *wanted == method.as_str()) && matches(pattern))
        .map_or(if method == Method::GET { &[Scope::Read] } else { &[Scope::Manage] }, |(_, _, scopes)| *scopes)
}

fn fits(pattern: &[&str], segments: &[&str]) -> bool {
    pattern.iter().zip(segments).all(|(wanted, segment)| *wanted == "{}" || wanted == segment)
}

fn reaches(caller: &Caller, method: &Method, path: &str) -> bool {
    if let Some(agent) = &caller.agent {
        let segments: Vec<&str> = path.split('/').collect();
        let own = matches!(segments.as_slice(), ["", "v1", "agents", id, ..] if id == agent);
        if !(own || (method == Method::GET && path == "/v1/engine")) {
            return false;
        }
    }
    let needed = needs(method, path);
    needed.is_empty() || needed.iter().any(|scope| caller.may(*scope))
}

async fn not_found() -> Refusal {
    Refusal(StatusCode::NOT_FOUND, "route_not_found")
}

pub fn router(engine: Arc<Engine>) -> Router {
    Router::new()
        .merge(engine::routes())
        .merge(agents::routes())
        .merge(fork::routes())
        .merge(terminals::routes())
        .merge(files::routes())
        .merge(folders::routes())
        .merge(git::routes())
        .merge(worktree::routes())
        .merge(ports::routes())
        .merge(inbox::routes())
        .merge(history::routes())
        .merge(messages::routes())
        .merge(hooks::routes())
        .merge(tool_servers::routes())
        .merge(profiles::routes())
        .merge(workspace::routes())
        .merge(computer::routes())
        .fallback(not_found)
        .layer(middleware::from_fn_with_state(engine.clone(), checked))
        .with_state(engine)
}
