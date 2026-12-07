//! The loop end to end against a scripted OpenAI-compatible server: tool calls run (or are refused),
//! results go back, history stays append-only, and the log records it all.

use kc_config::profile::Dialect;
use kc_config::settings::{Mode, Settings};
use kc_core::agent::{Agent, Config, Event, StopReason};
use kc_core::permissions::Policy;
use kc_core::runlog::RunLog;
use kc_providers::openai::OpenAiCompat;
use kc_providers::{Backend, ReasoningControl, Role};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

fn chunk(delta: Value, finish: Option<&str>) -> String {
    format!(
        "data: {}\n\n",
        json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    )
}

fn usage(prompt: u64, cached: u64) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": 10,
            "prompt_tokens_details": {"cached_tokens": cached}},
            "timings": {"cache_n": cached, "prompt_n": prompt - cached, "prompt_ms": 10.0,
                "prompt_per_second": 100.0, "predicted_n": 10, "predicted_ms": 100.0,
                "predicted_per_second": 100.0}})
    )
}

fn tool_call(name: &str, args: Value, prompt: u64, cached: u64) -> String {
    chunk(
        json!({"tool_calls": [{"index": 0, "id": format!("c-{name}"), "type": "function",
            "function": {"name": name, "arguments": args.to_string()}}]}),
        None,
    ) + &chunk(json!({}), Some("tool_calls"))
        + &usage(prompt, cached)
}

fn answer(text: &str, prompt: u64, cached: u64) -> String {
    chunk(json!({"content": text}), None) + &chunk(json!({}), Some("stop")) + &usage(prompt, cached)
}

async fn serve(bodies: Vec<String>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        for body in bodies {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 65536];
            let req = loop {
                let n = sock.read(&mut tmp).await.unwrap();
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some(h) = text.find("\r\n\r\n") {
                    let len: usize = text[..h]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap())
                        })
                        .unwrap_or(0);
                    if buf.len() >= h + 4 + len {
                        break String::from_utf8_lossy(&buf[h + 4..h + 4 + len]).to_string();
                    }
                }
            };
            seen2
                .lock()
                .unwrap()
                .push(serde_json::from_str(&req).unwrap());
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            let _ = sock.write_all(format!("{head}{body}").as_bytes()).await;
        }
    });
    (format!("http://{addr}"), seen)
}

fn agent(url: String, root: &std::path::Path, mode: Mode, allow: &[&str], log: RunLog) -> Agent {
    agent_sized(url, root, mode, allow, log, 32768, 1000)
}

fn agent_sized(
    url: String,
    root: &std::path::Path,
    mode: Mode,
    allow: &[&str],
    log: RunLog,
    context: u32,
    max_tokens: u32,
) -> Agent {
    let backend = Backend::OpenAi(OpenAiCompat {
        http: reqwest::Client::new(),
        base_url: url,
        model: "m".into(),
        dialect: Dialect::LlamaServer,
        key: None,
    });
    let mut settings = Settings::default();
    let allow: Vec<String> = allow.iter().map(|s| s.to_string()).collect();
    settings.add_flags(Some(mode), &allow, &[], &[]).unwrap();
    let policy = Policy {
        settings,
        root: root.to_path_buf(),
        bypass_allowed: false,
    };
    let cfg = Config {
        max_turns: 10,
        max_total_tokens: None,
        reasoning: ReasoningControl::default(),
        max_tokens: Some(max_tokens),
        temperature: None,
        top_p: None,
        top_k: None,
        min_p: None,
        context,
        keep_reasoning: false,
    };
    Agent::new(backend, kc_tools::Ctx::new(root), policy, cfg, log)
}

