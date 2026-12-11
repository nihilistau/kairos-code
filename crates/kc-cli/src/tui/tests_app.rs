//! The TUI driven in-process against a scripted server: typing, an approval, plan review, steering and a
//! render to a test terminal.

use super::*;
use clap::Parser;
use kc_config::profile::Dialect;
use kc_core::permissions::Policy;
use kc_providers::Backend;
use kc_providers::openai::OpenAiCompat;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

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

#[derive(Parser)]
struct W {
    #[command(flatten)]
    t: TuiArgs,
}

fn key(app: &mut App, code: KeyCode) {
    app.handle(Msg::Key(KeyEvent::new(code, KeyModifiers::NONE), false));
}

fn type_line(app: &mut App, s: &str) {
    for c in s.chars() {
        key(app, KeyCode::Char(c));
    }
    key(app, KeyCode::Enter);
}

/// Handles messages until `done` holds. The wait is long because a first PowerShell start on a busy CI
/// runner has taken over 10 seconds.
async fn pump(app: &mut App, rx: &mut mpsc::UnboundedReceiver<Msg>, done: impl Fn(&App) -> bool) {
    while !done(app) {
        let m = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("timed out waiting for the agent")
            .expect("channel closed");
        app.handle(m);
    }
}

fn screen(app: &App) -> String {
    let mut t = ratatui::Terminal::new(TestBackend::new(100, 30)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn type_approve_plan_and_render() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let (url, seen) = serve(vec![
        // 1: asks to write, the user picks "always".
        tool_call("write", json!({"path": "a.txt", "content": "hi\n"}), 900, 0),
        answer("Wrote a.txt.", 950, 900),
        // 2: plan mode answers with a plan; approving it switches mode and implements.
        answer("1. Edit a.txt", 1000, 950),
        tool_call(
            "edit",
            json!({"path": "a.txt", "old_string": "hi", "new_string": "hello"}),
            1050,
            1000,
        ),
        answer("Done.", 1100, 1050),
    ])
    .await;

    let (tx, mut rx) = mpsc::unbounded_channel();
    let args = W::parse_from(["kc"]).t;
    let mut app = App::new(args, root.clone(), "test".into(), 32768, tx);
    let backend = Backend::OpenAi(OpenAiCompat {
        http: reqwest::Client::new(),
        base_url: url,
        model: "m".into(),
        dialect: Dialect::LlamaServer,
        key: None,
    });
    let policy = Policy {
        settings: Settings::default(),
        root: root.clone(),
        bypass_allowed: false,
    };
    let cfg = kc_core::agent::Config {
        max_tokens: Some(1000),
        compact_at: 0.0,
        ..Default::default()
    };
    let mut agent = Agent::new(
        backend,
        kc_tools::Ctx::new(&root),
        policy,
        cfg,
        RunLog::none(),
    );
    let store = SessionStore::create(&root.join("sessions"), &root, "test").unwrap();
    let session_path = store.path.clone();
    agent.attach_session(store, true);
    app.install(agent);

    type_line(&mut app, "Create a.txt");
    assert!(app.busy());
    pump(&mut app, &mut rx, |a| a.approval.is_some()).await;
    let s = screen(&app);
    assert!(
        s.contains("allow write: a.txt? y once · a always (Edit(a.txt))"),
        "{s}"
    );
    key(&mut app, KeyCode::Char('a'));
    pump(&mut app, &mut rx, |a| !a.busy()).await;
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "hi\n");
    let settings = std::fs::read_to_string(root.join(".kc/settings.toml")).unwrap();
    assert!(settings.contains("Edit(a.txt)"), "{settings}");
    let s = screen(&app);
    assert!(s.contains("● write a.txt"), "{s}");
    assert!(s.contains("+ 1 lines"), "{s}");
    assert!(s.contains("Wrote a.txt."), "{s}");
    assert!(s.contains("cache 95%"), "{s}");

    type_line(&mut app, "/plan Change hi to hello");
    assert_eq!(app.mode, Mode::Plan);
    pump(&mut app, &mut rx, |a| !a.busy()).await;
    assert!(app.plan_review);
    assert!(screen(&app).contains("plan ready: y approve"));
    key(&mut app, KeyCode::Char('y'));
    assert_eq!(app.mode, Mode::Default);
    // Default mode, but the "always" rule from before covers the edit: no second approval.
    pump(&mut app, &mut rx, |a| !a.busy()).await;
    assert!(app.approval.is_none());
    assert_eq!(
        std::fs::read_to_string(root.join("a.txt")).unwrap(),
        "hello\n"
    );
    let s = screen(&app);
    assert!(s.contains("- hi") && s.contains("+ hello"), "{s}");

    // Planning turns asked for thinking; execution turns didn't.
    let seen = seen.lock().unwrap();
    let think = |i: usize| seen[i]["chat_template_kwargs"]["enable_thinking"].clone();
    assert_eq!(seen.len(), 5);
    assert_eq!(
        think(2),
        json!(false),
        "no plan_reasoning configured, so it falls back"
    );
    // The session file replays to the agent's history.
    let d = session::load(&session_path).unwrap();
    assert_eq!(d.messages, app.agent.as_ref().unwrap().messages);
    assert_eq!(d.mode.as_deref(), Some("Default"));
}

#[tokio::test]
async fn typing_while_busy_steers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    // The first request is held back until the steer message is typed.
    let (url, seen) = serve(vec![
        tool_call("shell", json!({"command": "echo one"}), 900, 0),
        answer("ok", 950, 900),
    ])
    .await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut app = App::new(
        W::parse_from(["kc"]).t,
        root.clone(),
        "test".into(),
        32768,
        tx,
    );
    let backend = Backend::OpenAi(OpenAiCompat {
        http: reqwest::Client::new(),
        base_url: url,
        model: "m".into(),
        dialect: Dialect::LlamaServer,
        key: None,
    });
    let mut settings = Settings::default();
    settings
        .add_flags(None, &["Shell(echo:*)".into()], &[], &[])
        .unwrap();
    let policy = Policy {
        settings,
        root: root.clone(),
        bypass_allowed: false,
    };
    let agent = Agent::new(
        backend,
        kc_tools::Ctx::new(&root),
        policy,
        kc_core::agent::Config {
            compact_at: 0.0,
            ..Default::default()
        },
        RunLog::none(),
    );
    app.install(agent);
    type_line(&mut app, "Echo one");
    type_line(&mut app, "and then stop");
    assert!(screen(&app).contains("(queued: goes in before the next request)"));
    pump(&mut app, &mut rx, |a| !a.busy()).await;
    let seen = seen.lock().unwrap();
    // It goes in before whichever request comes next: the first if the task hadn't sent it yet.
    let msgs = seen[1]["messages"].as_array().unwrap();
    let users: Vec<&str> = msgs
        .iter()
        .filter(|m| m["role"] == "user")
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    assert_eq!(users, ["Echo one", "and then stop"]);
    assert!(!screen(&app).contains("queued"));
}
