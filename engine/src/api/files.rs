//! An agent's files (`/v1/agents/{id}/files/...`), as `files.rs` reads and writes them, and a file added to a message
//! (`/v1/agents/{id}/attachments`).

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path as Param, State};
use axum::http::StatusCode;
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use axum::response::Response;
use axum::routing::{get, post, put};
use serde::Deserialize;
use serde_json::json;
use tokio::io::AsyncReadExt as _;

use super::{Answer, Body, Engine, INVALID_REQUEST, Params, Refusal, Shared, agent_of, ok};
use crate::drivers::workplace;
use crate::files::{self, Refused};

/// The most a file written or attached takes, in bytes.
const WRITE_LIMIT: usize = 20 * 1024 * 1024;
/// How much of a file is read at a time as it is sent.
const SENT_AT_ONCE: u64 = 64 * 1024;

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/agents/{id}/files", get(list))
        .route("/v1/agents/{id}/files/search", get(search))
        .route("/v1/agents/{id}/files/preview", get(preview))
        .route("/v1/agents/{id}/files/folder", post(make_folder))
        .route(
            "/v1/agents/{id}/files/content",
            get(read).merge(put(write).layer(DefaultBodyLimit::max(WRITE_LIMIT + 1))),
        )
        .route("/v1/agents/{id}/attachments", post(attach).layer(DefaultBodyLimit::max(WRITE_LIMIT + 1)))
}

impl From<Refused> for Refusal {
    fn from(refused: Refused) -> Refusal {
        match refused {
            Refused::PathInvalid => Refusal(StatusCode::BAD_REQUEST, "files_path_invalid"),
            Refused::NotFound => Refusal(StatusCode::NOT_FOUND, "file_not_found"),
            Refused::NotAFolder => Refusal(StatusCode::CONFLICT, "files_not_a_folder"),
            Refused::NotAFile => Refusal(StatusCode::CONFLICT, "files_not_a_file"),
            Refused::Exists => Refusal(StatusCode::CONFLICT, "files_exists"),
            Refused::Changed => Refusal(StatusCode::CONFLICT, "files_changed"),
            Refused::Unavailable => Refusal(StatusCode::SERVICE_UNAVAILABLE, "files_unavailable"),
        }
    }
}

/// Blocking filesystem work, off the engine's threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work).await.map_err(|_| Refused::Unavailable.into())
}

fn root(engine: &Engine, id: &str) -> Result<PathBuf, Refusal> {
    Ok(workplace(&agent_of(engine, id)?))
}

