//! Smoke test against the running local llama-server. Ignored by default (talks to a real model):
//!
//!     cargo test -p kc-providers --test smoke_local -- --ignored --nocapture
//!
//! Uses the profile in `KC_PROFILE`, or `profiles/qwen4-35b-local.toml`. Does not start a server: the
//! local llama-server holds the GPU, so this only talks to the one that is already up.

use kc_config::profile::Profile;
use kc_providers::LlamaTimings;
use std::path::PathBuf;

fn profile() -> Profile {
    let path = std::env::var_os("KC_PROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../profiles/qwen4-35b-local.toml")
        });
    Profile::load(&path).unwrap_or_else(|e| panic!("{e}"))
}

#[tokio::test]
#[ignore = "needs the local llama-server"]
async fn local_chat_reports_timings_and_cache() {
    let p = profile();
    let client = reqwest::Client::new();
    let base = p.base_url.trim_end_matches('/');

    let health = client.get(format!("{base}/health")).send().await;
    assert!(
        health.as_ref().is_ok_and(|r| r.status().is_success()),
        "no healthy server at {base}: {health:?}"
    );

    // Same prefix twice: the second request should come mostly from the KV cache.
    let system = "You are a terse assistant. Answer in one short sentence. ".repeat(20);
    for (i, question) in ["What is 2 + 2?", "What is 3 + 3?"].iter().enumerate() {
        let body = serde_json::json!({
            "model": p.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": question}
            ],
            "max_tokens": 32,
            "temperature": 0.0,
            "cache_prompt": true,
            "chat_template_kwargs": {"enable_thinking": false}
        });
        let resp: serde_json::Value = client
            .post(format!("{base}/v1/chat/completions"))
            .json(&body)
            .send()
            .await
            .expect("request failed")
            .error_for_status()
            .expect("server returned an error")
            .json()
            .await
            .expect("response was not JSON");

        let t = LlamaTimings::from_response(&resp).expect("no `timings` in the response");
        let cached = resp["usage"]["prompt_tokens_details"]["cached_tokens"].as_u64();
        let answer = resp["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("");
        println!("request {}: {:?}", i + 1, answer.trim());
        println!("  {}", t.summary());
        println!("  usage.cached_tokens: {cached:?}");
        assert!(t.predicted_n > 0, "no tokens generated");
        if i == 1 {
            assert!(t.cache_n > 0, "second request reused no cached prefix");
        }
    }
}
