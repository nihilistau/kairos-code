//! Model backends: OpenAI-compatible (llama-server, LM Studio, OpenRouter), Anthropic Messages and the
//! kairos-engine sp-daemon (M1). For now: reading llama-server's per-request stats.

use serde::Deserialize;

/// Prefill/decode stats llama-server attaches to every completion as `timings`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LlamaTimings {
    /// Prompt tokens taken from the KV cache instead of being prefilled.
    #[serde(default)]
    pub cache_n: u64,
    /// Prompt tokens actually prefilled this request.
    pub prompt_n: u64,
    pub prompt_ms: f64,
    pub prompt_per_second: f64,
    pub predicted_n: u64,
    pub predicted_ms: f64,
    pub predicted_per_second: f64,
}

impl LlamaTimings {
    /// Reads `timings` from a chat-completion response body, if the server sent it.
    pub fn from_response(body: &serde_json::Value) -> Option<Self> {
        serde_json::from_value(body.get("timings")?.clone()).ok()
    }

    /// One-line summary, the shape `kc ask` will print as its footer.
    pub fn summary(&self) -> String {
        format!(
            "prefill {} tok ({} cached) {:.0} tok/s in {:.2}s | decode {} tok {:.1} tok/s in {:.2}s",
            self.prompt_n,
            self.cache_n,
            self.prompt_per_second,
            self.prompt_ms / 1000.0,
            self.predicted_n,
            self.predicted_per_second,
            self.predicted_ms / 1000.0,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_llama_server_timings() {
        // Shape of a real b13024 response, trimmed.
        let body = serde_json::json!({
            "choices": [{"message": {"content": "ok"}}],
            "usage": {"prompt_tokens": 1520, "completion_tokens": 12},
            "timings": {
                "cache_n": 1400, "prompt_n": 120, "prompt_ms": 410.5, "prompt_per_token_ms": 3.42,
                "prompt_per_second": 292.3, "predicted_n": 12, "predicted_ms": 330.0,
                "predicted_per_token_ms": 27.5, "predicted_per_second": 36.4
            }
        });
        let t = LlamaTimings::from_response(&body).unwrap();
        assert_eq!((t.cache_n, t.prompt_n, t.predicted_n), (1400, 120, 12));
        assert!(t.summary().contains("1400 cached"));
    }

    #[test]
    fn missing_timings_is_none() {
        assert!(LlamaTimings::from_response(&serde_json::json!({"choices": []})).is_none());
    }
}