/// `o:<offset>`, the last page's `next`.
fn offset(cursor: Option<&str>) -> Result<usize, Refusal> {
    let Some(cursor) = cursor else { return Ok(0) };
    let digits = cursor.strip_prefix("o:").filter(|digits| (1..=7).contains(&digits.len()));
    digits.and_then(|digits| digits.parse().ok()).ok_or(INVALID_REQUEST)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListQuery {
    path: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchQuery {
    q: String,
    cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathQuery {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteQuery {
    path: String,
    replaces: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderRequest {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachQuery {
    name: String,
}

async fn list(State(engine): Shared, Param(id): Param<String>, Params(query): Params<ListQuery>) -> Answer {
    let root = root(&engine, &id)?;
    let rel = files::checked_path(query.path.as_deref().unwrap_or(""), true)?;
    let offset = offset(query.cursor.as_deref())?;
    let limit = query.limit.unwrap_or(200);
    if !(1..=files::PAGE).contains(&limit) {
        return Err(INVALID_REQUEST);
    }
    let listed = blocking(move || files::list(&root, &rel, offset, limit)).await??;
    ok(StatusCode::OK, json!(listed))
}

async fn search(State(engine): Shared, Param(id): Param<String>, Params(query): Params<SearchQuery>) -> Answer {
    let root = root(&engine, &id)?;
    if query.q.is_empty() || query.q.chars().count() > 200 || query.q.contains('\0') {
        return Err(INVALID_REQUEST);
    }
    let offset = offset(query.cursor.as_deref())?;
    let found = blocking(move || files::search(&root, &query.q, offset)).await??;
    ok(StatusCode::OK, json!(found))
}

async fn preview(State(engine): Shared, Param(id): Param<String>, Params(query): Params<PathQuery>) -> Answer {
    let root = root(&engine, &id)?;
    let rel = files::checked_path(&query.path, false)?;
    let shown = blocking(move || files::preview(&root, &rel)).await??;
    ok(StatusCode::OK, shown)
}

/// A file's bytes as they are, sent as they are read, so a large one is never held whole. No more than the size said
/// at the start is sent, though the file grows meanwhile.
async fn read(State(engine): Shared, Param(id): Param<String>, Params(query): Params<PathQuery>) -> Answer {
    let root = root(&engine, &id)?;
    let rel = files::checked_path(&query.path, false)?;
    let (at, size) = blocking(move || files::whole(&root, &rel)).await??;
    let file = tokio::fs::File::open(&at).await.map_err(|_| Refusal::from(Refused::Unavailable))?;
    let bytes = futures_util::stream::unfold((file, size), |(mut file, left)| async move {
        if left == 0 {
            return None;
        }
        let mut chunk = vec![0; usize::try_from(left.min(SENT_AT_ONCE)).unwrap_or(0)];
        match file.read(&mut chunk).await {
            Ok(0) => None,
            Ok(read) => {
                chunk.truncate(read);
                let sent = u64::try_from(read).unwrap_or(left);
                Some((Ok(Bytes::from(chunk)), (file, left.saturating_sub(sent))))
            }
            Err(error) => Some((Err(error), (file, 0))),
        }
    });
    Response::builder()
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(CONTENT_LENGTH, size)
        .body(axum::body::Body::from_stream(bytes))
        .map_err(|_| Refused::Unavailable.into())
}

async fn write(
    State(engine): Shared,
    Param(id): Param<String>,
    Params(query): Params<WriteQuery>,
    bytes: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Answer {
    let root = root(&engine, &id)?;
    let rel = files::checked_path(&query.path, false)?;
    let bytes = bytes.map_err(|_| Refusal(StatusCode::PAYLOAD_TOO_LARGE, "file_too_large"))?;
    if bytes.len() > WRITE_LIMIT {
        return Err(Refusal(StatusCode::PAYLOAD_TOO_LARGE, "file_too_large"));
    }
    let written = blocking(move || files::write(&root, &rel, query.replaces.as_deref(), &bytes)).await??;
    ok(StatusCode::OK, json!(written))
}

async fn make_folder(State(engine): Shared, Param(id): Param<String>, Body(body): Body<FolderRequest>) -> Answer {
    let root = root(&engine, &id)?;
    let rel = files::checked_path(&body.path, false)?;
    let made = rel.clone();
    blocking(move || files::make_folder(&root, &rel)).await??;
    ok(StatusCode::CREATED, json!({ "path": made }))
}

/// A file added to a message: kept in the agent's own folder of the engine's data, under a name of its own, where the
/// agent can read it; the answer says where.
async fn attach(
    State(engine): Shared,
    Param(id): Param<String>,
    Params(query): Params<AttachQuery>,
    bytes: Result<Bytes, axum::extract::rejection::BytesRejection>,
) -> Answer {
    agent_of(&engine, &id)?;
    let name = query.name.trim();
    let plain = !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\0'])
        && name != "."
        && name != ".."
        && !name.starts_with('.');
    if !plain {
        return Err(Refusal(StatusCode::BAD_REQUEST, "attachment_name_invalid"));
    }
    let too_large = Refusal(StatusCode::PAYLOAD_TOO_LARGE, "attachment_too_large");
    let bytes = bytes.map_err(|_| Refusal(StatusCode::PAYLOAD_TOO_LARGE, "attachment_too_large"))?;
    if bytes.len() > WRITE_LIMIT {
        return Err(too_large);
    }
    let folder = crate::drivers::folder(&engine, &id).join("attachments").join(crate::ids::random_hex(4));
    let path = folder.join(name);
    let size = bytes.len();
    let at = path.clone();
    blocking(move || std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&at, &bytes)))
        .await?
        .map_err(|_| Refusal::from(Refused::Unavailable))?;
    ok(StatusCode::OK, json!({ "path": path, "size": size }))
}
