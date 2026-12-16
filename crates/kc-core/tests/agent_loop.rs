//! The loop end to end against a scripted OpenAI-compatible server: tool calls run (or are refused),
//! results go back, history stays append-only, and the log records it all.

mod common;

use common::{answer, chunk, serve, tool_call};
use kc_config::profile::Dialect;
use kc_config::settings::{Mode, Settings};
use kc_core::agent::{Agent, Config, Event, StopReason};
use kc_core::permissions::Policy;
use kc_core::runlog::RunLog;
use kc_providers::openai::OpenAiCompat;
use kc_providers::{Backend, ReasoningControl, Role};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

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

fn with_reasoning(why: &str, call: String) -> String {
    chunk(json!({"reasoning_content": why}), None) + &call
}

#[tokio::test]
async fn kept_reasoning_stays_in_history_across_turns() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "two\n").unwrap();
    let read = |path: &str, why: &str, prompt: u64, cached: u64| {
        with_reasoning(
            why,
            tool_call("read", json!({"path": path}), prompt, cached),
        )
    };
    let (url, seen) = serve(vec![
        read("a.txt", "look at a", 900, 0),
        read("b.txt", "look at b", 1000, 900),
        with_reasoning("finished", answer("Done.", 1100, 1000)),
    ])
    .await;
    let mut a = agent(url, dir.path(), Mode::Default, &[], RunLog::none());
    a.config_mut().reasoning = ReasoningControl {
        enabled: true,
        budget: Some(64),
    };
    a.config_mut().keep_reasoning = true;
    let stop = a
        .run("Read both files.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    let seen = seen.lock().unwrap();
    assert!(seen.len() >= 3, "{}", seen.len());
    for w in seen.windows(2) {
        let (prev, next) = (
            w[0]["messages"].as_array().unwrap(),
            w[1]["messages"].as_array().unwrap(),
        );
        assert_eq!(&next[..prev.len()], prev, "history was rewritten");
    }
    assert_eq!(
        seen[0]["chat_template_kwargs"]["enable_thinking"],
        json!(true)
    );
    let asst = |req: usize, n: usize| {
        seen[req]["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant")
            .nth(n)
            .unwrap()
            .clone()
    };
    assert_eq!(asst(1, 0)["reasoning_content"], "look at a");
    assert_eq!(asst(2, 0)["reasoning_content"], "look at a");
    assert_eq!(asst(2, 1)["reasoning_content"], "look at b");
}

#[tokio::test]
async fn compaction_keeps_the_newest_kept_reasoning_only() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "two\n").unwrap();
    let read = |path: &str, why: &str, prompt: u64, cached: u64| {
        with_reasoning(
            why,
            tool_call("read", json!({"path": path}), prompt, cached),
        )
    };
    let (url, seen) = serve(vec![
        read("a.txt", "look first", 400, 0),
        read("b.txt", "look again", 15_000, 400),
        answer("SUMMARY: read both files.", 15_100, 15_000),
        answer("Done.", 800, 0),
    ])
    .await;
    let mut a = agent_sized(
        url,
        dir.path(),
        Mode::Default,
        &[],
        RunLog::none(),
        20_000,
        1000,
    );
    a.config_mut().compact_at = 0.5;
    a.config_mut().reasoning = ReasoningControl {
        enabled: true,
        budget: Some(32),
    };
    a.config_mut().keep_reasoning = true;
    let mut compacted = false;
    let stop = a
        .run(
            "Read both files.",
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
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.len(),
        4,
        "expected the two reads, the summary, then the answer"
    );
    // Up to the summary request the history is still append-only, reasoning included.
    for w in seen[..3].windows(2) {
        let (prev, next) = (
            w[0]["messages"].as_array().unwrap(),
            w[1]["messages"].as_array().unwrap(),
        );
        assert_eq!(
            &next[..prev.len()],
            prev,
            "history was rewritten before compaction"
        );
    }
    let summary = seen[2]["messages"].as_array().unwrap();
    let reasoned: Vec<_> = summary
        .iter()
        .filter(|m| m["role"] == "assistant")
        .map(|m| m["reasoning_content"].as_str().unwrap())
        .collect();
    assert_eq!(reasoned, ["look first", "look again"]);
    let after = seen[3]["messages"].as_array().unwrap();
    let kept: Vec<_> = after
        .iter()
        .filter(|m| m["role"] == "assistant")
        .map(|m| m.get("reasoning_content").and_then(Value::as_str))
        .collect();
    assert_eq!(kept, [None, Some("look again")]);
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

