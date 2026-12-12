//! OpenAI-compatible chat completions: llama-server, OpenRouter, LM Studio and friends.

use crate::repair::{RawArgs, RawCall, calls_in_text, repair_call};
use crate::stream::{Clock, collect_sse};
use crate::types::*;
use crate::{LlamaTimings, ProviderError};
use kc_config::profile::Dialect;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

pub struct OpenAiCompat {
    pub http: reqwest::Client,
    pub base_url: String,
    pub model: String,
    pub dialect: Dialect,
    pub key: Option<String>,
}

impl OpenAiCompat {
    /// The request body for `req`. Pure, so the mapping is testable offline.
    pub fn body(&self, req: &ChatRequest) -> Value {
        let mut b = Map::new();
        b.insert("model".into(), json!(self.model));
        b.insert("stream".into(), json!(true));
        b.insert(
            "messages".into(),
            Value::Array(req.messages.iter().map(|m| self.message(m)).collect()),
        );
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({"type": "function", "function": {
                        "name": t.name, "description": t.description, "parameters": t.parameters}})
                })
                .collect();
            b.insert("tools".into(), Value::Array(tools));
        }
        let mut put = |k: &str, v: Option<Value>| {
            if let Some(v) = v {
                b.insert(k.into(), v);
            }
        };
        put("max_tokens", req.max_tokens.map(Value::from));
        put("temperature", req.temperature.map(Value::from));
        put("top_p", req.top_p.map(Value::from));
        if self.dialect != Dialect::Generic {
            put("top_k", req.top_k.map(Value::from));
            put("min_p", req.min_p.map(Value::from));
        }
        let r = req.reasoning;
        match self.dialect {
            Dialect::LlamaServer => {
                b.insert("cache_prompt".into(), json!(true));
                if let Some(slot) = req.slot {
                    b.insert("id_slot".into(), json!(slot));
                }
                b.insert("stream_options".into(), json!({"include_usage": true}));
                b.insert(
                    "chat_template_kwargs".into(),
                    json!({"enable_thinking": r.enabled}),
                );
                if let (true, Some(n)) = (r.enabled, r.budget) {
                    b.insert("thinking_budget_tokens".into(), json!(n));
                }
            }
            Dialect::Openrouter => {
                b.insert("usage".into(), json!({"include": true}));
                let reasoning = match (r.enabled, r.budget) {
                    (true, Some(n)) => json!({"max_tokens": n}),
                    (enabled, _) => json!({"enabled": enabled}),
                };
                b.insert("reasoning".into(), reasoning);
            }
            Dialect::Generic => {
                b.insert("stream_options".into(), json!({"include_usage": true}));
            }
        }
        Value::Object(b)
    }

    fn message(&self, m: &Message) -> Value {
        let role = match m.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => "tool",
        };
        let mut o = Map::new();
        o.insert("role".into(), json!(role));
        if m.images.is_empty() {
            o.insert("content".into(), json!(m.content));
        } else {
            let mut parts = vec![json!({"type": "text", "text": m.content})];
            for i in &m.images {
                parts.push(json!({"type": "image_url",
                    "image_url": {"url": format!("data:{};base64,{}", i.media_type, i.data)}}));
            }
            o.insert("content".into(), Value::Array(parts));
        }
        if let Some(id) = &m.tool_call_id {
            o.insert("tool_call_id".into(), json!(id));
        }
        if !m.tool_calls.is_empty() {
            let calls: Vec<Value> = m
                .tool_calls
                .iter()
                .map(|c| {
                    json!({"id": c.id, "type": "function", "function": {
                        "name": c.name, "arguments": c.arguments.to_string()}})
                })
                .collect();
            o.insert("tool_calls".into(), Value::Array(calls));
        }
        if let Some(r) = &m.reasoning {
            let field = match self.dialect {
                Dialect::LlamaServer => Some("reasoning_content"),
                Dialect::Openrouter => Some("reasoning"),
                Dialect::Generic => None,
            };
            if let Some(f) = field {
                o.insert(f.into(), json!(r));
            }
        }
        Value::Object(o)
    }

    pub async fn chat(
        &self,
        req: &ChatRequest,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
        cancel: &CancellationToken,
        stop_after_reasoning: Option<u32>,
    ) -> Result<Completion, ProviderError> {
        let url = format!("{}/chat/completions", self.api_base());
        let mut rb = self.http.post(url).json(&self.body(req));
        if let Some(k) = &self.key {
            rb = rb.bearer_auth(k);
        }
        let clock = Clock::start();
        let resp = rb.send().await?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            return Err(ProviderError::Status(
                status.as_u16(),
                truncate(&body, 2000),
            ));
        }
        let mut acc = Accumulator::default();
        let mut clock = clock;
        let mut capped = false;
        let finished = collect_sse(resp, cancel, |ev| {
            if ev.data == "[DONE]" {
                return false;
            }
            let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
                return true;
            };
            if let Some(err) = v.get("error") {
                acc.error = Some(err.to_string());
                return false;
            }
            for e in acc.push(&v) {
                clock.token();
                on_event(e);
            }
            if let Some(cap) = stop_after_reasoning
                && acc.text.is_empty()
                && acc.reasoning_tokens_seen() >= u64::from(cap)
            {
                capped = true;
                return false;
            }
            true
        })
        .await?;
        if let Some(e) = acc.error.take() {
            return Err(ProviderError::Protocol(e));
        }
        let mut c = acc.finish(&req.tools);
        c.timing = clock.finish();
        if !finished {
            c.finish = FinishReason::Cancelled;
        }
        c.reasoning_capped = capped;
        Ok(c)
    }

    /// Exact prompt size for `req` on llama-server (chat template applied, tools included), without
    /// generating: `/apply-template` then `/tokenize`. `None` for other dialects.
    pub async fn count_prompt_tokens(
        &self,
        req: &ChatRequest,
    ) -> Result<Option<u64>, ProviderError> {
        if self.dialect != Dialect::LlamaServer {
            return Ok(None);
        }
        let root = self.base_url.trim_end_matches('/').trim_end_matches("/v1");
        let mut body = self.body(req);
        body.as_object_mut().map(|o| o.remove("stream"));
        let applied: Value = self
            .http
            .post(format!("{root}/apply-template"))
            .json(&body)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let prompt = applied["prompt"].as_str().unwrap_or_default();
        let tokens: Value = self
            .http
            .post(format!("{root}/tokenize"))
            .json(&json!({"content": prompt, "add_special": false, "parse_special": true}))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(tokens["tokens"].as_array().map(|t| t.len() as u64))
    }

    /// llama-server's root URL (without `/v1`), which identifies the server and its slots. `None` for other
    /// dialects.
    pub fn slot_server(&self) -> Option<String> {
        (self.dialect == Dialect::LlamaServer).then(|| {
            self.base_url
                .trim_end_matches('/')
                .trim_end_matches("/v1")
                .to_owned()
        })
    }

    /// Saves or restores slot `slot`'s KV cache to or from `filename` (a bare name inside the server's
    /// `--slot-save-path`). Returns the server's reported milliseconds, or the wall time if it sent none.
    pub async fn slot_action(
        &self,
        slot: u32,
        action: SlotAction,
        filename: &str,
    ) -> Result<f64, ProviderError> {
        let root = self.slot_server().ok_or_else(|| {
            ProviderError::Unsupported("slot save/restore needs llama-server".into())
        })?;
        let t0 = std::time::Instant::now();
        let resp = self
            .http
            .post(format!("{root}/slots/{slot}?action={}", action.name()))
            .json(&json!({"filename": filename}))
            .send()
            .await?;
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(Value::Null);
        if !status.is_success() {
            let msg = body["error"]["message"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| body.to_string());
            return Err(ProviderError::Status(status.as_u16(), msg));
        }
        let key = match action {
            SlotAction::Save => "save_ms",
            SlotAction::Restore => "restore_ms",
        };
        Ok(body["timings"][key]
            .as_f64()
            .unwrap_or_else(|| t0.elapsed().as_secs_f64() * 1000.0))
    }

    /// `base_url` with `/v1` added for servers configured by host only (llama-server's root also serves
    /// `/health`, so profiles name the root).
    fn api_base(&self) -> String {
        let b = self.base_url.trim_end_matches('/');
        if b.ends_with("/v1") || b.ends_with("/api/v1") {
            b.to_owned()
        } else {
            format!("{b}/v1")
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotAction {
    Save,
    Restore,
}

impl SlotAction {
    fn name(self) -> &'static str {
        match self {
            Self::Save => "save",
            Self::Restore => "restore",
        }
    }
}

pub(crate) fn truncate(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}...", &s[..i]),
        None => s.to_owned(),
    }
}

