use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};

use super::agents::given_name;
use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, ok};
use crate::model::{AgentRecord, Profile, RuntimeType};
use crate::profiles::{self, OWN, Place, RUNTIME, WORKSPACE};
use crate::{ids, runtimes};

pub(super) const PROFILE_NOT_FOUND: Refusal = Refusal(StatusCode::NOT_FOUND, "profile_not_found");
const PROFILE_IS_OWN: Refusal = Refusal(StatusCode::CONFLICT, "profile_is_own");
const PROFILE_IS_WORKSPACE: Refusal = Refusal(StatusCode::CONFLICT, "profile_is_workspace");
const RUNTIME_MISSING: Refusal = Refusal(StatusCode::CONFLICT, "runtime_missing");

const OWN_NAME: &str = "Your Claude Code";

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/profiles", get(list).post(create))
        .route("/v1/profiles/{id}", get(read).patch(rename).delete(remove))
        .route("/v1/profiles/{id}/sign-in", post(sign_in).delete(cancel_sign_in))
        .route("/v1/profiles/{id}/sign-in/code", post(sign_in_code))
        .route("/v1/profiles/{id}/sign-out", post(sign_out))
}

struct Listed {
    profile: Option<Profile>,
    place: Place,
}

impl Listed {
    fn id(&self) -> &str {
        self.profile.as_ref().map_or(OWN, |profile| profile.id.as_str())
    }

    fn own(&self) -> bool {
        self.profile.is_none()
    }
}

async fn found(engine: &Engine, id: &str) -> Result<Listed, Refusal> {
    if id == OWN {
        return Ok(Listed { profile: None, place: profiles::own().await.ok_or(PROFILE_NOT_FOUND)? });
    }
    if !ids::is_profile(id) {
        return Err(INVALID_REQUEST);
    }
    let profile = engine.store.profile(id).ok_or(PROFILE_NOT_FOUND)?;
    Ok(Listed { place: profiles::place(&engine.data, id), profile: Some(profile) })
}

async fn program() -> Option<PathBuf> {
    let runtime = runtimes::get(&RuntimeType::new(RUNTIME)?).await?;
    runtime.program.clone().filter(|_| runtime.usable())
}

fn on(agent: &AgentRecord, id: &str) -> bool {
    agent.runtime.kind.as_str() == RUNTIME && agent.profile.as_deref().unwrap_or(OWN) == id
}

async fn shown(engine: &Engine, program: Option<&PathBuf>, listed: Listed) -> Value {
    let account = match program {
        Some(program) => profiles::account(program, &listed.place, listed.own()).await,
        None => None,
    };
    let place = listed.place.clone();
    let holds = tokio::task::spawn_blocking(move || profiles::holds(&place)).await.unwrap_or_default();
    let agents = engine.store.agents().iter().filter(|agent| on(agent, listed.id())).count();
    let sign_in = engine.sign_ins.under_way(listed.id()).map(|address| json!({ "url": address }));
    let mut view = match &listed.profile {
        Some(profile) => json!(profile),
        None => json!({ "id": OWN, "name": OWN_NAME, "runtime": RUNTIME, "directory": listed.place.directory }),
    };
    view["own"] = json!(listed.own());
    view["workspace"] = json!(listed.id() == WORKSPACE);
    view["agents"] = json!(agents);
    view["account"] = json!(account);
    view["holds"] = json!(holds);
    view["signIn"] = json!(sign_in);
    view
}

async fn list(State(engine): Shared) -> Answer {
    let program = program().await;
    let mut listed = Vec::new();
    if let Some(place) = profiles::own().await {
        listed.push(Listed { profile: None, place });
    }
    let mut kept = engine.store.profiles();
    kept.sort_by_key(|profile| profile.id != WORKSPACE);
    for profile in kept {
        listed.push(Listed { place: profiles::place(&engine.data, &profile.id), profile: Some(profile) });
    }
    let shown =
        futures_util::future::join_all(listed.into_iter().map(|each| shown(&engine, program.as_ref(), each))).await;
    ok(StatusCode::OK, json!({ "profiles": shown }))
}