#[tokio::test]
async fn an_empty_turn_is_not_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let empty = || chunk(json!({"reasoning_content": "thinking..."}), None) + &answer("", 900, 0);
    let (url, seen) = serve(vec![empty(), empty(), empty(), answer("Done.", 950, 900)]).await;
    let mut a = agent(url, dir.path(), Mode::Default, &[], RunLog::none());
    let stop = a
        .run("Do it.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    // Two nudges, then the third empty turn is taken as the end.
    assert_eq!(stop, StopReason::Done);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    let last = seen[1]["messages"].as_array().unwrap().last().unwrap();
    assert!(
        last["content"]
            .as_str()
            .unwrap()
            .starts_with("Your last turn ended")
    );
}

#[tokio::test]
async fn a_repeated_call_with_the_same_result_is_pointed_out() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    let read = || tool_call("read", json!({"path": "a.txt"}), 900, 0);
    let (url, seen) = serve(vec![
        read(),
        read(),
        tool_call(
            "edit",
            json!({"path": "a.txt", "old_string": "one", "new_string": "two"}),
            900,
            0,
        ),
        read(),
        answer("Done.", 950, 900),
    ])
    .await;
    let mut a = agent(url, dir.path(), Mode::AcceptEdits, &[], RunLog::none());
    a.run("Go.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    let last = |i: usize| -> String {
        seen[i]["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(!last(1).contains("exact call"));
    assert!(last(2).contains("exact call 2 times"), "{}", last(2));
    // After the edit the file reads differently: no note.
    assert!(last(4).contains("two") && !last(4).contains("exact call"));
    assert_eq!(a.totals.repeats, 1);
}

#[tokio::test]
async fn knowledge_set_after_the_agent_is_made_reaches_the_system_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![answer("Done.", 950, 900)]).await;
    let mut a = agent(url, dir.path(), Mode::Default, &[], RunLog::none());
    a.cfg_knowledge(Some(
        "Skills. Before you start:\n- py: Python builds".into(),
    ));
    a.run("Go.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    let system = seen[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("- py: Python builds"), "{system}");
}

