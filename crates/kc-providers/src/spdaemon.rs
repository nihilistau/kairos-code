//! kairos-engine's sp-daemon. Stub until the engine runs Qwen4 (E-track).
//!
//! Its surface (tools/sp_daemon/src/routes.rs in kairos-code-engine) is not OpenAI-shaped: `POST
//! /v1/chat` and `POST /v1/chat/stream` (SSE, `data:` frames ending in `[DONE]`, plus named `kairos`,
//! `recall` and `cancelled` events) take `messages` or `prompt` / `prompt_tokens`, `max_tokens`, `stop`,
//! `tool_names` (engine-enforced tool grammar), `sampling`, and engine-only fields (`eot_bias`,
//! `raw_logits`, `byteexact`, `attn_spans`, `replay`...). `POST /v1/abort/:id` cancels; `/v1/tokenize`,
//! `/v1/embed`, `/v1/metrics` and `/v1/events` exist too.

use crate::ProviderError;

pub struct SpDaemon {
    pub base_url: String,
}

impl SpDaemon {
    pub fn unsupported(&self) -> ProviderError {
        ProviderError::Unsupported(format!(
            "the sp-daemon backend ({}) is a stub until the engine runs Qwen4; use an openai-compat profile",
            self.base_url
        ))
    }
}
