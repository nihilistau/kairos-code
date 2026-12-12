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
//! | POST | /tasks/{id}/tell | `{"text"}`: more for a running task; it reads it before its next step |
//! | POST | /tasks/{id}/cancel | |
//! | POST | /mcp | one MCP JSON-RPC message (streamable HTTP, JSON replies) |
//! | GET | /v1/desk/plans, /v1/desk/mail, /v1/desk/gpu | what the Kairos room shows (see [`crate::desk`]) |
//! | GET | /v1/desk/sessions | projects with sessions on disk, and their newest sessions |
//! | GET | /v1/desk/sessions/{project}/{id}?limit= | one session's conversation as items |
//! | GET | /v1/desk/teams/{team}/agents/{agent}?limit= | what one agent of a team has been doing |
//! | GET | /v1/desk/models | every profile, the default, and whether each local server answers |
//! | POST | /v1/desk/models | add a profile: `{"name", "kind": "openrouter"\|"local", "model", "base_url"?, "context"?, "thinking"?, "vision"?, "note"?, "replace"?}` |
//! | GET | /v1/desk/git | each desk project's branch, changes, commits and open pull requests |
//! | DELETE | /v1/desk/models/{name} | remove one of the user's own profiles |
//! | GET | /v1/desk/models/openrouter | OpenRouter's models (cached for 10 minutes) |
//! | POST | /v1/desk/models/files | `{"dirs": [...]}`: the GGUF files in those folders and what their headers say |
//! | any | /kairos/… | passed through to the Kairos gateway, when one is set |
//! | GET | /room/… | the Kairos room (`ui/dist`), when it is built |
//!
//! It listens on 127.0.0.1 unless told otherwise. With a token set, every request but `/health` needs
//! `Authorization: Bearer <token>`, or the same token in a `kc_token` cookie (the room's pictures can't send a
//! header). The room's own files need no token: they hold none.

use crate::McpTasks;
use crate::desk::Desk;
use crate::models::{Models, NewProfile};
use crate::tasks::{TaskSpec, Tasks};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::Redirect;
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone)]
struct App {
    tasks: Arc<Tasks>,
    mcp: Arc<McpTasks>,
    token: Option<Arc<str>>,
    room: Arc<Room>,
    http: reqwest::Client,
    openrouter: Arc<tokio::sync::Mutex<Option<(std::time::Instant, Value)>>>,
}

/// The Kairos room's side of the server: what its walls read, where Kairos is, and where its files are.
#[derive(Clone, Debug, Default)]
pub struct Room {
    pub desk: Desk,
    /// The Kairos gateway that `/kairos/…` passes through to, such as `http://127.0.0.1:8830`.
    pub kairos_url: Option<String>,
    /// The built room (`ui/dist`).
    pub ui_dir: Option<PathBuf>,
    /// The model settings: the default profile and where new profiles go.
    pub models: Models,
}

pub fn router(tasks: Arc<Tasks>, token: Option<String>) -> Router {
    router_with(tasks, token, Room::default())
}

pub fn router_with(tasks: Arc<Tasks>, token: Option<String>, room: Room) -> Router {
    let app = App {
        mcp: Arc::new(McpTasks {
            tasks: tasks.clone(),
        }),
        tasks,
        token: token.map(Arc::from),
        room: Arc::new(room),
        http: reqwest::Client::new(),
        openrouter: Arc::default(),
    };
    Router::new()
        .route("/tasks", get(list).post(start))
        .route("/tasks/{id}", get(status))
        .route("/tasks/{id}/events", get(events))
        .route("/tasks/{id}/stream", get(stream))
        .route("/tasks/{id}/answer", post(answer))
        .route("/tasks/{id}/tell", post(tell))
        .route("/tasks/{id}/cancel", post(cancel))
        .route("/mcp", post(mcp))
        .route("/v1/desk/plans", get(desk_plans))
        .route("/v1/desk/mail", get(desk_mail))
        .route("/v1/desk/gpu", get(desk_gpu))
        .route("/v1/desk/git", get(desk_git))
        .route("/v1/desk/sessions", get(desk_sessions))
        .route("/v1/desk/sessions/{project}/{id}", get(desk_transcript))
        .route("/v1/desk/teams/{team}/agents/{agent}", get(desk_agent))
        .route("/v1/desk/models", get(models_list).post(models_add))
        .route("/v1/desk/models/openrouter", get(models_openrouter))
        .route("/v1/desk/models/files", post(models_files))
        .route("/v1/desk/models/{name}", delete(models_remove))
        .route("/kairos", any(kairos))
        .route("/kairos/{*rest}", any(kairos))
        .layer(middleware::from_fn_with_state(app.clone(), auth))
        .route("/health", get(health))
        .route("/", get(|| async { Redirect::temporary("/room/") }))
        .route("/room", get(|| async { Redirect::permanent("/room/") }))
        .route("/room/", get(room_file))
        .route("/room/{*rest}", get(room_file))
        .with_state(app)
}

