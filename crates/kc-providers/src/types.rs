//! Backend-neutral chat types.

use crate::LlamaTimings;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    #[serde(default)]
    pub content: String,
    /// The model's reasoning for an assistant turn, kept so history re-renders byte-identically.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// For `Role::Tool`: which call this is the result of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Pictures sent with a user message (to a vision model), after its text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}

/// An image as base64, with its media type (`image/png`, `image/jpeg`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub media_type: String,
    pub data: String,
}

impl Message {
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            reasoning: None,
            tool_calls: Vec::new(),
            tool_call_id: None,
            images: Vec::new(),
        }
    }
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(Role::System, content)
    }
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(Role::User, content)
    }
    pub fn tool_result(call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(call_id.into()),
            ..Self::new(Role::Tool, content)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON schema of the arguments object.
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// Reasoning ("thinking") settings for one request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReasoningControl {
    pub enabled: bool,
    /// Cap on reasoning tokens. Sent to the backend when it supports one, enforced client-side otherwise.
    pub budget: Option<u32>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDef>,
    pub reasoning: ReasoningControl,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    /// The llama-server slot to run on (`id_slot`), when agents share a server's slots.
    pub slot: Option<u32>,
}

/// What arrives while a response streams.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    Reasoning(String),
    Text(String),
    /// A tool call has started; its arguments arrive with the completion.
    ToolCallStart {
        name: String,
    },
    /// The reasoning budget ran out and the backend could not cap it; re-asking with thinking off.
    ReasoningCapped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    Stop,
    Length,
    ToolCalls,
    Cancelled,
    Other,
}

impl FinishReason {
    pub fn parse(s: &str) -> Self {
        match s {
            "stop" | "end_turn" | "stop_sequence" => Self::Stop,
            "length" | "max_tokens" => Self::Length,
            "tool_calls" | "tool_use" => Self::ToolCalls,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Usage {
    /// All prompt tokens, cached or not.
    pub prompt_tokens: u64,
    /// Prompt tokens served from the server's cache.
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    /// Part of `completion_tokens` spent reasoning, when the backend reports it.
    pub reasoning_tokens: Option<u64>,
    /// Dollars, when the backend reports it (OpenRouter).
    pub cost: Option<f64>,
}

impl Usage {
    pub fn add(&mut self, o: &Usage) {
        self.prompt_tokens += o.prompt_tokens;
        self.cached_tokens += o.cached_tokens;
        self.completion_tokens += o.completion_tokens;
        self.reasoning_tokens = match (self.reasoning_tokens, o.reasoning_tokens) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
        };
        self.cost = match (self.cost, o.cost) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
        };
    }
}

/// Client-side timing of one request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Timing {
    /// Request sent to first streamed token (reasoning or text).
    pub ttft: Duration,
    /// First streamed token to last.
    pub decode: Duration,
    pub total: Duration,
    /// Streamed token events seen; a fallback count when usage is missing.
    pub chunks: u64,
}

#[derive(Debug, Clone)]
pub struct Completion {
    pub message: Message,
    pub finish: FinishReason,
    pub usage: Usage,
    pub timing: Timing,
    /// llama-server's own stats, when it sent them.
    pub server_timings: Option<LlamaTimings>,
    /// One line per repair made to a malformed tool call.
    pub repairs: Vec<String>,
    /// The reasoning budget was enforced client-side and the answer came from a second request.
    pub reasoning_capped: bool,
}

impl Completion {
    /// Prompt tokens actually prefilled per second of time-to-first-token.
    pub fn prefill_tps(&self) -> Option<f64> {
        let n = self
            .usage
            .prompt_tokens
            .saturating_sub(self.usage.cached_tokens);
        let s = self.timing.ttft.as_secs_f64();
        (n > 0 && s > 0.0).then(|| n as f64 / s)
    }

    /// Completion tokens after the first, per second between first and last token.
    pub fn decode_tps(&self) -> Option<f64> {
        let n = if self.usage.completion_tokens > 0 {
            self.usage.completion_tokens
        } else {
            self.timing.chunks
        };
        let s = self.timing.decode.as_secs_f64();
        (n > 1 && s > 0.0).then(|| (n - 1) as f64 / s)
    }
}
