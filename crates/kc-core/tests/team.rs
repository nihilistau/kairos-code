//! An orchestrator and a worker against the scripted server: delegate, a question and its answer, the work,
//! the report, all through tools, with the mailbox on disk.

mod common;

use common::{answer, serve, tool_call};
use kc_config::profile::Profile;
use kc_config::settings::{Mode, Settings};
use kc_core::agent::{Agent, Config, Spend, StopReason};
use kc_core::permissions::Policy;
use kc_core::runlog::RunLog;
use kc_core::slots::SlotRegistry;
use kc_core::team::{ORCHESTRATOR_NOTE, RoleSpec, Team, TeamConfig};
use kc_providers::Backend;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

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

fn tool_results(req: &Value) -> Vec<String> {
    req["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "tool")
        .map(|m| m["content"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn orchestrator_delegates_answers_and_gets_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let (url, seen) = serve(vec![
        // orchestrator
        tool_call(
            "delegate",
            json!({"task": "Create a.txt.", "files": ["a.txt"]}),
            900,
            0,
        ),
        // worker
        tool_call(
            "message_orchestrator",
            json!({"kind": "question", "text": "What should a.txt say?"}),
            800,
            0,
        ),
        // orchestrator, after the question
        tool_call("reply", json!({"id": "w1", "text": "hello"}), 1000, 0),
        // worker, after the answer
        tool_call(
            "write",
            json!({"path": "a.txt", "content": "hello\n"}),
            900,
            0,
        ),
        answer("Wrote a.txt with hello.", 950, 900),
        // orchestrator, after the report
        answer("All done.", 1200, 1000),
    ])
    .await;

    let mut settings = Settings::default();
    settings
        .add_flags(Some(Mode::AcceptEdits), &[], &[], &[])
        .unwrap();
    let policy = Policy {
        settings,
        root: root.clone(),
        bypass_allowed: false,
    };
    let p = profile(&url);
    let slots = Arc::new(SlotRegistry::new("test", false));
    let spend = Arc::new(Spend::default());
    let team = Team::new(TeamConfig {
        root: root.clone(),
        roles: [(
            "worker".to_owned(),
            RoleSpec {
                profile: p.clone(),
                harness: None,
                max_turns: 10,
                max_total_tokens: None,
                wall: None,
            },
        )]
        .into(),
        policy: policy.clone(),
        dir: dir.path().join("team"),
        spend: spend.clone(),
        slots: slots.clone(),
        approver: None,
        instructions: None,
        knowledge: None,
        stall_after: 0,
        meter: false,
        events: None,
        compact_at: 0.0,
        tools: Vec::new(),
    })
    .unwrap();

    let mut cfg = Config::from_profile(&p);
    cfg.compact_at = 0.0;
    cfg.role_note = Some(ORCHESTRATOR_NOTE.into());
    let mut orch = Agent::new(
        Backend::from_profile(&p).unwrap(),
        kc_tools::Ctx::new(&root),
        policy,
        cfg,
        RunLog::none(),
    );
    orch.id = "orchestrator".into();
    orch.set_slots(slots.for_backend(orch.backend()).unwrap());
    for t in team.tools() {
        orch.add_async_tool(t);
    }
    let stop = orch
        .run("Make a.txt.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "hello\n"
    );

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 6);
    // The orchestrator has the team tools; the worker has message_orchestrator and a worker prompt.
    let names = |i: usize| -> Vec<String> {
        seen[i]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(names(0).contains(&"delegate".to_owned()));
    assert!(names(1).contains(&"message_orchestrator".to_owned()));
    assert!(!names(1).contains(&"delegate".to_owned()));
    let worker_system = seen[1]["messages"][0]["content"].as_str().unwrap();
    assert!(worker_system.contains("worker subagent"), "{worker_system}");
    let brief = seen[1]["messages"][1]["content"].as_str().unwrap();
    assert!(brief.contains("Create a.txt.") && brief.contains("Files in scope: a.txt"));
    // What each side saw back from its tools.
    let q = &tool_results(&seen[2])[0];
    assert!(q.contains("w1 asks: What should a.txt say?"), "{q}");
    assert_eq!(tool_results(&seen[3])[0], "orchestrator: hello");
    let report = &tool_results(&seen[5])[1];
    assert!(
        report.contains("w1 (worker, mock) finished: done") && report.contains("Wrote a.txt"),
        "{report}"
    );

    let mail: Vec<String> = std::fs::read_to_string(dir.path().join("team/mail.jsonl"))
        .unwrap()
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["kind"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(mail, ["delegate", "question", "reply", "report"]);
    assert!(dir.path().join("team/w1.jsonl").is_file());
    assert_eq!(team.finished.lock().unwrap().len(), 1);
    // One slot, five handovers: orchestrator, worker, orchestrator, worker, orchestrator.
    let st = slots.all()[0].stats().await;
    assert_eq!(st.handovers, 5);
}

#[tokio::test]
async fn slot_handovers_park_and_restore() {
    let ok = |key: &str| format!("{{\"timings\": {{\"{key}\": 7.0}}}}");
    let (url, seen) = serve(vec![
        ok("save_ms"),    // A -> B: save A
        ok("save_ms"),    // B -> A: save B
        ok("restore_ms"), //         restore A
    ])
    .await;
    let backend = Backend::from_profile(&profile(&url)).unwrap();
    let reg = SlotRegistry::new("t1", true);
    let m = reg.for_backend(&backend).unwrap();
    assert!(Arc::ptr_eq(&m, &reg.for_backend(&backend).unwrap()));
    let g = m.acquire("A", &backend).await;
    assert!(g.cold, "nothing saved for A yet");
    drop(g);
    assert!(!m.acquire("A", &backend).await.cold, "still A's");
    assert!(m.acquire("B", &backend).await.cold);
    assert!(!m.acquire("A", &backend).await.cold, "A restored");
    let files: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|b| b["filename"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(files, ["kc-t1-A.bin", "kc-t1-B.bin", "kc-t1-A.bin"]);
    let st = m.stats().await;
    assert_eq!((st.handovers, st.saves, st.restores), (3, 2, 1));
    assert_eq!((st.save_ms, st.restore_ms), (14.0, 7.0));
}

#[tokio::test]
async fn a_finished_agent_is_not_parked() {
    let ok = |key: &str| format!("{{\"timings\": {{\"{key}\": 7.0}}}}");
    let (url, seen) = serve(vec![
        ok("save_ms"),    // A -> B: save A
        ok("restore_ms"), // B (finished) -> A: no save, restore A
    ])
    .await;
    let backend = Backend::from_profile(&profile(&url)).unwrap();
    let reg = SlotRegistry::new("t3", true);
    let m = reg.for_backend(&backend).unwrap();
    drop(m.acquire("A", &backend).await);
    drop(m.acquire("B", &backend).await);
    m.retire("B").await;
    assert!(!m.acquire("A", &backend).await.cold, "A restored");
    let files: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|b| b["filename"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(files, ["kc-t3-A.bin", "kc-t3-A.bin"]);
    let st = m.stats().await;
    assert_eq!(
        (st.handovers, st.saves, st.restores, st.skipped),
        (3, 1, 1, 1)
    );
}

#[tokio::test]
async fn two_slots_run_two_agents_at_once() {
    let ok = |key: &str| format!("{{\"timings\": {{\"{key}\": 7.0}}}}");
    let (url, seen) = serve(vec![
        ok("save_ms"),    // C takes the least recently used slot (A's): save A
        ok("save_ms"),    // A comes back to the least recently used slot (C's): save C
        ok("restore_ms"), //   restore A
    ])
    .await;
    let backend = Backend::from_profile(&profile(&url)).unwrap();
    let reg = SlotRegistry::new("t4", true).with_slots(2);
    let m = reg.for_backend(&backend).unwrap();
    assert_eq!(m.slots(), 2);
    // A and B hold a slot each at the same time, with no slot calls.
    let a = m.acquire("A", &backend).await;
    let b = m.acquire("B", &backend).await;
    assert_eq!((a.slot, b.slot), (Some(0), Some(1)));
    // A third agent waits while both are busy.
    let waiting = tokio::time::timeout(
        std::time::Duration::from_millis(100),
        m.acquire("C", &backend),
    )
    .await;
    assert!(waiting.is_err(), "C should wait for a free slot");
    drop(a);
    drop(b);
    let c = m.acquire("C", &backend).await;
    assert_eq!(c.slot, Some(0));
    assert!(c.cold);
    drop(c);
    // B's KV is still in slot 1: B goes straight back to it.
    let b = m.acquire("B", &backend).await;
    assert_eq!(b.slot, Some(1));
    assert!(!b.cold);
    drop(b);
    // A was parked: it takes the least recently used slot and is restored there.
    let a = m.acquire("A", &backend).await;
    assert_eq!(a.slot, Some(0));
    assert!(!a.cold, "A restored");
    drop(a);
    let files: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|b| b["filename"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(files, ["kc-t4-A.bin", "kc-t4-C.bin", "kc-t4-A.bin"]);
    let st = m.stats().await;
    assert_eq!((st.handovers, st.saves, st.restores), (4, 2, 1));
}

#[test]
fn the_orchestrator_hears_how_many_workers_can_run_at_once() {
    assert_eq!(kc_core::team::orchestrator_note(1), ORCHESTRATOR_NOTE);
    let two = kc_core::team::orchestrator_note(2);
    assert!(two.contains("up to 2 run at the same time"), "{two}");
    assert!(two.contains("background true") && two.contains("interfaces"));
    assert!(!two.contains("one at a time"));
}

#[tokio::test]
async fn parking_turns_off_when_the_server_cannot_save() {
    let (url, _) = common::serve_status(vec![(
        501,
        "{\"error\":{\"message\":\"no slot save path\"}}".into(),
    )])
    .await;
    let backend = Backend::from_profile(&profile(&url)).unwrap();
    let reg = SlotRegistry::new("t2", true);
    let m = reg.for_backend(&backend).unwrap();
    let a = m.acquire("A", &backend).await;
    assert_eq!(a.notice, None);
    drop(a);
    let b = m.acquire("B", &backend).await;
    assert!(b.cold);
    // The agent that finds parking off is told why, once.
    let n = b.notice.clone().unwrap();
    assert!(
        n.contains("slot parking is off") && n.contains("no slot save path"),
        "{n}"
    );
    drop(b);
    assert!(!m.parking().await);
    // No more slot calls: the scripted server has no more answers, so a call would fail the test by hanging.
    let a = m.acquire("A", &backend).await;
    assert!(a.cold);
    assert_eq!(a.notice, None);
    drop(a);
    assert_eq!(m.stats().await.failures, 1);
}

#[tokio::test]
async fn a_worker_out_of_turns_hands_over() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let (url, seen) = serve(vec![
        // orchestrator
        tool_call(
            "delegate",
            json!({"task": "Count the files.", "max_turns": 1}),
            900,
            0,
        ),
        // worker: its one turn
        tool_call("glob", json!({"pattern": "*"}), 800, 0),
        // worker: the handover
        answer(
            "Handover: listed the folder, it is empty; nothing left.",
            850,
            800,
        ),
        // orchestrator, after the report
        answer("Done.", 1200, 900),
    ])
    .await;
    let policy = Policy {
        settings: Settings::default(),
        root: root.clone(),
        bypass_allowed: false,
    };
    let p = profile(&url);
    let team = Team::new(TeamConfig {
        root: root.clone(),
        roles: [(
            "worker".to_owned(),
            RoleSpec {
                profile: p.clone(),
                harness: None,
                max_turns: 10,
                max_total_tokens: None,
                wall: None,
            },
        )]
        .into(),
        policy: policy.clone(),
        dir: dir.path().join("team"),
        spend: Arc::new(Spend::default()),
        slots: Arc::new(SlotRegistry::new("test", false)),
        approver: None,
        instructions: None,
        knowledge: None,
        stall_after: 0,
        meter: false,
        events: None,
        compact_at: 0.0,
        tools: Vec::new(),
    })
    .unwrap();
    let mut cfg = Config::from_profile(&p);
    cfg.compact_at = 0.0;
    let mut orch = Agent::new(
        Backend::from_profile(&p).unwrap(),
        kc_tools::Ctx::new(&root),
        policy,
        cfg,
        RunLog::none(),
    );
    for t in team.tools() {
        orch.add_async_tool(t);
    }
    let stop = orch
        .run("Count files.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 4);
    let last = seen[2]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(last["content"], kc_core::team::HANDOVER_PROMPT);
    let report = &tool_results(&seen[3])[0];
    assert!(
        report.contains("turn budget used up") && report.contains("Handover: listed"),
        "{report}"
    );
}

/// A worker that is another harness: a stand-in script that writes a file and reports, run in the project
/// with the brief on stdin. `tell` is refused; the report, its cost and the mailbox come back as for a kc
/// worker.
#[cfg(unix)]
#[tokio::test]
async fn an_external_harness_works_as_a_worker() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    let harness = kc_config::harness::Harness::from_toml(
        "stand-in",
        r#"
command = ["sh", "-c", "cat > brief.seen; echo done > b.txt; echo '{\"result\": \"Wrote b.txt.\", \"total_cost_usd\": 0.25, \"num_turns\": 3}'"]
output = "json"
[json]
result = "result"
cost = "total_cost_usd"
turns = "num_turns"
"#,
    )
    .unwrap();
    let (url, seen) = serve(vec![
        tool_call(
            "delegate",
            json!({"task": "Create b.txt.", "background": true}),
            900,
            0,
        ),
        tool_call("tell", json!({"id": "w1", "text": "also c.txt"}), 950, 900),
        tool_call("wait", json!({"id": "w1"}), 1000, 950),
        answer("All done.", 1100, 1000),
    ])
    .await;
    let mut settings = Settings::default();
    settings
        .add_flags(Some(Mode::AcceptEdits), &[], &[], &[])
        .unwrap();
    let policy = Policy {
        settings,
        root: root.clone(),
        bypass_allowed: false,
    };
    let p = profile(&url);
    let spend = Arc::new(Spend::default());
    let team = Team::new(TeamConfig {
        root: root.clone(),
        roles: [(
            "worker".to_owned(),
            RoleSpec {
                profile: p.clone(),
                harness: Some(harness),
                max_turns: 10,
                max_total_tokens: None,
                wall: None,
            },
        )]
        .into(),
        policy: policy.clone(),
        dir: dir.path().join("team"),
        spend: spend.clone(),
        slots: Arc::new(SlotRegistry::new("test-ext", false)),
        approver: None,
        instructions: None,
        knowledge: None,
        stall_after: 0,
        meter: false,
        events: None,
        compact_at: 0.0,
        tools: Vec::new(),
    })
    .unwrap();
    let mut cfg = Config::from_profile(&p);
    cfg.compact_at = 0.0;
    let mut orch = Agent::new(
        Backend::from_profile(&p).unwrap(),
        kc_tools::Ctx::new(&root),
        policy,
        cfg,
        RunLog::none(),
    );
    for t in team.tools() {
        orch.add_async_tool(t);
    }
    let stop = orch
        .run("Make b.txt.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    assert_eq!(
        std::fs::read_to_string(root.join("b.txt")).unwrap(),
        "done\n"
    );
    let brief = std::fs::read_to_string(root.join("brief.seen")).unwrap();
    assert!(
        brief.contains("can't ask it questions") && brief.ends_with("Create b.txt."),
        "{brief}"
    );

    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 4, "only the orchestrator talks to the model");
    let results = tool_results(&seen[3]);
    assert!(results[1].contains("takes no messages"), "{results:?}");
    assert!(results[2].contains("Wrote b.txt."), "{results:?}");
    assert_eq!(spend.used(), 0.25);
    let mail = std::fs::read_to_string(dir.path().join("team/mail.jsonl")).unwrap();
    assert!(mail.contains("\"delegate\""));
    let done = team.finished.lock().unwrap().clone();
    assert_eq!(done.len(), 1);
    assert_eq!(
        (done[0].0.as_str(), done[0].1.as_str(), done[0].2.requests),
        ("w1", "worker", 3)
    );
}

/// T4: a worker that keeps getting the same result is stopped and asked for its last word; the orchestrator
/// is told how to hand the piece on, and after two in a row to change the approach. A reviewer's write to
/// the project is refused.
#[tokio::test]
async fn stalled_workers_are_stopped_and_reviewers_do_not_write() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("proj");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("a.txt"), "same\n").unwrap();
    let read = || tool_call("read", json!({"path": "a.txt"}), 900, 0);
    let (url, seen) = serve(vec![
        tool_call("delegate", json!({"task": "Fix a."}), 900, 0),
        read(),
        read(),
        read(),
        answer("Still failing: a.txt says same.", 950, 900),
        tool_call("delegate", json!({"task": "Fix a again."}), 1000, 900),
        read(),
        read(),
        read(),
        answer("Same result.", 950, 900),
        tool_call(
            "delegate",
            json!({"task": "Review a.", "role": "reviewer"}),
            1100,
            1000,
        ),
        tool_call(
            "write",
            json!({"path": "a.txt", "content": "fixed\n"}),
            900,
            0,
        ),
        answer("FAIL\na.txt is wrong.", 950, 900),
        answer("Gave up.", 1200, 1100),
    ])
    .await;
    let mut settings = Settings::default();
    settings
        .add_flags(Some(Mode::AcceptEdits), &[], &[], &[])
        .unwrap();
    let policy = Policy {
        settings,
        root: root.clone(),
        bypass_allowed: false,
    };
    let p = profile(&url);
    let team = Team::new(TeamConfig {
        root: root.clone(),
        roles: [(
            "worker".to_owned(),
            RoleSpec {
                profile: p.clone(),
                harness: None,
                max_turns: 10,
                max_total_tokens: None,
                wall: None,
            },
        )]
        .into(),
        policy: policy.clone(),
        dir: dir.path().join("team"),
        spend: Arc::new(Spend::default()),
        slots: Arc::new(SlotRegistry::new("test-stall", false)),
        approver: None,
        instructions: None,
        knowledge: None,
        stall_after: 2,
        meter: false,
        events: None,
        compact_at: 0.0,
        tools: Vec::new(),
    })
    .unwrap();
    let mut cfg = Config::from_profile(&p);
    cfg.compact_at = 0.0;
    let mut orch = Agent::new(
        Backend::from_profile(&p).unwrap(),
        kc_tools::Ctx::new(&root),
        policy,
        cfg,
        RunLog::none(),
    );
    for t in team.tools() {
        orch.add_async_tool(t);
    }
    let stop = orch
        .run("Fix a.", &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(stop, StopReason::Done);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 14);
    let results = tool_results(&seen[13]);
    assert!(
        results[0].contains("stopped for going in circles")
            && results[0].contains("Still failing: a.txt says same.")
            && results[0].contains("w1 did not finish")
            && results[0].contains("max_turns 30"),
        "{}",
        results[0]
    );
    assert!(
        results[1].contains("2 subagents in a row") && results[1].contains("Change the approach"),
        "{}",
        results[1]
    );
    // The stalled worker's last request is the ask for its report, with no more tool calls after it.
    let last_user = |r: &Value| {
        r["messages"].as_array().unwrap().last().unwrap()["content"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert!(last_user(&seen[4]).contains("kept repeating the same calls"));
    // The reviewer's write was refused and a.txt is as it was.
    let review = tool_results(&seen[12]);
    assert!(
        review[0].contains("you are reviewing, not fixing"),
        "{review:?}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "same\n"
    );
    assert!(results[2].contains("FAIL") && !results[2].contains("in a row"));
}