async fn read(State(engine): Shared, Path(id): Path<String>) -> Answer {
    let listed = found(&engine, &id).await?;
    ok(StatusCode::OK, json!({ "profile": shown(&engine, program().await.as_ref(), listed).await }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRequest {
    name: String,
    from: Option<String>,
}

async fn create(State(engine): Shared, Body(request): Body<CreateRequest>) -> Answer {
    let name = given_name(&request.name)?;
    let from = match request.from.as_deref() {
        Some(id) => Some(found(&engine, id).await?.place),
        None => None,
    };
    let id = ids::profile();
    let place = profiles::place(&engine.data, &id);
    let folder = place.clone();
    let made = tokio::task::spawn_blocking(move || profiles::make(&folder, from.as_ref())).await;
    if !matches!(made, Ok(Ok(()))) {
        let _ = tokio::fs::remove_dir_all(&place.directory).await;
        return Err(Refusal(StatusCode::CONFLICT, "profile_failed"));
    }
    let now = crate::now();
    let profile = Profile {
        id,
        name,
        runtime: RuntimeType::new(RUNTIME).expect("a runtime's id"),
        revision: engine.store.next_revision(),
        created_at: now.clone(),
        updated_at: now,
        directory: place.directory.to_string_lossy().into_owned(),
    };
    engine.store.put_profile(&profile);
    let listed = Listed { profile: Some(profile), place };
    ok(StatusCode::CREATED, json!({ "profile": shown(&engine, program().await.as_ref(), listed).await }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameRequest {
    name: String,
}

async fn rename(State(engine): Shared, Path(id): Path<String>, Body(request): Body<RenameRequest>) -> Answer {
    let listed = found(&engine, &id).await?;
    let Some(mut profile) = listed.profile else { return Err(PROFILE_IS_OWN) };
    if profile.id == WORKSPACE {
        return Err(PROFILE_IS_WORKSPACE);
    }
    profile.name = given_name(&request.name)?;
    profile.revision = engine.store.next_revision();
    profile.updated_at = crate::now();
    engine.store.put_profile(&profile);
    let listed = Listed { profile: Some(profile), place: listed.place };
    ok(StatusCode::OK, json!({ "profile": shown(&engine, program().await.as_ref(), listed).await }))
}

async fn remove(State(engine): Shared, Path(id): Path<String>) -> Answer {
    let listed = found(&engine, &id).await?;
    if listed.own() {
        return Err(PROFILE_IS_OWN);
    }
    if id == WORKSPACE {
        return Err(PROFILE_IS_WORKSPACE);
    }
    if engine.store.agents().iter().any(|agent| on(agent, &id)) {
        return Err(Refusal(StatusCode::CONFLICT, "profile_in_use"));
    }
    engine.sign_ins.cancel(&id);
    if let Some(program) = program().await {
        profiles::sign_out(&program, &listed.place, false).await;
    }
    engine.store.remove_profile(&id);
    let _ = tokio::fs::remove_dir_all(&listed.place.directory).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn sign_in(State(engine): Shared, Path(id): Path<String>) -> Answer {
    let listed = found(&engine, &id).await?;
    let program = program().await.ok_or(RUNTIME_MISSING)?;
    let address = engine
        .sign_ins
        .start(listed.id(), &program, &listed.place, listed.own())
        .await
        .map_err(|_| Refusal(StatusCode::CONFLICT, "sign_in_failed"))?;
    ok(StatusCode::OK, json!({ "signIn": { "url": address } }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeRequest {
    code: String,
}

const MOST_CODE: usize = 1024;

async fn sign_in_code(State(engine): Shared, Path(id): Path<String>, Body(request): Body<CodeRequest>) -> Answer {
    let listed = found(&engine, &id).await?;
    let code = request.code.trim();
    if code.is_empty() || code.len() > MOST_CODE || code.chars().any(char::is_control) {
        return Err(INVALID_REQUEST);
    }
    if !engine.sign_ins.code(listed.id(), code.to_owned()) {
        return Err(Refusal(StatusCode::CONFLICT, "sign_in_not_started"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn cancel_sign_in(State(engine): Shared, Path(id): Path<String>) -> Answer {
    let listed = found(&engine, &id).await?;
    engine.sign_ins.cancel(listed.id());
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn sign_out(State(engine): Shared, Path(id): Path<String>) -> Answer {
    let listed = found(&engine, &id).await?;
    let program = program().await.ok_or(RUNTIME_MISSING)?;
    engine.sign_ins.cancel(listed.id());
    if !profiles::sign_out(&program, &listed.place, listed.own()).await {
        return Err(Refusal(StatusCode::CONFLICT, "sign_out_failed"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