#[derive(Debug, Default)]
struct PartialCall {
    id: String,
    name: String,
    args: String,
}

/// Folds streamed chunks into one completion.
#[derive(Debug, Default)]
pub struct Accumulator {
    text: String,
    reasoning: String,
    reasoning_chunks: u64,
    calls: Vec<PartialCall>,
    finish: Option<String>,
    usage: Usage,
    timings: Option<LlamaTimings>,
    error: Option<String>,
}

impl Accumulator {
    /// Takes one parsed `data:` payload; returns what to show the user.
    pub fn push(&mut self, v: &Value) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.usage = parse_usage(u);
        }
        if let Some(t) = LlamaTimings::from_response(v) {
            self.timings = Some(t);
        }
        let Some(choice) = v.get("choices").and_then(|c| c.get(0)) else {
            return out;
        };
        if let Some(f) = choice.get("finish_reason").and_then(Value::as_str) {
            self.finish = Some(f.to_owned());
        }
        let Some(d) = choice.get("delta") else {
            return out;
        };
        for key in ["reasoning_content", "reasoning"] {
            if let Some(r) = d.get(key).and_then(Value::as_str).filter(|r| !r.is_empty()) {
                self.reasoning.push_str(r);
                self.reasoning_chunks += 1;
                out.push(StreamEvent::Reasoning(r.to_owned()));
                break;
            }
        }
        if let Some(t) = d
            .get("content")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        {
            self.text.push_str(t);
            out.push(StreamEvent::Text(t.to_owned()));
        }
        for tc in d
            .get("tool_calls")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            while self.calls.len() <= idx {
                self.calls.push(PartialCall::default());
            }
            let call = &mut self.calls[idx];
            if let Some(id) = tc.get("id").and_then(Value::as_str) {
                call.id = id.to_owned();
            }
            let f = tc.get("function");
            if let Some(n) = f.and_then(|f| f.get("name")).and_then(Value::as_str)
                && !n.is_empty()
            {
                call.name.push_str(n);
                out.push(StreamEvent::ToolCallStart { name: n.to_owned() });
            }
            if let Some(a) = f.and_then(|f| f.get("arguments")).and_then(Value::as_str) {
                call.args.push_str(a);
            }
        }
        out
    }

    /// Reasoning tokens streamed so far: one per chunk on llama-server, estimated from characters when
    /// chunks carry several tokens.
    pub fn reasoning_tokens_seen(&self) -> u64 {
        self.reasoning_chunks
            .max(self.reasoning.chars().count() as u64 / 4)
    }

    pub fn finish(self, tools: &[ToolDef]) -> Completion {
        let mut repairs = Vec::new();
        let mut calls = Vec::new();
        for (i, c) in self.calls.into_iter().enumerate() {
            let raw = RawCall {
                name: c.name.clone(),
                arguments: RawArgs::Text(c.args.clone()),
            };
            match repair_call(raw, tools, &mut repairs) {
                Some((name, arguments)) => calls.push(ToolCall {
                    id: if c.id.is_empty() {
                        format!("call_{i}")
                    } else {
                        c.id
                    },
                    name,
                    arguments,
                }),
                None => repairs.push(format!("dropped a call to unknown tool {:?}", c.name)),
            }
        }
        let mut text = self.text;
        if calls.is_empty() && !tools.is_empty() {
            let (found, rest) = calls_in_text(&text, tools);
            for (i, raw) in found.into_iter().enumerate() {
                let name = raw.name.clone();
                if let Some((name, arguments)) = repair_call(raw, tools, &mut repairs) {
                    repairs.push(format!("{name}: call recovered from the text"));
                    calls.push(ToolCall {
                        id: format!("call_text_{i}"),
                        name,
                        arguments,
                    });
                } else {
                    repairs.push(format!("ignored a text call to unknown tool {name:?}"));
                }
            }
            if !calls.is_empty() {
                text = rest;
            }
        }
        let mut finish = self
            .finish
            .as_deref()
            .map_or(FinishReason::Other, FinishReason::parse);
        if !calls.is_empty() && finish == FinishReason::Stop {
            finish = FinishReason::ToolCalls;
        }
        let mut usage = self.usage;
        if let Some(t) = &self.timings {
            // llama-server's own counts are exact; usage may lack the cache split.
            usage.cached_tokens = usage.cached_tokens.max(t.cache_n);
        }
        Completion {
            message: Message {
                role: Role::Assistant,
                content: text,
                reasoning: (!self.reasoning.is_empty()).then_some(self.reasoning),
                tool_calls: calls,
                tool_call_id: None,
                images: Vec::new(),
            },
            finish,
            usage,
            timing: Timing::default(),
            server_timings: self.timings,
            repairs,
            reasoning_capped: false,
        }
    }
}

