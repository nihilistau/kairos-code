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
        context,
        compact_at: 0.0,
        ..Config::default()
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

#[tokio::test]
async fn approvals_once_always_and_deny() {
    use kc_core::agent::Answer;
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![
        tool_call("shell", json!({"command": "echo one"}), 900, 0),
        tool_call("shell", json!({"command": "echo two"}), 950, 900),
        tool_call("shell", json!({"command": "echo two three"}), 1000, 950),
        tool_call("shell", json!({"command": "python x.py"}), 1050, 1000),
        answer("done", 1100, 1050),
    ])
    .await;
    let mut a = agent(url, dir.path(), Mode::Default, &[], RunLog::none());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    a.set_approver(tx);
    let asked = Arc::new(Mutex::new(Vec::new()));
    let asked2 = asked.clone();
    tokio::spawn(async move {
        let mut n = 0;
        while let Some(ap) = rx.recv().await {
            asked2.lock().unwrap().push(ap.summary.clone());
            let ans = match n {
                0 => Answer::Once,
                1 => Answer::Always(ap.suggestion.clone().unwrap()),
                _ => Answer::Deny(Some("not that".into())),
            };
            n += 1;
            ap.reply.send(ans).unwrap();
        }
    });
    let stop = a
        .run("Echo things.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    // "echo two three" was covered by the rule added for "echo two", so it wasn't asked.
    assert_eq!(
        *asked.lock().unwrap(),
        ["echo one", "echo two", "python x.py"]
    );
    let settings = std::fs::read_to_string(dir.path().join(".kc/settings.toml")).unwrap();
    assert!(settings.contains("Shell(echo two:*)"), "{settings}");
    let seen = seen.lock().unwrap();
    let results: Vec<String> = seen[4]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap().trim().to_owned())
        .collect();
    // PowerShell echoes each argument on its own line; bash on one. Either way all three ran.
    for (r, word) in results.iter().zip(["one", "two", "three"]) {
        assert!(r.contains(word) && r.contains("exit 0"), "{r}");
    }
    assert_eq!(results[3], "the user denied this call: not that");
    assert_eq!(a.totals.refused, 1);
}