#[tokio::test]
async fn writes_a_file_then_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![
        tool_call(
            "write",
            json!({"path": "hello.txt", "content": "hi\n"}),
            900,
            0,
        ),
        tool_call("read", json!({"path": "hello.txt"}), 950, 900),
        answer("Done: wrote hello.txt.", 1000, 400), // cache drop on purpose
    ])
    .await;
    let log_path = dir.path().join("run.jsonl");
    let mut a = agent(
        url,
        dir.path(),
        Mode::AcceptEdits,
        &[],
        RunLog::to_file(&log_path).unwrap(),
    );
    let mut events = Vec::new();
    let stop = a
        .run(
            "Create hello.txt containing hi.",
            &mut |e| events.push(e),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
        "hi\n"
    );

    // History: system, user, (assistant call, tool result) x2, assistant answer.
    let roles: Vec<Role> = a.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [
            Role::System,
            Role::User,
            Role::Assistant,
            Role::Tool,
            Role::Assistant,
            Role::Tool,
            Role::Assistant
        ]
    );
    // Append-only: each request's messages start with the previous request's messages, unchanged.
    let seen = seen.lock().unwrap();
    for w in seen.windows(2) {
        let (a, b) = (
            w[0]["messages"].as_array().unwrap(),
            w[1]["messages"].as_array().unwrap(),
        );
        assert_eq!(&b[..a.len()], &a[..], "history was rewritten");
    }
    assert_eq!(a.totals.tool_calls, 2);
    assert_eq!(a.totals.cache_warnings, 1);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Warning(w) if w.contains("cache hit dropped")))
    );
    let log = std::fs::read_to_string(&log_path).unwrap();
    let kinds: Vec<String> = log
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(kinds.iter().filter(|k| *k == "permission").count(), 2);
    assert_eq!(kinds.last().unwrap(), "stop");
}

#[tokio::test]
async fn headless_refuses_what_would_ask() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![
        tool_call("shell", json!({"command": "python -m pytest -q"}), 900, 0),
        answer("I could not run the tests.", 950, 900),
    ])
    .await;
    let mut a = agent(url, dir.path(), Mode::Default, &[], RunLog::none());
    let stop = a
        .run("Run the tests.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert_eq!(a.totals.refused, 1);
    let seen = seen.lock().unwrap();
    let last = seen[1]["messages"].as_array().unwrap().last().unwrap();
    let text = last["content"].as_str().unwrap();
    assert!(
        text.starts_with("not permitted") && text.contains("Shell(python -m:*)"),
        "{text}"
    );
}

#[tokio::test]
async fn allowed_command_runs_and_max_turns_stops() {
    let dir = tempfile::tempdir().unwrap();
    let call = tool_call("shell", json!({"command": "echo ok"}), 900, 0);
    let (url, _) = serve(vec![call.clone(), call.clone(), call]).await;
    let mut a = agent(
        url,
        dir.path(),
        Mode::Default,
        &["Shell(echo:*)"],
        RunLog::none(),
    );
    a.cfg_max_turns(2);
    let mut outputs = Vec::new();
    let stop = a
        .run(
            "Say ok.",
            &mut |e| {
                if let Event::ToolEnd { preview, .. } = e {
                    outputs.push(preview)
                }
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(stop, StopReason::MaxTurns);
    assert_eq!(outputs.len(), 2);
    assert!(outputs[0].starts_with("ok"), "{outputs:?}");
}

#[tokio::test]
async fn output_gets_the_room_left_then_context_full_stops() {
    let dir = tempfile::tempdir().unwrap();
    let call = |p| tool_call("shell", json!({"command": "echo ok"}), p, 0);
    // 6000-token window, 5000 max output: after a 1500-token prompt about 4.5k is left, so the second
    // request's max_tokens is cut to fit; after a 2000-token prompt less than 4096 is left and the loop stops.
    let (url, seen) = serve(vec![call(1500), call(2000)]).await;
    let mut a = agent_sized(
        url,
        dir.path(),
        Mode::Default,
        &["Shell(echo:*)"],
        RunLog::none(),
        6000,
        5000,
    );
    let stop = a
        .run("Say ok.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::ContextFull);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0]["max_tokens"], 5000);
    let second = seen[1]["max_tokens"].as_u64().unwrap();
    assert!((4096..5000).contains(&second), "{second}");
}