fn parse_usage(u: &Value) -> Usage {
    let n = |v: Option<&Value>| v.and_then(Value::as_u64);
    Usage {
        prompt_tokens: n(u.get("prompt_tokens")).unwrap_or(0),
        cached_tokens: n(u.pointer("/prompt_tokens_details/cached_tokens")).unwrap_or(0),
        completion_tokens: n(u.get("completion_tokens")).unwrap_or(0),
        reasoning_tokens: n(u.pointer("/completion_tokens_details/reasoning_tokens")),
        cost: u.get("cost").and_then(Value::as_f64),
    }
}

/// Folds a recorded stream (fixtures and tests).
pub fn complete_from_sse(text: &str, tools: &[ToolDef]) -> Completion {
    let mut acc = Accumulator::default();
    for ev in crate::sse::parse_all(text) {
        if let Ok(v) = serde_json::from_str::<Value>(&ev.data) {
            acc.push(&v);
        }
    }
    acc.finish(tools)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend(dialect: Dialect) -> OpenAiCompat {
        OpenAiCompat {
            http: reqwest::Client::new(),
            base_url: "http://127.0.0.1:8080".into(),
            model: "m".into(),
            dialect,
            key: None,
        }
    }

    fn req(enabled: bool, budget: Option<u32>) -> ChatRequest {
        ChatRequest {
            messages: vec![Message::user("hi")],
            reasoning: ReasoningControl { enabled, budget },
            ..Default::default()
        }
    }

    #[test]
    fn reasoning_maps_per_dialect() {
        let b = backend(Dialect::LlamaServer).body(&req(true, Some(512)));
        assert_eq!(b["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(b["thinking_budget_tokens"], 512);
        let b = backend(Dialect::LlamaServer).body(&req(false, Some(512)));
        assert!(b.get("thinking_budget_tokens").is_none());

        let b = backend(Dialect::Openrouter).body(&req(true, Some(512)));
        assert_eq!(b["reasoning"], json!({"max_tokens": 512}));
        let b = backend(Dialect::Openrouter).body(&req(false, None));
        assert_eq!(b["reasoning"], json!({"enabled": false}));

        let b = backend(Dialect::Generic).body(&req(true, Some(512)));
        assert!(b.get("reasoning").is_none() && b.get("chat_template_kwargs").is_none());
    }

    #[test]
    fn history_round_trips_tool_calls_and_reasoning() {
        let mut a = Message::new(Role::Assistant, "");
        a.reasoning = Some("think".into());
        a.tool_calls = vec![ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: json!({"path": "a"}),
        }];
        let r = ChatRequest {
            messages: vec![a, Message::tool_result("c1", "contents")],
            ..Default::default()
        };
        let b = backend(Dialect::LlamaServer).body(&r);
        assert_eq!(b["messages"][0]["reasoning_content"], "think");
        assert_eq!(
            b["messages"][0]["tool_calls"][0]["function"]["arguments"],
            r#"{"path":"a"}"#
        );
        assert_eq!(b["messages"][1]["tool_call_id"], "c1");
    }

    #[test]
    fn a_shared_slot_is_named_to_llama_server_only() {
        let r = ChatRequest {
            slot: Some(1),
            ..Default::default()
        };
        assert_eq!(backend(Dialect::LlamaServer).body(&r)["id_slot"], 1);
        assert!(
            backend(Dialect::Openrouter)
                .body(&r)
                .get("id_slot")
                .is_none()
        );
        let none = ChatRequest::default();
        assert!(
            backend(Dialect::LlamaServer)
                .body(&none)
                .get("id_slot")
                .is_none()
        );
    }

    #[test]
    fn images_go_as_content_parts() {
        let mut m = Message::user("What is this?");
        m.images.push(crate::Image {
            media_type: "image/png".into(),
            data: "AAAA".into(),
        });
        let r = ChatRequest {
            messages: vec![Message::user("plain"), m],
            ..ChatRequest::default()
        };
        let b = backend(Dialect::Openrouter).body(&r);
        assert_eq!(b["messages"][0]["content"], "plain");
        let parts = &b["messages"][1]["content"];
        assert_eq!(parts[0], json!({"type": "text", "text": "What is this?"}));
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,AAAA");
    }

    #[test]
    fn api_base_adds_v1_once() {
        let mut b = backend(Dialect::Openrouter);
        assert_eq!(b.api_base(), "http://127.0.0.1:8080/v1");
        b.base_url = "https://openrouter.ai/api/v1/".into();
        assert_eq!(b.api_base(), "https://openrouter.ai/api/v1");
    }
}