#[tokio::test]
async fn steering_adds_a_user_turn_and_keeps_going() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![answer("first", 900, 0), answer("second", 950, 900)]).await;
    let mut a = agent(url, dir.path(), Mode::Default, &[], RunLog::none());
    let steer = a.steering();
    let mut steered = Vec::new();
    let stop = a
        .run(
            "Start.",
            &mut |e| match e {
                Event::TurnEnd { turn: 1, .. } => steer.lock().unwrap().push("Also this.".into()),
                Event::Steered(s) => steered.push(s),
                _ => {}
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert_eq!(steered, ["Also this."]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let last = seen[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        (last["role"].as_str(), last["content"].as_str()),
        (Some("user"), Some("Also this."))
    );
}

#[tokio::test]
async fn compaction_replaces_history_and_session_replays_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("KAIROS.md"), "Use tabs.").unwrap();
    let (url, seen) = serve(vec![
        tool_call("shell", json!({"command": "echo ok"}), 11_000, 0),
        answer("SUMMARY: ran echo.", 11_100, 11_000),
        answer("All done.", 600, 0),
    ])
    .await;
    let backend = Backend::OpenAi(OpenAiCompat {
        http: reqwest::Client::new(),
        base_url: url,
        model: "m".into(),
        dialect: Dialect::LlamaServer,
        key: None,
    });
    let mut settings = Settings::default();
    settings
        .add_flags(Some(Mode::Default), &["Shell(echo:*)".into()], &[], &[])
        .unwrap();
    let policy = Policy {
        settings,
        root: dir.path().to_path_buf(),
        bypass_allowed: false,
    };
    let cfg = Config {
        max_tokens: Some(1000),
        context: 20_000,
        compact_at: 0.5,
        instructions: kc_core::instructions::find(dir.path()),
        ..Config::default()
    };
    let mut a = Agent::new(
        backend,
        kc_tools::Ctx::new(dir.path()),
        policy,
        cfg,
        RunLog::none(),
    );
    assert!(
        a.messages[0]
            .content
            .contains("Project instructions (from KAIROS.md):\nUse tabs.")
    );
    let sessions = dir.path().join("sessions");
    let store = kc_core::session::SessionStore::create(&sessions, dir.path(), "test").unwrap();
    let path = store.path.clone();
    a.attach_session(store, true);
    let mut compacted = false;
    let stop = a
        .run(
            "Echo ok, then finish.",
            &mut |e| {
                if let Event::Compacted { .. } = e {
                    compacted = true
                }
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert!(compacted);
    assert_eq!(a.totals.compactions, 1);
    let seen = seen.lock().unwrap();
    // The summary request is the cached history plus one instruction, with the same tools.
    let sum_req = seen[1]["messages"].as_array().unwrap();
    let first = seen[0]["messages"].as_array().unwrap();
    assert_eq!(sum_req[..first.len()], first[..]);
    assert_eq!(sum_req.len(), first.len() + 3);
    assert!(
        sum_req.last().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("summary")
    );
    assert_eq!(seen[1]["tools"], seen[0]["tools"]);
    // After: system, summary + task, then the tail from the last assistant turn.
    let after = seen[2]["messages"].as_array().unwrap();
    assert_eq!(after[0], seen[0]["messages"][0]);
    let first_user = after[1]["content"].as_str().unwrap();
    assert!(first_user.contains("SUMMARY: ran echo."), "{first_user}");
    assert!(first_user.contains("Echo ok, then finish."), "{first_user}");
    assert_eq!(after[2]["role"], "assistant");
    assert_eq!(after[3]["role"], "tool");
    // The session file replays to what the agent holds now.
    let d = kc_core::session::load(&path).unwrap();
    assert_eq!(d.compactions, 1);
    assert_eq!(d.messages, a.messages);
}

#[tokio::test]
async fn plan_mode_turns_think() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![answer("plan", 900, 0), answer("did it", 950, 900)]).await;
    let mut a = agent(url, dir.path(), Mode::Plan, &[], RunLog::none());
    a.config_mut().plan_reasoning = Some(ReasoningControl {
        enabled: true,
        budget: Some(500),
    });
    a.run("Plan it.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    a.set_mode(Mode::AcceptEdits);
    a.run("Do it.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    let thinking = |i: usize| seen[i]["chat_template_kwargs"]["enable_thinking"].clone();
    assert_eq!(thinking(0), json!(true));
    assert_eq!(seen[0]["thinking_budget_tokens"], json!(500));
    assert_eq!(thinking(1), json!(false));
}

#[tokio::test]
async fn compaction_that_cannot_help_turns_itself_off() {
    let dir = tempfile::tempdir().unwrap();
    let huge = "x".repeat(30_000); // ~10k tokens: the "summary" alone is over the 10k threshold
    let (url, seen) = serve(vec![
        tool_call("shell", json!({"command": "echo ok"}), 11_000, 0),
        answer(&huge, 11_100, 11_000),
        tool_call("shell", json!({"command": "echo ok"}), 10_500, 1000),
        answer("done", 10_700, 10_500),
    ])
    .await;
    let mut a = agent_sized(
        url,
        dir.path(),
        Mode::Default,
        &["Shell(echo:*)"],
        RunLog::none(),
        20_000,
        1000,
    );
    a.config_mut().compact_at = 0.5;
    let mut warnings = Vec::new();
    let stop = a
        .run(
            "Go.",
            &mut |e| {
                if let Event::Warning(w) = e {
                    warnings.push(w)
                }
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert_eq!(a.totals.compactions, 1);
    assert_eq!(seen.lock().unwrap().len(), 4);
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("automatic compaction is off")),
        "{warnings:?}"
    );
}
