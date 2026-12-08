//! Boards: made, named, ordered and deleted; their canvas, lines and lead saved at the version they were read at.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Path as Param, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, put};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Answer, Body, Engine, INVALID_REQUEST, Refusal, Shared, ok};
use crate::events::Event;
use crate::ids;
use crate::model::{Board, BoardEdge};

const BOARD_NOT_FOUND: Refusal = Refusal(StatusCode::NOT_FOUND, "board_not_found");
/// The most a canvas holds, in cards and in bytes of JSON; the most lines a board has.
const MOST_CARDS: usize = 200;
const MOST_LAYOUT_BYTES: usize = 64 * 1024;
const MOST_EDGES: usize = 400;

pub fn routes() -> Router<Arc<Engine>> {
    Router::new()
        .route("/v1/boards", get(list).post(create))
        .route("/v1/boards/order", put(order))
        .route("/v1/boards/{id}", patch(rename).delete(delete))
        .route("/v1/boards/{id}/layout", patch(save_layout))
        .route("/v1/boards/{id}/edges", put(save_edges))
        .route("/v1/boards/{id}/lead", put(set_lead))
}

fn board_answer(status: StatusCode, board: &Board) -> Answer {
    ok(status, json!({ "board": board }))
}

fn found(engine: &Engine, id: &str) -> Result<Board, Refusal> {
    if !ids::is_board(id) {
        return Err(INVALID_REQUEST);
    }
    engine.store.board(id).ok_or(BOARD_NOT_FOUND)
}

fn save(engine: &Engine, board: &mut Board) {
    board.revision = engine.store.next_revision();
    engine.store.put_board(board);
    engine.events.board(board);
}

/// A board's name: trimmed, 1 to 60 characters, no NUL.
fn board_name(name: &str) -> Result<String, Refusal> {
    let trimmed = name.trim();
    let length = trimmed.chars().count();
    if length == 0 || length > 60 || trimmed.contains('\0') {
        return Err(INVALID_REQUEST);
    }
    Ok(trimmed.to_owned())
}

