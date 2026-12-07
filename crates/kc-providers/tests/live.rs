//! Against real models. Ignored by default:
//!
//!     cargo test -p kc-providers --test live -- --ignored --nocapture --test-threads 1
//!
//! The local ones need the llama-server from the `qwen4-35b-local` profile; the OpenRouter one needs the
//! key the profile names.

use kc_config::profile::Profile;
use kc_providers::{Backend, ChatRequest, Completion, Message, ReasoningControl, ToolDef};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn profile(name: &str) -> Profile {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../profiles")
        .join(format!("{name}.toml"));
    Profile::load(&p).unwrap()
}

async fn run(profile_name: &str, req: ChatRequest) -> Completion {
    let b = Backend::from_profile(&profile(profile_name)).unwrap();
    b.chat(&req, &mut |_| {}, &CancellationToken::new())
        .await
        .unwrap()
}

fn pct(a: f64, b: f64) -> f64 {
    (a - b).abs() / b * 100.0
}

/// M1 check: the footer's client-side prefill and decode speeds agree with llama-server's own timings.
#[tokio::test]
#[ignore = "needs the local llama-server"]
async fn footer_matches_llama_server_timings() {
    // ~4k tokens of fresh prompt (a unique prefix so nothing is cached), ~300 tokens out.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let filler = include_str!("../src/repair.rs");
    let prompt =
        format!("[{nonce}]\n{filler}\n\nSummarise what this module does in about 200 words.");
    let req = ChatRequest {
        messages: vec![Message::user(prompt)],
        max_tokens: Some(300),
        temperature: Some(0.6),
        ..Default::default()
    };
    let c = run("qwen4-35b-local", req).await;
    let s = c.server_timings.clone().expect("server timings");
    let (pf, dc) = (c.prefill_tps().unwrap(), c.decode_tps().unwrap());
    println!(
        "prompt {} (cached {}), out {}\n  prefill: client {pf:.1} vs server {:.1} tok/s ({:.1}% off)\n  decode:  client {dc:.1} vs server {:.1} tok/s ({:.1}% off)",
        c.usage.prompt_tokens,
        c.usage.cached_tokens,
        c.usage.completion_tokens,
        s.prompt_per_second,
        pct(pf, s.prompt_per_second),
        s.predicted_per_second,
        pct(dc, s.predicted_per_second),
    );
    assert!(pct(pf, s.prompt_per_second) < 5.0);
    assert!(pct(dc, s.predicted_per_second) < 5.0);
}

#[tokio::test]
#[ignore = "needs the local llama-server"]
async fn local_tool_call_both_apis() {
    let tools = vec![ToolDef {
        name: "read_file".into(),
        description: "Read a file from the project".into(),
        parameters: json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}),
    }];
    for p in ["qwen4-35b-local", "qwen4-35b-local-anthropic"] {
        let c = run(
            p,
            ChatRequest {
                messages: vec![Message::user("Read src/main.rs.")],
                tools: tools.clone(),
                max_tokens: Some(300),
                ..Default::default()
            },
        )
        .await;
        println!("{p}: {:?} repairs {:?}", c.message.tool_calls, c.repairs);
        assert_eq!(c.message.tool_calls.len(), 1, "{p}");
        assert_eq!(c.message.tool_calls[0].arguments["path"], "src/main.rs");
    }
}

#[tokio::test]
#[ignore = "needs an OpenRouter key"]
async fn openrouter_budgeted_reasoning() {
    let c = run(
        "openrouter-qwen4-35b-a3b",
        ChatRequest {
            messages: vec![Message::user("Is 9991 prime? One line.")],
            reasoning: ReasoningControl {
                enabled: true,
                budget: Some(400),
            },
            max_tokens: Some(2000),
            ..Default::default()
        },
    )
    .await;
    println!("{:?} {:?}", c.message.content, c.usage);
    assert!(!c.message.content.is_empty());
    assert!(c.usage.reasoning_tokens.unwrap_or(0) <= 600);
}
