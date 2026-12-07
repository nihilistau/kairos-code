//! `kc serve`: the task API over HTTP, with events as server-sent events, plus MCP over HTTP at `/mcp`.
//!
//! | Method | Path | |
//! |---|---|---|
//! | GET | /health | `{"ok": true, "version": …}` |
//! | GET | /tasks | every task, newest first |
//! | POST | /tasks | start one: `{"prompt", "cwd"?, "profile"?, "max_turns"?}` |
//! | GET | /tasks/{id} | status, numbers, open questions, result |
//! | GET | /tasks/{id}/events?since=&wait=&limit= | events after `since`, waiting up to `wait` s |
//! | GET | /tasks/{id}/stream?since= | the same as SSE, until the task finishes |
//! | POST | /tasks/{id}/answer | `{"question_id", "answer", "note"?}` |
//! | POST | /tasks/{id}/cancel | |
//! | POST | /mcp | one MCP JSON-RPC message (streamable HTTP, JSON replies) |
//!
//! It listens on 127.0.0.1 unless told otherwise. With a token set, every request but `/health` needs
//! `Authorization: Bearer <token>`.

use crate::McpTasks;
use crate::tasks::{TaskSpec, Tasks};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
struct App {
    tasks: Arc<Tasks>,
    mcp: Arc<McpTasks>,
    token: Option<Arc<str>>,
}

pub fn router(tasks: Arc<Tasks>, token: Option<String>) -> Router {
    let app = App {
        mcp: Arc::new(McpTasks {
            tasks: tasks.clone(),
        }),
        tasks,
        token: token.map(Arc::from),
    };
    Router::new()
        .route("/tasks", get(list).post(start))
        .route("/tasks/{id}", get(status))
        .route("/tasks/{id}/events", get(events))
        .route("/tasks/{id}/stream", get(stream))
        .route("/tasks/{id}/answer", post(answer))
        .route("/tasks/{id}/cancel", post(cancel))
        .route("/mcp", post(mcp))
        .layer(middleware::from_fn_with_state(app.clone(), auth))
        .route("/health", get(health))
        .with_state(app)
}

/// Serves until the process stops.
pub async fn serve(
    tasks: Arc<Tasks>,
    addr: std::net::SocketAddr,
    token: Option<String>,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(tasks, token)).await
}

async fn auth(State(app): State<App>, headers: HeaderMap, req: Request, next: Next) -> Response {
    if let Some(t) = &app.token {
        let ok = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .is_some_and(|v| v == &**t);
        if !ok {
            return err(StatusCode::UNAUTHORIZED, "missing or wrong bearer token");
        }
    }
    next.run(req).await
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({"error": msg}))).into_response()
}

fn not_found(msg: String) -> Response {
    err(StatusCode::NOT_FOUND, &msg)
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true, "version": env!("CARGO_PKG_VERSION")}))
}

async fn list(State(app): State<App>) -> Json<Value> {
    Json(json!({"tasks": app.tasks.list()}))
}

async fn start(State(app): State<App>, Json(spec): Json<TaskSpec>) -> Response {
    match app.tasks.start(spec).await {
        Ok(t) => (StatusCode::CREATED, Json(t.info())).into_response(),
        Err(e) => err(StatusCode::BAD_REQUEST, &e),
    }
}

async fn status(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.tasks.get(&id) {
        Ok(t) => Json(t.info()).into_response(),
        Err(e) => not_found(e),
    }
}

#[derive(Deserialize)]
struct EventsQuery {
    #[serde(default)]
    since: u64,
    /// Seconds.
    #[serde(default)]
    wait: u64,
    limit: Option<usize>,
}

async fn events(
    State(app): State<App>,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
) -> Response {
    match app.tasks.get(&id) {
        Ok(t) => Json(
            t.events(
                q.since,
                q.limit.unwrap_or(200),
                Duration::from_secs(q.wait.min(120)),
            )
            .await,
        )
        .into_response(),
        Err(e) => not_found(e),
    }
}

async fn stream(
    State(app): State<App>,
    Path(id): Path<String>,
    Query(q): Query<EventsQuery>,
) -> Response {
    let task = match app.tasks.get(&id) {
        Ok(t) => t,
        Err(e) => return not_found(e),
    };
    let s =
        futures_util::stream::unfold((task, q.since, false), |(task, since, done)| async move {
            if done {
                return None;
            }
            let batch = task.events(since, 200, Duration::from_secs(15)).await;
            let next = batch["next"].as_u64().unwrap_or(since);
            let finished = batch["status"]
                .as_str()
                .is_some_and(|s| matches!(s, "done" | "failed" | "cancelled"))
                && !batch["more"].as_bool().unwrap_or(false);
            let items: Vec<Result<SseEvent, Infallible>> = batch["events"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| {
                    Ok(SseEvent::default()
                        .event(e["type"].as_str().unwrap_or("event"))
                        .id(e["seq"].to_string())
                        .data(e.to_string()))
                })
                .collect();
            Some((futures_util::stream::iter(items), (task, next, finished)))
        });
    use futures_util::StreamExt;
    Sse::new(s.flatten())
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(Deserialize)]
struct AnswerBody {
    question_id: u64,
    answer: String,
    note: Option<String>,
}

async fn answer(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(b): Json<AnswerBody>,
) -> Response {
    let t = match app.tasks.get(&id) {
        Ok(t) => t,
        Err(e) => return not_found(e),
    };
    match t.answer(b.question_id, &b.answer, b.note) {
        Ok(()) => Json(json!({"ok": true, "status": t.status()})).into_response(),
        Err(e) => err(StatusCode::CONFLICT, &e),
    }
}

async fn cancel(State(app): State<App>, Path(id): Path<String>) -> Response {
    match app.tasks.get(&id) {
        Ok(t) => {
            t.cancel();
            Json(json!({"ok": true})).into_response()
        }
        Err(e) => not_found(e),
    }
}

async fn mcp(State(app): State<App>, Json(msg): Json<Value>) -> Response {
    match kc_mcp::server::handle(app.mcp.as_ref(), &msg).await {
        Some(r) => Json(r).into_response(),
        // Notifications and responses get no body.
        None => StatusCode::ACCEPTED.into_response(),
    }
}