/// Serves until the process stops.
pub async fn serve(
    tasks: Arc<Tasks>,
    addr: std::net::SocketAddr,
    token: Option<String>,
    room: Room,
) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router_with(tasks, token, room)).await
}

async fn auth(State(app): State<App>, headers: HeaderMap, req: Request, next: Next) -> Response {
    if let Some(t) = &app.token {
        let bearer = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let cookie = headers
            .get_all("cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .find_map(|c| c.trim().strip_prefix("kc_token="));
        let ok = bearer.or(cookie).is_some_and(|v| v == &**t);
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

#[derive(Deserialize)]
struct TellBody {
    text: String,
}

async fn tell(State(app): State<App>, Path(id): Path<String>, Json(b): Json<TellBody>) -> Response {
    let t = match app.tasks.get(&id) {
        Ok(t) => t,
        Err(e) => return not_found(e),
    };
    match t.tell(&b.text) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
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

async fn desk_plans(State(app): State<App>) -> Json<Value> {
    let room = app.room.clone();
    Json(
        tokio::task::spawn_blocking(move || room.desk.plans())
            .await
            .unwrap_or_default(),
    )
}

async fn desk_mail(State(app): State<App>) -> Json<Value> {
    let room = app.room.clone();
    Json(
        tokio::task::spawn_blocking(move || room.desk.mail())
            .await
            .unwrap_or_default(),
    )
}

async fn desk_sessions(State(app): State<App>) -> Json<Value> {
    let room = app.room.clone();
    Json(
        tokio::task::spawn_blocking(move || room.desk.sessions())
            .await
            .unwrap_or_default(),
    )
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
}

async fn desk_transcript(
    State(app): State<App>,
    Path((project, id)): Path<(String, String)>,
    Query(q): Query<LimitQuery>,
) -> Response {
    let room = app.room.clone();
    let limit = q.limit.unwrap_or(400).min(5000);
    match tokio::task::spawn_blocking(move || room.desk.transcript(&project, &id, limit)).await {
        Ok(Some(v)) => Json(v).into_response(),
        _ => not_found("no such session".into()),
    }
}

async fn desk_agent(
    State(app): State<App>,
    Path((team, agent)): Path<(String, String)>,
    Query(q): Query<LimitQuery>,
) -> Response {
    let room = app.room.clone();
    let limit = q.limit.unwrap_or(300).min(2000);
    match tokio::task::spawn_blocking(move || room.desk.agent_log(&team, &agent, limit)).await {
        Ok(Some(v)) => Json(v).into_response(),
        _ => not_found("no such agent log".into()),
    }
}

#[derive(Deserialize)]
struct GitQuery {
    prs: Option<bool>,
}

async fn desk_git(State(app): State<App>, Query(q): Query<GitQuery>) -> Json<Value> {
    let room = app.room.clone();
    Json(
        tokio::task::spawn_blocking(move || crate::repos::repos(&room.desk, q.prs.unwrap_or(true)))
            .await
            .unwrap_or_default(),
    )
}

async fn desk_gpu() -> Json<Value> {
    Json(
        tokio::task::spawn_blocking(crate::desk::gpu)
            .await
            .unwrap_or_default(),
    )
}

/// Every profile, with a probe of each local server (one probe per address).
async fn models_list(State(app): State<App>) -> Json<Value> {
    let room = app.room.clone();
    let mut v = tokio::task::spawn_blocking(move || room.models.list())
        .await
        .unwrap_or_default();
    let mut urls: Vec<String> = v["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["local"].as_bool() == Some(true))
        .filter_map(|p| p["base_url"].as_str().map(str::to_owned))
        .collect();
    urls.sort();
    urls.dedup();
    let probes =
        futures_util::future::join_all(urls.iter().map(|u| crate::models::probe(&app.http, u)))
            .await;
    if let Some(rows) = v["profiles"].as_array_mut() {
        for row in rows {
            if let Some(i) = row["base_url"]
                .as_str()
                .and_then(|u| urls.iter().position(|x| x == u))
            {
                row["server"] = probes[i].clone();
            }
        }
    }
    Json(v)
}

async fn models_add(State(app): State<App>, Json(req): Json<NewProfile>) -> Response {
    let room = app.room.clone();
    match tokio::task::spawn_blocking(move || room.models.add(&req)).await {
        Ok(Ok(v)) => (StatusCode::CREATED, Json(v)).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, &e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn models_remove(State(app): State<App>, Path(name): Path<String>) -> Response {
    let room = app.room.clone();
    match tokio::task::spawn_blocking(move || room.models.remove(&name)).await {
        Ok(Ok(())) => Json(json!({"ok": true})).into_response(),
        Ok(Err(e)) => err(StatusCode::BAD_REQUEST, &e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

/// OpenRouter's catalogue needs no key. Kept for ten minutes so opening the picker twice costs nothing.
async fn models_openrouter(State(app): State<App>) -> Response {
    let mut cache = app.openrouter.lock().await;
    if let Some((at, v)) = cache.as_ref()
        && at.elapsed() < Duration::from_secs(600)
    {
        return Json(v.clone()).into_response();
    }
    let url = std::env::var("KC_OPENROUTER_MODELS_URL")
        .unwrap_or_else(|_| "https://openrouter.ai/api/v1/models".into());
    let got = async {
        let r = app
            .http
            .get(&url)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !r.status().is_success() {
            return Err(format!("{} from {url}", r.status()));
        }
        let bytes = r.bytes().await.map_err(|e| e.to_string())?;
        serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())
    }
    .await;
    match got {
        Ok(raw) => {
            let v = crate::models::openrouter_catalog(&raw);
            *cache = Some((std::time::Instant::now(), v.clone()));
            Json(v).into_response()
        }
        Err(e) => err(
            StatusCode::BAD_GATEWAY,
            &format!("OpenRouter's model list didn't load: {e}"),
        ),
    }
}

#[derive(Deserialize)]
struct FilesBody {
    dirs: Vec<PathBuf>,
}

async fn models_files(Json(b): Json<FilesBody>) -> Json<Value> {
    let dirs: Vec<PathBuf> = b.dirs.into_iter().take(16).collect();
    Json(
        tokio::task::spawn_blocking(move || crate::models::scan(&dirs))
            .await
            .unwrap_or_default(),
    )
}

/// Passes a request through to the Kairos gateway and streams its answer back (chat replies are SSE).
async fn kairos(State(app): State<App>, req: Request) -> Response {
    let Some(base) = app.room.kairos_url.as_deref() else {
        return err(
            StatusCode::NOT_FOUND,
            "no Kairos gateway set (kc serve --kairos <url>)",
        );
    };
    let path = req.uri().path().strip_prefix("/kairos").unwrap_or("");
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let url = format!("{}{path}{query}", base.trim_end_matches('/'));
    let method = req.method().clone();
    let ctype = req.headers().get("content-type").cloned();
    let body = match axum::body::to_bytes(req.into_body(), 64 << 20).await {
        Ok(b) => b,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e.to_string()),
    };
    let mut out = app.http.request(method, &url).body(body);
    if let Some(c) = ctype {
        out = out.header("content-type", c);
    }
    let r = match out.send().await {
        Ok(r) => r,
        Err(e) => {
            return err(
                StatusCode::BAD_GATEWAY,
                &format!("Kairos isn't answering at {base}: {e}"),
            );
        }
    };
    let mut resp = Response::builder().status(r.status().as_u16());
    for h in ["content-type", "cache-control", "content-disposition"] {
        if let Some(v) = r.headers().get(h) {
            resp = resp.header(h, v.clone());
        }
    }
    resp.body(axum::body::Body::from_stream(r.bytes_stream()))
        .unwrap_or_else(|e| err(StatusCode::BAD_GATEWAY, &e.to_string()))
}

/// The room's built files. Paths that leave the folder aren't served; unknown ones get `index.html`.
async fn room_file(State(app): State<App>, rest: Option<Path<String>>) -> Response {
    let Some(dir) = app.room.ui_dir.as_deref() else {
        return err(
            StatusCode::NOT_FOUND,
            "the room isn't built: run `npm install` and `npm run build` in ui/, or pass kc serve --ui <dir>",
        );
    };
    let rest = rest.map(|Path(p)| p).unwrap_or_default();
    let clean: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    if clean
        .iter()
        .any(|s| *s == ".." || s.contains('\\') || s.contains(':'))
    {
        return not_found("no such file".into());
    }
    let mut file = clean.iter().fold(dir.to_path_buf(), |p, s| p.join(s));
    if !file.is_file() {
        file = dir.join("index.html");
    }
    match tokio::fs::read(&file).await {
        Ok(bytes) => {
            let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
            let ctype = match ext {
                "html" => "text/html; charset=utf-8",
                "js" | "mjs" => "text/javascript; charset=utf-8",
                "css" => "text/css; charset=utf-8",
                "json" => "application/json",
                "svg" => "image/svg+xml",
                "png" => "image/png",
                "jpg" | "jpeg" => "image/jpeg",
                "webp" => "image/webp",
                "woff2" => "font/woff2",
                "woff" => "font/woff",
                "ico" => "image/x-icon",
                _ => "application/octet-stream",
            };
            // Vite fingerprints everything under assets/; the page itself must stay fresh.
            let cache = if clean.first() == Some(&"assets") {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            ([("content-type", ctype), ("cache-control", cache)], bytes).into_response()
        }
        Err(_) => err(
            StatusCode::NOT_FOUND,
            &format!("the room isn't built in {}", dir.display()),
        ),
    }
}
