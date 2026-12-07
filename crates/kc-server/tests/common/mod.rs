//! A scripted OpenAI-compatible server for the integration tests: answers each request with the next canned
//! SSE body and records what was sent.

#![allow(dead_code)]

use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub fn chunk(delta: Value, finish: Option<&str>) -> String {
    format!(
        "data: {}\n\n",
        json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    )
}

pub fn usage(prompt: u64, cached: u64) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [], "usage": {"prompt_tokens": prompt, "completion_tokens": 10,
            "prompt_tokens_details": {"cached_tokens": cached}},
            "timings": {"cache_n": cached, "prompt_n": prompt - cached, "prompt_ms": 10.0,
                "prompt_per_second": 100.0, "predicted_n": 10, "predicted_ms": 100.0,
                "predicted_per_second": 100.0}})
    )
}

pub fn tool_call(name: &str, args: Value, prompt: u64, cached: u64) -> String {
    chunk(
        json!({"tool_calls": [{"index": 0, "id": format!("c-{name}"), "type": "function",
            "function": {"name": name, "arguments": args.to_string()}}]}),
        None,
    ) + &chunk(json!({}), Some("tool_calls"))
        + &usage(prompt, cached)
}

pub fn answer(text: &str, prompt: u64, cached: u64) -> String {
    chunk(json!({"content": text}), None) + &chunk(json!({}), Some("stop")) + &usage(prompt, cached)
}

pub async fn serve(bodies: Vec<String>) -> (String, Arc<Mutex<Vec<Value>>>) {
    serve_status(bodies.into_iter().map(|b| (200, b)).collect()).await
}

/// Like `serve`, with a status code per answer.
pub async fn serve_status(bodies: Vec<(u16, String)>) -> (String, Arc<Mutex<Vec<Value>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        for (status, body) in bodies {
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
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n"
            );
            let _ = sock.write_all(format!("{head}{body}").as_bytes()).await;
        }
    });
    (format!("http://{addr}"), seen)
}
