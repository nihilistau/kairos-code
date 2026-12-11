mod common;

use common::{answer, serve, tool_call};
use kc_config::profile::Profile;
use kc_config::settings::{Mode, Settings};
use kc_core::agent::{Agent, Config};
use kc_core::permissions::Policy;
use kc_core::runlog::RunLog;
use kc_providers::Backend;
use kc_server::McpTasks;
use kc_server::tasks::{Built, Factory, Tasks};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn profile(url: &str) -> Profile {
    Profile::from_toml(
        &format!(
            "name = \"mock\"\nbackend = \"openai-compat\"\nbase_url = \"{url}\"\nmodel = \"m\"\n\
             dialect = \"llama-server\"\ncontext = 32768\n[sampler]\nmax_tokens = 1000\n"
        ),
        std::path::Path::new("mock.toml"),
    )
    .unwrap()
}

/// Agents in default mode (edits ask) against the scripted model at `url`.
fn factory(url: String, root: PathBuf) -> Factory {
    Arc::new(move |spec| {
        let p = profile(&url);
        let mut settings = Settings::default();
        settings
            .add_flags(Some(Mode::Default), &[], &[], &[])
            .unwrap();
        let policy = Policy {
            settings,
            root: root.clone(),
            bypass_allowed: false,
        };
        let mut cfg = Config::from_profile(&p);
        cfg.compact_at = 0.0;
        cfg.max_turns = spec.max_turns.unwrap_or(10);
        let agent = Agent::new(
            Backend::from_profile(&p).map_err(|e| e.to_string())?,
            kc_tools::Ctx::new(&root),
            policy,
            cfg,
            RunLog::none(),
        );
        Ok(Built {
            agent,
            profile: p.name,
            root: root.clone(),
        })
    })
}

async fn http(tasks: Arc<Tasks>, token: Option<String>) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(l, kc_server::http::router(tasks, token))
            .await
            .unwrap();
    });
    format!("http://{addr}")
}

