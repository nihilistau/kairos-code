//! The real `kc mcp` binary, driven by kc-mcp's client: both halves of the protocol, and a task run end to
//! end against a scripted model.

mod common;

use common::{answer, serve, tool_call};
use kc_mcp::Client;
use kc_mcp::config::{ServerConfig, Transport};
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn kc_mcp_runs_a_task_for_an_mcp_client() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let proj = dir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let (url, _) = serve(vec![
        tool_call(
            "write",
            json!({"path": "out.txt", "content": "made by a task\n"}),
            400,
            0,
        ),
        answer("Wrote out.txt.", 500, 400),
    ])
    .await;
    let profile = dir.path().join("mock.toml");
    std::fs::write(
        &profile,
        format!(
            "name = \"mock\"\nbackend = \"openai-compat\"\nbase_url = \"{url}\"\nmodel = \"m\"\n\
             dialect = \"llama-server\"\ncontext = 32768\n[sampler]\nmax_tokens = 1000\n"
        ),
    )
    .unwrap();
    let cfg = ServerConfig {
        name: "kc".into(),
        transport: Transport::Stdio {
            command: env!("CARGO_BIN_EXE_kc").into(),
            args: vec![
                "mcp".into(),
                "-P".into(),
                profile.display().to_string(),
                "--mode".into(),
                "accept-edits".into(),
                "--no-mcp".into(),
            ],
            env: vec![("KC_HOME".into(), home.display().to_string())],
            cwd: None,
        },
        timeout: Duration::from_secs(60),
    };
    let proj2 = proj.clone();
    let (tools, result, status) = tokio::task::spawn_blocking(move || {
        let c = Client::connect(&cfg).unwrap();
        assert_eq!(c.server_info["name"], "kairos-code");
        assert!(c.instructions.as_deref().unwrap().contains("start_task"));
        let tools: Vec<String> = c
            .list_tools()
            .unwrap()
            .into_iter()
            .map(|t| t.name)
            .collect();
        let started: Value = serde_json::from_str(
            &c.call_tool(
                "start_task",
                &json!({"prompt": "Write out.txt.", "cwd": proj2.display().to_string()}),
            )
            .unwrap(),
        )
        .unwrap();
        let id = started["id"].as_str().unwrap().to_owned();
        let mut since = 0;
        let mut result = Value::Null;
        for _ in 0..30 {
            let ev: Value = serde_json::from_str(
                &c.call_tool(
                    "task_events",
                    &json!({"task_id": id, "since": since, "wait_s": 5}),
                )
                .unwrap(),
            )
            .unwrap();
            since = ev["next"].as_u64().unwrap();
            if let Some(f) = ev["events"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["type"] == "finished")
            {
                result = f.clone();
                break;
            }
        }
        let status: Value =
            serde_json::from_str(&c.call_tool("task_status", &json!({"task_id": id})).unwrap())
                .unwrap();
        (tools, result, status)
    })
    .await
    .unwrap();
    assert_eq!(
        tools,
        [
            "start_task",
            "task_status",
            "task_events",
            "answer_question",
            "cancel_task",
            "list_tasks"
        ]
    );
    assert_eq!(result["status"], "done", "{result}");
    assert_eq!(result["result"], "Wrote out.txt.");
    assert_eq!(status["turns"], 2);
    assert_eq!(
        std::fs::read_to_string(proj.join("out.txt")).unwrap(),
        "made by a task\n"
    );
    // The task was saved as a session and its events logged.
    assert!(home.join("tasks").read_dir().unwrap().count() == 1);
}
