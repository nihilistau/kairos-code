//! The Kairos room's side of `kc serve`: its files, the desk endpoints, the pass-through to Kairos, and the
//! token in a cookie.

use axum::routing::{get, post};
use kc_server::desk::Desk;
use kc_server::http::{Room, router_with};
use kc_server::tasks::{Factory, Tasks};
use serde_json::{Value, json};
use std::sync::Arc;

async fn listen(app: axum::Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

fn no_tasks() -> Arc<Tasks> {
    let f: Factory = Arc::new(|_| Err("no agents in this test".into()));
    Tasks::new(f, 1, None)
}

/// A stand-in Kairos gateway: profiles, and a chat that answers as SSE.
async fn fake_kairos() -> String {
    let app = axum::Router::new()
        .route(
            "/v1/profiles",
            get(|| async { axum::Json(json!({"default_user": "knack"})) }),
        )
        .route(
            "/v1/worlds/{w}/chat",
            post(|body: String| async move {
                let said: Value = serde_json::from_str(&body).unwrap();
                (
                    [("content-type", "text/event-stream")],
                    format!(
                        "data: {}\n\ndata: {}\n\n",
                        json!({"event": "delta", "text": said["text"]}),
                        json!({"event": "done"})
                    ),
                )
            }),
        );
    listen(app).await
}

#[tokio::test]
async fn the_room_its_desk_and_kairos() {
    let d = tempfile::tempdir().unwrap();
    let ui = d.path().join("dist");
    std::fs::create_dir_all(ui.join("assets")).unwrap();
    std::fs::write(
        ui.join("index.html"),
        "<!doctype html><title>Kairos room</title>",
    )
    .unwrap();
    std::fs::write(ui.join("assets/app.js"), "console.log(1)").unwrap();
    let proj = d.path().join("proj");
    std::fs::create_dir_all(proj.join("milestones")).unwrap();
    std::fs::write(proj.join("milestones/M1-one.md"), "# M1 — One\n").unwrap();
    std::fs::create_dir_all(d.path().join("home/sessions")).unwrap();

    let room = Room {
        desk: Desk {
            projects: vec![("Proj".into(), proj)],
            kc_home: Some(d.path().join("home")),
        },
        kairos_url: Some(fake_kairos().await),
        ui_dir: Some(ui),
        ..Room::default()
    };
    let base = listen(router_with(no_tasks(), Some("s3cret".into()), room)).await;
    let c = reqwest::Client::new();

    // The room's files need no token; an unknown path gets the page.
    let r = c.get(format!("{base}/room/")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    let r = c
        .get(format!("{base}/room/assets/app.js"))
        .send()
        .await
        .unwrap();
    assert!(
        r.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/javascript")
    );
    assert!(
        r.headers()["cache-control"]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    let r = c.get(format!("{base}/room/plans")).send().await.unwrap();
    assert!(r.text().await.unwrap().contains("Kairos room"));
    let r = c
        .get(format!("{base}/room/..%2F..%2Fsecret"))
        .send()
        .await
        .unwrap();
    assert_ne!(r.status(), 500);

    // Everything else needs the token, as a bearer or a cookie.
    let r = c.get(format!("{base}/v1/desk/plans")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let plans: Value = c
        .get(format!("{base}/v1/desk/plans"))
        .header("cookie", "theme=dark; kc_token=s3cret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(plans["projects"][0]["name"], "Proj");
    assert_eq!(plans["projects"][0]["milestones"][0]["id"], "M1");
    let mail: Value = c
        .get(format!("{base}/v1/desk/mail"))
        .bearer_auth("s3cret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mail["teams"], json!([]));
    let gpu: Value = c
        .get(format!("{base}/v1/desk/gpu"))
        .bearer_auth("s3cret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(gpu["available"].is_boolean());

    // Kairos, passed through.
    let p: Value = c
        .get(format!("{base}/kairos/v1/profiles"))
        .bearer_auth("s3cret")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(p["default_user"], "knack");
    let r = c
        .post(format!("{base}/kairos/v1/worlds/shannon/chat"))
        .bearer_auth("s3cret")
        .header("content-type", "application/json")
        .body(json!({"user": "knack", "text": "hi"}).to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let body = r.text().await.unwrap();
    assert!(body.contains(r#""text":"hi""#), "{body}");
    assert!(body.contains(r#""event":"done""#));
}

#[tokio::test]
async fn without_kairos_or_a_build() {
    let base = listen(router_with(no_tasks(), None, Room::default())).await;
    let c = reqwest::Client::new();
    let r = c
        .get(format!("{base}/kairos/v1/profiles"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    let r = c.get(format!("{base}/room/")).send().await.unwrap();
    assert_eq!(r.status(), 404);
    let e: Value = r.json().await.unwrap();
    assert!(e["error"].as_str().unwrap().contains("npm run build"));
    // A gateway that isn't there is a 502 with a reason, not a hang.
    let room = Room {
        kairos_url: Some("http://127.0.0.1:9".into()),
        ..Room::default()
    };
    let base = listen(router_with(no_tasks(), None, room)).await;
    let r = c
        .get(format!("{base}/kairos/v1/profiles"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
}

/// The model settings: profiles added and removed in the user's folder, and GGUF files read from a folder.
#[tokio::test]
async fn model_settings_add_remove_and_find_files() {
    let d = tempfile::tempdir().unwrap();
    let models_dir = d.path().join("models/qwen");
    std::fs::create_dir_all(&models_dir).unwrap();
    // A GGUF header with an architecture, a name and a file type, and no tensors.
    let mut g = b"GGUF".to_vec();
    g.extend(3u32.to_le_bytes());
    g.extend(0u64.to_le_bytes());
    g.extend(3u64.to_le_bytes());
    for (k, v) in [
        ("general.architecture", "qwen4exp"),
        ("general.name", "Tiny"),
    ] {
        g.extend((k.len() as u64).to_le_bytes());
        g.extend(k.as_bytes());
        g.extend(8u32.to_le_bytes());
        g.extend((v.len() as u64).to_le_bytes());
        g.extend(v.as_bytes());
    }
    let k = "general.file_type";
    g.extend((k.len() as u64).to_le_bytes());
    g.extend(k.as_bytes());
    g.extend(4u32.to_le_bytes());
    g.extend(28u32.to_le_bytes());
    std::fs::write(models_dir.join("tiny-IQ2_S.gguf"), &g).unwrap();
    std::fs::write(models_dir.join("notes.txt"), "not a model").unwrap();

    let room = Room {
        models: kc_server::models::Models {
            default: "qwen4-35b-engine".into(),
            user_dir: Some(d.path().join("profiles")),
        },
        ..Room::default()
    };
    let base = listen(router_with(no_tasks(), None, room)).await;
    let c = reqwest::Client::new();

    let r = c
        .post(format!("{base}/v1/desk/models"))
        .json(&json!({"name": "tiny-local", "kind": "local", "model": "tiny", "base_url": "http://127.0.0.1:9"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let text = std::fs::read_to_string(d.path().join("profiles/tiny-local.toml")).unwrap();
    assert!(text.contains("model = \"tiny\""), "{text}");

    let r = c
        .post(format!("{base}/v1/desk/models"))
        .json(&json!({"name": "../escape", "kind": "local", "model": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);

    let v: Value = c
        .get(format!("{base}/v1/desk/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["default"], "qwen4-35b-engine");
    assert!(
        v["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "qwen4-35b-engine")
    );

    let v: Value = c
        .post(format!("{base}/v1/desk/models/files"))
        .json(&json!({"dirs": [d.path().join("models")]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let files = v["folders"][0]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{v}");
    assert_eq!(files[0]["quant"], "IQ2_S");
    assert_eq!(files[0]["name"], "Tiny");
    assert_eq!(files[0]["role"], "model");

    let r = c
        .delete(format!("{base}/v1/desk/models/tiny-local"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert!(!d.path().join("profiles/tiny-local.toml").exists());
    let r = c
        .delete(format!("{base}/v1/desk/models/qwen4-35b-engine"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
}