#[tokio::test]
async fn the_meter_ends_each_turn_and_leaves_the_prefix_alone() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "two\n").unwrap();
    let read = |p: &str| tool_call("read", json!({"path": p}), 900, 0);
    let (url, seen) = serve(vec![
        read("a.txt"),
        read("b.txt"),
        answer("Done.", 950, 900),
    ])
    .await;
    let mut a = agent(url, dir.path(), Mode::Default, &[], RunLog::none());
    a.cfg_meter(true);
    a.run("Go.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    let msgs = |i: usize| seen[i]["messages"].as_array().unwrap().clone();
    let last = |i: usize| {
        msgs(i).last().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(
        last(1).contains("\n[turn 1 of 10 | context "),
        "{}",
        last(1)
    );
    assert!(
        last(2).contains("\n[turn 2 of 10 | context "),
        "{}",
        last(2)
    );
    // Earlier messages are sent again unchanged: the line is only ever appended.
    let (two, three) = (msgs(1), msgs(2));
    assert_eq!(two[..], three[..two.len()]);
}

#[tokio::test]
async fn a_command_that_timed_out_twice_is_not_run_a_third_time() {
    let dir = tempfile::tempdir().unwrap();
    let (cmd, rule) = if cfg!(windows) {
        ("Start-Sleep 20", "Shell(Start-Sleep:*)")
    } else {
        ("sleep 20", "Shell(sleep:*)")
    };
    // The same command with a longer timeout each time, as a worker did for 16 minutes in a T4 run.
    let slow = |t: u64| tool_call("shell", json!({"command": cmd, "timeout_s": t}), 900, 0);
    let (url, seen) = serve(vec![slow(1), slow(2), slow(3), answer("Open.", 950, 900)]).await;
    let mut a = agent(url, dir.path(), Mode::Default, &[rule], RunLog::none());
    let t0 = std::time::Instant::now();
    a.run("Go.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    let last = |i: usize| -> String {
        seen[i]["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(last(1).contains("killed after 1s") && !last(1).contains("will not be run again"));
    assert!(last(2).contains("timeout 2 times"), "{}", last(2));
    assert!(last(3).starts_with("not run:"), "{}", last(3));
    assert!(t0.elapsed().as_secs() < 15, "the third call ran");
    assert_eq!(a.totals.repeats, 2);
}

/// Runs seven shell calls and an answer on an 8-turn budget and returns, per request, the user notes after the task.
async fn notes_per_request(nudge_at: f32) -> Vec<Vec<String>> {
    let dir = tempfile::tempdir().unwrap();
    let call = tool_call("shell", json!({"command": "echo ok"}), 900, 0);
    let mut script = vec![call; 7];
    script.push(answer("done", 950, 900));
    let (url, seen) = serve(script).await;
    let mut a = agent(
        url,
        dir.path(),
        Mode::Default,
        &["Shell(echo:*)"],
        RunLog::none(),
    );
    a.cfg_max_turns(8);
    a.cfg_turn_nudge_at(nudge_at);
    let stop = a
        .run("Say ok.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    let seen = seen.lock().unwrap();
    seen.iter()
        .map(|req| {
            req["messages"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["role"] == "user" && m["content"] != "Say ok.")
                .map(|m| m["content"].as_str().unwrap().to_owned())
                .collect()
        })
        .collect()
}

#[tokio::test]
async fn the_turn_nudge_goes_out_once_after_its_turn() {
    let notes = notes_per_request(0.75).await;
    assert_eq!(notes.len(), 8);
    // turn 6 of 8 is the last before the note; request 7 is the first to carry it
    assert!(notes[..6].iter().all(Vec::is_empty), "{notes:?}");
    for n in &notes[6..] {
        assert_eq!(n.len(), 1, "{notes:?}");
        assert!(n[0].starts_with("2 of your 8 turns are left."), "{n:?}");
    }
}

#[tokio::test]
async fn no_turn_nudge_when_off() {
    let notes = notes_per_request(0.0).await;
    assert!(notes.iter().all(Vec::is_empty), "{notes:?}");
}

#[tokio::test]
async fn going_in_a_circle_is_pointed_out() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    let edit = |from: &str, to: &str| {
        tool_call(
            "edit",
            json!({"path": "a.txt", "old_string": from, "new_string": to}),
            900,
            0,
        )
    };
    let (url, seen) = serve(vec![
        edit("one", "two"),
        edit("two", "one"),
        edit("one", "two"),
        edit("two", "one"),
        answer("Done.", 950, 900),
    ])
    .await;
    let mut a = agent(url, dir.path(), Mode::AcceptEdits, &[], RunLog::none());
    a.run("Go.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    let last = |i: usize| -> String {
        seen[i]["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(!last(3).contains("circle"), "{}", last(3));
    assert!(last(4).contains("last 2 tool calls"), "{}", last(4));
}

#[tokio::test]
async fn writes_outside_the_scope_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (url, seen) = serve(vec![
        tool_call("write", json!({"path": "a.txt", "content": "x\n"}), 900, 0),
        tool_call(
            "write",
            json!({"path": ".kc/plan.md", "content": "- a\n"}),
            900,
            0,
        ),
        tool_call(
            "write",
            json!({"path": ".kc/../b.txt", "content": "x\n"}),
            900,
            0,
        ),
        answer("Done.", 950, 900),
    ])
    .await;
    let mut a = agent(url, dir.path(), Mode::AcceptEdits, &[], RunLog::none());
    a.cfg_writes_under(Some(".kc".into()));
    a.run("Go.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    let last = |i: usize| -> String {
        seen[i]["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(last(1).contains("write only under .kc"), "{}", last(1));
    assert!(!last(2).contains("write only under"), "{}", last(2));
    assert!(last(3).contains("write only under .kc"), "{}", last(3));
    assert!(!dir.path().join("a.txt").exists());
    assert!(!dir.path().join("b.txt").exists());
    assert!(dir.path().join(".kc/plan.md").is_file());
    assert_eq!(a.totals.refused, 2);
}

/// Skills and memory reach the system prompt and tools, and the agent's own memory and notes are writable
/// even in plan mode, which refuses every write to the project.
#[tokio::test]
async fn skills_memory_and_notes_through_the_loop() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    let skill = root.join(".kc/skills/release");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: release\ndescription: Cut a release\n---\nBump the version, then tag.",
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".kc/memory")).unwrap();
    std::fs::write(
        root.join(".kc/memory/MEMORY.md"),
        "- build.md: how to build",
    )
    .unwrap();
    let know = kc_core::knowledge::Knowledge::load(&root, Some(&dir.path().join("home")));

    let (url, seen) = serve(vec![
        tool_call("skill", json!({"name": "release"}), 900, 0),
        tool_call(
            "memory",
            json!({"action": "write", "name": "build", "content": "cargo build --release"}),
            950,
            900,
        ),
        tool_call(
            "notes",
            json!({"action": "add", "text": "Release plan ready."}),
            1000,
            950,
        ),
        tool_call(
            "write",
            json!({"path": "x.txt", "content": "x"}),
            1050,
            1000,
        ),
        answer("Planned.", 1100, 1050),
    ])
    .await;
    // Built the way `build_agent` does: the prompt section at construction, the tools added after.
    let backend = Backend::OpenAi(OpenAiCompat {
        http: reqwest::Client::new(),
        base_url: url,
        model: "m".into(),
        dialect: Dialect::LlamaServer,
        key: None,
    });
    let mut settings = Settings::default();
    settings.add_flags(Some(Mode::Plan), &[], &[], &[]).unwrap();
    let policy = Policy {
        settings,
        root: root.clone(),
        bypass_allowed: false,
    };
    let cfg = Config {
        knowledge: know.prompt(),
        max_tokens: Some(1000),
        compact_at: 0.0,
        ..Config::default()
    };
    let mut a = Agent::new(
        backend,
        kc_tools::Ctx::new(&root),
        policy,
        cfg,
        RunLog::none(),
    );
    a.add_tools(&know.tools());
    let stop = a
        .run("Plan the release.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);

    let seen = seen.lock().unwrap();
    let system = seen[0]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("- release: Cut a release"), "{system}");
    assert!(system.contains("- build.md: how to build"));
    let tools: Vec<&str> = seen[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    for t in ["skill", "memory", "notes"] {
        assert!(tools.contains(&t), "{tools:?}");
    }
    let results: Vec<&str> = a
        .messages
        .iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| m.content.as_str())
        .collect();
    assert!(
        results[0].contains("Bump the version, then tag."),
        "{results:?}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join(".kc/memory/build.md")).unwrap(),
        "cargo build --release\n"
    );
    assert!(
        std::fs::read_to_string(root.join(".kc/notes.md"))
            .unwrap()
            .contains("(kc): Release plan ready.")
    );
    assert!(results[3].contains("plan mode"), "{results:?}");
    assert!(!root.join("x.txt").exists());
}

/// The planner writes its plan folder and nothing else, and the plan it leaves is read back in order.
#[tokio::test]
async fn planner_writes_only_its_plan_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (url, seen) = serve(vec![
        tool_call(
            "write",
            json!({"path": "src/main.py", "content": "print(1)\n"}),
            900,
            0,
        ),
        tool_call(
            "write",
            json!({"path": ".kc/plan/PLAN.md", "content": "# Plan\n"}),
            950,
            900,
        ),
        tool_call(
            "write",
            json!({"path": ".kc/plan/milestones/M1-core.md", "content": "## Scope\n"}),
            1000,
            950,
        ),
        answer("Planned: one milestone.", 1050, 1000),
    ])
    .await;
    let mut a = agent(url, &root, Mode::AcceptEdits, &[], RunLog::none());
    a.cfg_writes_under(Some(kc_core::planner::PLAN_DIR.into()));
    a.config_mut().writes_note = Some("you are planning, not building".into());
    let stop = a
        .run("Plan a calculator.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert!(!root.join("src/main.py").exists());
    let seen = seen.lock().unwrap();
    let refused = seen[1]["messages"].as_array().unwrap().last().unwrap()["content"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        refused.contains("you are planning, not building"),
        "{refused}"
    );
    let plan = kc_core::planner::read(&root.join(kc_core::planner::PLAN_DIR)).unwrap();
    assert_eq!(plan.milestones.len(), 1);
    assert!(kc_core::planner::follow_note(&plan, &root).contains(".kc/plan/milestones/M1-core.md"));
}