/// Reads events until one of type `kind` turns up; returns it and the next `since`.
async fn wait_for(
    c: &reqwest::Client,
    base: &str,
    id: &str,
    mut since: u64,
    kind: &str,
) -> (Value, u64) {
    for _ in 0..50 {
        let r: Value = c
            .get(format!("{base}/tasks/{id}/events?since={since}&wait=5"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        for e in r["events"].as_array().unwrap() {
            if e["type"] == kind {
                return (e.clone(), e["seq"].as_u64().unwrap());
            }
        }
        since = r["next"].as_u64().unwrap();
    }
    panic!("no {kind} event");
}

#[tokio::test]
async fn a_task_asks_and_finishes_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![
        tool_call("write", json!({"path": "a.txt", "content": "hi\n"}), 500, 0),
        tool_call("ask_user", json!({"question": "Which name?"}), 600, 500),
        answer("Done: Ada.", 700, 600),
    ])
    .await;
    let tasks = Tasks::new(
        factory(url, dir.path().to_path_buf()),
        1,
        Some(dir.path().join("log")),
    );
    let base = http(tasks, None).await;
    let c = reqwest::Client::new();

    let health: Value = c
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);

    let r = c
        .post(format!("{base}/tasks"))
        .json(&json!({"prompt": "Write a.txt and ask me for a name."}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let info: Value = r.json().await.unwrap();
    let id = info["id"].as_str().unwrap().to_owned();
    assert_eq!(info["profile"], "mock");

    // The edit needs permission.
    let (q, since) = wait_for(&c, &base, &id, 0, "question").await;
    assert_eq!(q["kind"], "permission");
    assert_eq!(q["tool"], "write");
    let st: Value = c
        .get(format!("{base}/tasks/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st["status"], "waiting");
    assert_eq!(st["questions"].as_array().unwrap().len(), 1);
    let bad = c
        .post(format!("{base}/tasks/{id}/answer"))
        .json(&json!({"question_id": q["question_id"], "answer": "maybe"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        bad.status(),
        409,
        "an unclear answer leaves the question open"
    );
    // Something more for the agent while it works: it reads it before its next request.
    let told = c
        .post(format!("{base}/tasks/{id}/tell"))
        .json(&json!({"text": "Also keep it short."}))
        .send()
        .await
        .unwrap();
    assert_eq!(told.status(), 200);
    let ok = c
        .post(format!("{base}/tasks/{id}/answer"))
        .json(&json!({"question_id": q["question_id"], "answer": "allow"}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);

    // Then the agent's own question.
    let (q, since) = wait_for(&c, &base, &id, since, "question").await;
    assert_eq!(q["kind"], "question");
    assert_eq!(q["text"], "Which name?");
    c.post(format!("{base}/tasks/{id}/answer"))
        .json(&json!({"question_id": q["question_id"], "answer": "Ada"}))
        .send()
        .await
        .unwrap();

    let (fin, _) = wait_for(&c, &base, &id, since, "finished").await;
    assert_eq!(fin["status"], "done");
    assert_eq!(fin["result"], "Done: Ada.");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "hi\n"
    );
    {
        let seen = seen.lock().unwrap();
        let last = seen[2]["messages"].as_array().unwrap().last().unwrap();
        assert_eq!(last["content"], "The user answered: Ada");
        assert!(
            seen[2]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["content"]
                    .as_str()
                    .is_some_and(|t| t.contains("Also keep it short."))),
            "what was told reached the model"
        );
    }
    let late = c
        .post(format!("{base}/tasks/{id}/tell"))
        .json(&json!({"text": "One more thing."}))
        .send()
        .await
        .unwrap();
    assert_eq!(late.status(), 409, "a finished task takes no more");

    // Prefix ids work; the event log is on disk.
    let st: Value = c
        .get(format!("{base}/tasks/{}", &id[..id.len() - 1]))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st["status"], "done");
    assert_eq!(st["turns"], 3);
    let log = std::fs::read_to_string(dir.path().join("log").join(format!("{id}.jsonl"))).unwrap();
    assert!(log.lines().count() >= 8, "{log}");

    // The stream replays everything and ends.
    let body = c
        .get(format!("{base}/tasks/{id}/stream"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("event: created") && body.contains("event: finished"),
        "{body}"
    );
}

#[tokio::test]
async fn mcp_starts_and_cancels_a_task() {
    let dir = tempfile::tempdir().unwrap();
    let (url, _) = serve(vec![tool_call(
        "write",
        json!({"path": "b.txt", "content": "x"}),
        500,
        0,
    )])
    .await;
    let tasks = Tasks::new(factory(url, dir.path().to_path_buf()), 1, None);
    let h = McpTasks {
        tasks: tasks.clone(),
    };
    let call = |name: &str, args: Value| {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
               "params": {"name": name, "arguments": args}})
    };
    let r = kc_mcp::server::handle(&h, &call("start_task", json!({"prompt": "Write b.txt."})))
        .await
        .unwrap();
    let id = r["result"]["structuredContent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Wait for the permission question, then cancel instead of answering.
    let mut since = 0;
    let mut asked = false;
    for _ in 0..20 {
        let r = kc_mcp::server::handle(
            &h,
            &call(
                "task_events",
                json!({"task_id": id, "since": since, "wait_s": 5}),
            ),
        )
        .await
        .unwrap();
        let ev = &r["result"]["structuredContent"];
        since = ev["next"].as_u64().unwrap();
        if ev["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "question")
        {
            asked = true;
            break;
        }
    }
    assert!(asked);
    kc_mcp::server::handle(&h, &call("cancel_task", json!({"task_id": id})))
        .await
        .unwrap();
    let t = tasks.get(&id).unwrap();
    let r = t.events(since, 50, Duration::from_secs(10)).await;
    let mut status = r["status"].clone();
    for _ in 0..20 {
        if status == "cancelled" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        status = json!(t.status());
    }
    assert_eq!(status, "cancelled");
    assert!(!dir.path().join("b.txt").exists());
    let r = kc_mcp::server::handle(&h, &call("task_status", json!({"task_id": "nope"})))
        .await
        .unwrap();
    assert_eq!(r["result"]["isError"], true);

    // Over HTTP, with a token.
    let base = http(tasks, Some("s3cret".into())).await;
    let c = reqwest::Client::new();
    assert_eq!(
        c.get(format!("{base}/tasks"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        c.get(format!("{base}/health"))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let r: Value = c
        .post(format!("{base}/mcp"))
        .bearer_auth("s3cret")
        .json(&json!({"jsonrpc": "2.0", "id": 9, "method": "tools/list"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names: Vec<&str> = r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "start_task",
            "task_status",
            "task_events",
            "answer_question",
            "cancel_task",
            "list_tasks"
        ]
    );
}
