//! The HTTP path end to end against a tiny local server that replays recorded streams: streaming,
//! cancellation and the client-side reasoning cap, all offline.

use kc_config::profile::Dialect;
use kc_providers::openai::OpenAiCompat;
use kc_providers::{Backend, ChatRequest, FinishReason, Message, ReasoningControl, StreamEvent};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

fn fixture(name: &str) -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(p).unwrap()
}

/// Serves `bodies` in order, one per request, and records each request body.
async fn serve(bodies: Vec<String>, slow: bool) -> (String, Arc<Mutex<Vec<serde_json::Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        for body in bodies {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let req_body = loop {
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
                .push(serde_json::from_str(&req_body).unwrap());
            let head =
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
            let _ = sock.write_all(head.as_bytes()).await;
            for ev in body.split_inclusive("\n\n") {
                if sock.write_all(ev.as_bytes()).await.is_err() {
                    break; // client hung up (cap or cancel)
                }
                if slow {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            }
        }
    });
    (format!("http://{addr}"), seen)
}

fn generic(base_url: String) -> Backend {
    Backend::OpenAi(OpenAiCompat {
        http: reqwest::Client::new(),
        base_url,
        model: "qwen4-35b".into(),
        dialect: Dialect::Generic,
        key: None,
    })
}

#[tokio::test]
async fn streams_text_and_reports_timing() {
    let (url, _) = serve(vec![fixture("llama_thinking_budget.sse")], true).await;
    let mut events = Vec::new();
    let c = generic(url)
        .chat(
            &ChatRequest {
                messages: vec![Message::user("Is 91 prime?")],
                ..Default::default()
            },
            &mut |e| events.push(e),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::Reasoning(_)))
    );
    assert!(events.iter().any(|e| matches!(e, StreamEvent::Text(_))));
    assert_eq!(c.finish, FinishReason::Stop);
    assert!(c.timing.decode > std::time::Duration::ZERO);
    assert!(c.decode_tps().is_some());
}

#[tokio::test]
async fn reasoning_cap_cuts_the_stream_and_re_asks() {
    let stream = fixture("llama_thinking_budget.sse");
    let (url, seen) = serve(vec![stream.clone(), stream], true).await;
    let mut capped_event = false;
    let req = ChatRequest {
        messages: vec![Message::user("Is 91 prime?")],
        reasoning: ReasoningControl {
            enabled: true,
            budget: Some(10),
        },
        ..Default::default()
    };
    let c = generic(url)
        .chat(
            &req,
            &mut |e| capped_event |= e == StreamEvent::ReasoningCapped,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(c.reasoning_capped && capped_event);
    let partial = c.message.reasoning.clone().unwrap();
    assert!(
        partial.split_whitespace().count() <= 12,
        "partial reasoning too long: {partial:?}"
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let last = seen[1]["messages"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert!(last["content"].as_str().unwrap().contains(&partial));
}

#[tokio::test]
async fn cancel_stops_the_stream() {
    let (url, _) = serve(vec![fixture("llama_thinking_budget.sse")], true).await;
    let cancel = CancellationToken::new();
    let mut n = 0;
    let c2 = cancel.clone();
    let c = generic(url)
        .chat(
            &ChatRequest {
                messages: vec![Message::user("x")],
                ..Default::default()
            },
            &mut |_| {
                n += 1;
                if n == 5 {
                    c2.cancel();
                }
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(c.finish, FinishReason::Cancelled);
}

#[tokio::test]
async fn a_backend_that_caps_reasoning_still_gets_a_backstop() {
    let stream = fixture("llama_thinking_budget.sse");
    let (url, seen) = serve(vec![stream.clone(), stream], true).await;
    let b = Backend::OpenAi(OpenAiCompat {
        http: reqwest::Client::new(),
        base_url: url,
        model: "m".into(),
        dialect: Dialect::Openrouter,
        key: None,
    });
    let req = ChatRequest {
        messages: vec![Message::user("Is 91 prime?")],
        reasoning: ReasoningControl {
            enabled: true,
            budget: Some(8),
        },
        ..Default::default()
    };
    let c = b
        .chat(&req, &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap();
    assert!(c.reasoning_capped);
    let words = c.message.reasoning.unwrap().split_whitespace().count();
    assert!(
        (5..=14).contains(&words),
        "cut near 1.5x the budget (12 chunks): {words}"
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0]["reasoning"], serde_json::json!({"max_tokens": 8}));
    assert_eq!(seen[1]["reasoning"], serde_json::json!({"enabled": false}));
}