async fn list(State(engine): Shared) -> Answer {
    ok(StatusCode::OK, json!({ "boards": engine.store.boards() }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameRequest {
    name: String,
}

async fn create(State(engine): Shared, Body(request): Body<NameRequest>) -> Answer {
    let position = u32::try_from(engine.store.boards().len()).unwrap_or(u32::MAX);
    let mut board = Board {
        id: ids::board(),
        name: board_name(&request.name)?,
        position,
        revision: 0,
        layout: json!({ "v": 1, "cards": [] }),
        layout_version: 0,
        edges: Vec::new(),
        edges_version: 0,
        lead: None,
        chat: None,
    };
    save(&engine, &mut board);
    board_answer(StatusCode::CREATED, &board)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderRequest {
    boards: Vec<String>,
}

async fn order(State(engine): Shared, Body(request): Body<OrderRequest>) -> Answer {
    let boards = engine.store.boards();
    let named: HashSet<&String> = request.boards.iter().collect();
    let every = boards.len() == request.boards.len()
        && named.len() == request.boards.len()
        && boards.iter().all(|board| named.contains(&board.id));
    if !every {
        return Err(Refusal(StatusCode::BAD_REQUEST, "board_order_invalid"));
    }
    for mut board in boards {
        let position = request.boards.iter().position(|id| *id == board.id).expect("every board is named");
        let position = u32::try_from(position).unwrap_or(u32::MAX);
        if board.position != position {
            board.position = position;
            save(&engine, &mut board);
        }
    }
    ok(StatusCode::OK, json!({ "boards": engine.store.boards() }))
}

async fn rename(State(engine): Shared, Param(id): Param<String>, Body(request): Body<NameRequest>) -> Answer {
    let mut board = found(&engine, &id)?;
    board.name = board_name(&request.name)?;
    save(&engine, &mut board);
    board_answer(StatusCode::OK, &board)
}

async fn delete(State(engine): Shared, Param(id): Param<String>) -> Answer {
    found(&engine, &id)?;
    let mut freed = Vec::new();
    for mut agent in engine.store.agents() {
        if agent.board.as_deref() == Some(id.as_str()) {
            agent.board = None;
            agent.revision = engine.store.next_revision();
            agent.updated_at = crate::now();
            engine.store.put_agent(&agent);
            engine.events.agent(&agent);
            freed.push(agent.id);
        }
    }
    engine.store.remove_board(&id);
    engine.events.send(Event::BoardRemoved { id });
    ok(StatusCode::OK, json!({ "agents": freed }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LayoutRequest {
    layout: Value,
    layout_version: u32,
}

/// A canvas as the contract's `BoardLayout` says: `v: 1`, at most 200 cards each with its frame, at most 64 KB.
fn layout_valid(layout: &Value) -> bool {
    let Some(cards) = layout.get("cards").and_then(Value::as_array) else {
        return false;
    };
    let frame = |card: &Value| ["x", "y", "w", "h"].iter().all(|key| card.get(key).is_some_and(Value::is_number));
    let agent_card = |card: &Value| {
        card.get("kind").and_then(Value::as_str) == Some("agent")
            && card.get("agent").and_then(Value::as_str).is_some_and(ids::is_agent)
    };
    layout.get("v") == Some(&json!(1))
        && cards.len() <= MOST_CARDS
        && cards.iter().all(|card| frame(card) && agent_card(card))
        && layout.to_string().len() <= MOST_LAYOUT_BYTES
}

async fn save_layout(State(engine): Shared, Param(id): Param<String>, Body(request): Body<LayoutRequest>) -> Answer {
    let mut board = found(&engine, &id)?;
    if !layout_valid(&request.layout) {
        return Err(Refusal(StatusCode::BAD_REQUEST, "board_layout_invalid"));
    }
    if request.layout_version != board.layout_version {
        return Err(Refusal(StatusCode::CONFLICT, "board_layout_conflict"));
    }
    board.layout = request.layout;
    board.layout_version += 1;
    save(&engine, &mut board);
    board_answer(StatusCode::OK, &board)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct EdgesRequest {
    edges: Vec<BoardEdge>,
    edges_version: u32,
}

async fn save_edges(State(engine): Shared, Param(id): Param<String>, Body(request): Body<EdgesRequest>) -> Answer {
    let mut board = found(&engine, &id)?;
    let mut lines = HashSet::new();
    let well_formed = request.edges.len() <= MOST_EDGES
        && request.edges.iter().all(|edge| {
            let permissions: HashSet<_> = edge.may.iter().collect();
            edge.from != edge.to
                && !edge.may.is_empty()
                && permissions.len() == edge.may.len()
                && lines.insert((edge.from.clone(), edge.to.clone()))
        });
    if !well_formed {
        return Err(INVALID_REQUEST);
    }
    if request.edges_version != board.edges_version {
        return Err(Refusal(StatusCode::CONFLICT, "board_edges_conflict"));
    }
    let on_board: HashSet<String> = engine
        .store
        .agents()
        .into_iter()
        .filter(|agent| agent.board.as_deref() == Some(id.as_str()))
        .map(|agent| agent.id)
        .collect();
    if !request.edges.iter().all(|edge| on_board.contains(&edge.from) && on_board.contains(&edge.to)) {
        return Err(Refusal(StatusCode::BAD_REQUEST, "board_edge_agent_elsewhere"));
    }
    board.edges = request.edges;
    board.edges_version += 1;
    save(&engine, &mut board);
    board_answer(StatusCode::OK, &board)
}

async fn set_lead(State(engine): Shared, Param(id): Param<String>, Body(request): Body<Value>) -> Answer {
    let mut board = found(&engine, &id)?;
    let lead = match request.as_object().map(|body| (body.len(), body.get("agent"))) {
        Some((1, Some(Value::Null))) => None,
        Some((1, Some(Value::String(agent)))) if ids::is_agent(agent) => Some(agent.clone()),
        _ => return Err(INVALID_REQUEST),
    };
    if let Some(agent) = &lead {
        let agent = engine.store.agent(agent).ok_or(Refusal(StatusCode::NOT_FOUND, "agent_not_found"))?;
        if agent.board.as_deref() != Some(id.as_str()) {
            return Err(Refusal(StatusCode::BAD_REQUEST, "agent_elsewhere"));
        }
    }
    board.lead = lead;
    save(&engine, &mut board);
    board_answer(StatusCode::OK, &board)
}
