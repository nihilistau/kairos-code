//! Model backends: OpenAI-compatible (llama-server, LM Studio, OpenRouter), Anthropic Messages and a
//! stub for the kairos-engine sp-daemon. One streaming `chat` call with tools, cancellation, usage and
//! timing; reasoning on/off with a budget, enforced client-side when the backend can't cap it.

pub mod anthropic;
pub mod openai;
pub mod repair;
pub mod spdaemon;
pub mod sse;
pub mod stream;
pub mod types;

pub use types::*;

use kc_config::profile::{BackendKind, Dialect, Profile, ProfileError};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("http: {0}")]
    Http(#[from] reqwest::Error),
    #[error("server returned {0}: {1}")]
    Status(u16, String),
    #[error("bad stream: {0}")]
    Protocol(String),
    #[error(transparent)]
    Profile(#[from] ProfileError),
    #[error("{0}")]
    Unsupported(String),
}

pub enum Backend {
    OpenAi(openai::OpenAiCompat),
    Anthropic(anthropic::Anthropic),
    SpDaemon(spdaemon::SpDaemon),
}

impl Backend {
    /// Builds the backend a profile describes, reading its key if it names one.
    pub fn from_profile(p: &Profile) -> Result<Self, ProviderError> {
        let key = p.key.as_ref().map(|k| k.resolve()).transpose()?;
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()?;
        Ok(match p.backend {
            BackendKind::OpenaiCompat => Self::OpenAi(openai::OpenAiCompat {
                http,
                base_url: p.base_url.clone(),
                model: p.model.clone(),
                dialect: p.dialect(),
                key,
            }),
            BackendKind::Anthropic => Self::Anthropic(anthropic::Anthropic {
                http,
                base_url: p.base_url.clone(),
                model: p.model.clone(),
                key,
            }),
            BackendKind::SpDaemon => Self::SpDaemon(spdaemon::SpDaemon {
                base_url: p.base_url.clone(),
            }),
        })
    }

    /// Exact prompt tokens for `req` where the backend can count them without generating.
    pub async fn count_prompt_tokens(
        &self,
        req: &ChatRequest,
    ) -> Result<Option<u64>, ProviderError> {
        match self {
            Self::OpenAi(o) => o.count_prompt_tokens(req).await,
            _ => Ok(None),
        }
    }

    /// The llama-server this backend talks to, if it is one: requests to it share its slots.
    pub fn slot_server(&self) -> Option<String> {
        match self {
            Self::OpenAi(o) => o.slot_server(),
            _ => None,
        }
    }

    /// Saves or restores a llama-server slot; see `OpenAiCompat::slot_action`.
    pub async fn slot_action(
        &self,
        slot: u32,
        action: openai::SlotAction,
        filename: &str,
    ) -> Result<f64, ProviderError> {
        match self {
            Self::OpenAi(o) => o.slot_action(slot, action, filename).await,
            _ => Err(ProviderError::Unsupported(
                "slot save/restore needs llama-server".into(),
            )),
        }
    }

    /// True when this backend takes a reasoning budget itself; otherwise `chat` enforces it.
    pub fn caps_reasoning(&self) -> bool {
        !matches!(self, Self::OpenAi(o) if o.dialect == Dialect::Generic)
    }

    /// Streams one completion. With thinking on, a budget, and a backend that can't cap reasoning, the
    /// stream is cut at the budget and the model is re-asked with thinking off and its partial
    /// reasoning as context; the result says so in `reasoning_capped`.
    pub async fn chat(
        &self,
        req: &ChatRequest,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
        cancel: &CancellationToken,
    ) -> Result<Completion, ProviderError> {
        match self {
            Self::OpenAi(o) => {
                // Backends that cap reasoning themselves don't always keep to it (OpenRouter's Qwen4 ran a
                // 16k budget to 29k and then answered nothing), so they get a backstop at half as much again.
                let cap = match req.reasoning {
                    ReasoningControl {
                        enabled: true,
                        budget: Some(n),
                    } if self.caps_reasoning() => Some(n.saturating_add(n / 2)),
                    ReasoningControl {
                        enabled: true,
                        budget: Some(n),
                    } => Some(n),
                    _ => None,
                };
                let first = o.chat(req, on_event, cancel, cap).await?;
                if !first.reasoning_capped {
                    return Ok(first);
                }
                on_event(StreamEvent::ReasoningCapped);
                let partial = first.message.reasoning.clone().unwrap_or_default();
                let mut again = req.clone();
                again.reasoning.enabled = false;
                again.messages.push(Message::user(format!(
                    "[Your reasoning hit its budget and was stopped. What you had so far:]\n{partial}\n\n\
                     Give your final answer now, without further deliberation."
                )));
                let mut second = o.chat(&again, on_event, cancel, None).await?;
                second.message.reasoning = Some(partial);
                let mut usage = first.usage;
                usage.add(&second.usage);
                second.usage = usage;
                second.timing.ttft = first.timing.ttft;
                second.timing.total += first.timing.total;
                second.timing.chunks += first.timing.chunks;
                second.reasoning_capped = true;
                Ok(second)
            }
            Self::Anthropic(a) => a.chat(req, on_event, cancel).await,
            Self::SpDaemon(s) => Err(s.unsupported()),
        }
    }
}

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
