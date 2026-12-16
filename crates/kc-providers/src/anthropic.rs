//! Anthropic Messages API (also served by llama-server at `/v1/messages`).

use crate::openai::truncate;
use crate::repair::{RawArgs, RawCall, repair_call};
use crate::stream::{Clock, collect_sse};
use crate::types::*;
use crate::{LlamaTimings, ProviderError};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

pub struct Anthropic {
    pub http: reqwest::Client,
    pub base_url: String,
    pub model: String,
    pub key: Option<String>,
}

const DEFAULT_MAX_TOKENS: u32 = 8192;

impl Anthropic {
    fn official(&self) -> bool {
        self.base_url.contains("anthropic.com")
    }

    pub fn body(&self, req: &ChatRequest) -> Value {
        let system: Vec<&str> = req
            .messages
            .iter()
            .filter(|m| m.role == Role::System)
            .map(|m| m.content.as_str())
            .collect();
        let mut messages: Vec<Value> = Vec::new();
        for m in req.messages.iter().filter(|m| m.role != Role::System) {
            let (role, blocks) = blocks(m);
            // Consecutive same-role turns (several tool results) merge into one message.
            if let Some(last) = messages.last_mut()
                && last["role"] == role
            {
                last["content"]
                    .as_array_mut()
                    .expect("array")
                    .extend(blocks);
                continue;
            }
            messages.push(json!({"role": role, "content": blocks}));
        }
        let mut max_tokens = req.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
        let mut b = Map::new();
        b.insert("model".into(), json!(self.model));
        b.insert("stream".into(), json!(true));
        b.insert("messages".into(), Value::Array(messages));
        if !system.is_empty() {
            b.insert("system".into(), json!(system.join("\n\n")));
        }
        if !req.tools.is_empty() {
            let tools: Vec<Value> = req
                .tools
                .iter()
                .map(|t| json!({"name": t.name, "description": t.description, "input_schema": t.parameters}))
                .collect();
            b.insert("tools".into(), Value::Array(tools));
        }
        let r = req.reasoning;
        if r.enabled {
            let mut budget = r.budget.unwrap_or(max_tokens / 2);
            if self.official() {
                budget = budget.max(1024); // the API's minimum
            }
            if max_tokens <= budget {
                max_tokens = budget + 4096;
            }
            b.insert(
                "thinking".into(),
                json!({"type": "enabled", "budget_tokens": budget}),
            );
        } else {
            // Extended thinking only allows the default sampler.
            if let Some(t) = req.temperature {
                b.insert("temperature".into(), json!(t));
            }
            if let Some(p) = req.top_p {
                b.insert("top_p".into(), json!(p));
            }
            if let Some(k) = req.top_k {
                b.insert("top_k".into(), json!(k));
            }
        }
        b.insert("max_tokens".into(), json!(max_tokens));
        Value::Object(b)
    }

    pub async fn chat(
        &self,
        req: &ChatRequest,
        on_event: &mut (dyn FnMut(StreamEvent) + Send),
        cancel: &CancellationToken,
    ) -> Result<Completion, ProviderError> {
        let base = self.base_url.trim_end_matches('/');
        let url = if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        };
        let mut rb = self
            .http
            .post(url)
            .header("anthropic-version", "2023-06-01")
            .json(&self.body(req));
        if let Some(k) = &self.key {
            rb = rb.header("x-api-key", k);
        }
        let mut clock = Clock::start();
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
        let finished = collect_sse(resp, cancel, |ev| {
            let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
                return true;
            };
            for e in acc.push(&v) {
                clock.token();
                on_event(e);
            }
            acc.error.is_none() && v["type"] != "message_stop"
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
        Ok(c)
    }
}

fn blocks(m: &Message) -> (&'static str, Vec<Value>) {
    match m.role {
        Role::Tool => (
            "user",
            vec![json!({"type": "tool_result",
                "tool_use_id": m.tool_call_id.clone().unwrap_or_default(), "content": m.content})],
        ),
        Role::Assistant => {
            let mut v = Vec::new();
            // llama-server and qwen4 serve turn this back into `reasoning_content` and re-render
            // `<think>…</think>`. Without it the next prompt diverges at this turn.
            if let Some(r) = &m.reasoning {
                v.push(json!({"type": "thinking", "thinking": r, "signature": ""}));
            }
            if !m.content.is_empty() {
                v.push(json!({"type": "text", "text": m.content}));
            }
            for c in &m.tool_calls {
                v.push(
                    json!({"type": "tool_use", "id": c.id, "name": c.name, "input": c.arguments}),
                );
            }
            ("assistant", v)
        }
        _ => {
            let mut v = vec![json!({"type": "text", "text": m.content})];
            for i in &m.images {
                v.push(json!({"type": "image", "source":
                    {"type": "base64", "media_type": i.media_type, "data": i.data}}));
            }
            ("user", v)
        }
    }
}

#[derive(Debug, Default)]
struct Block {
    kind: String,
    id: String,
    name: String,
    text: String,
}

#[derive(Debug, Default)]
pub struct Accumulator {
    blocks: Vec<Block>,
    stop: Option<String>,
    usage: Usage,
    timings: Option<LlamaTimings>,
    error: Option<String>,
}

impl Accumulator {
    pub fn push(&mut self, v: &Value) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        let n = |p: &str| v.pointer(p).and_then(Value::as_u64);
        match v["type"].as_str().unwrap_or("") {
            "message_start" => {
                let input = n("/message/usage/input_tokens").unwrap_or(0);
                let read = n("/message/usage/cache_read_input_tokens").unwrap_or(0);
                let created = n("/message/usage/cache_creation_input_tokens").unwrap_or(0);
                self.usage.prompt_tokens = input + read + created;
                self.usage.cached_tokens = read;
            }
            "content_block_start" => {
                let b = &v["content_block"];
                let kind = b["type"].as_str().unwrap_or("").to_owned();
                let block = Block {
                    id: b["id"].as_str().unwrap_or("").to_owned(),
                    name: b["name"].as_str().unwrap_or("").to_owned(),
                    text: String::new(),
                    kind,
                };
                if block.kind == "tool_use" {
                    out.push(StreamEvent::ToolCallStart {
                        name: block.name.clone(),
                    });
                }
                let idx = v["index"].as_u64().unwrap_or(self.blocks.len() as u64) as usize;
                while self.blocks.len() < idx {
                    self.blocks.push(Block::default());
                }
                self.blocks.insert(idx.min(self.blocks.len()), block);
            }
            "content_block_delta" => {
                let idx = v["index"].as_u64().unwrap_or(0) as usize;
                let d = &v["delta"];
                let (piece, ev): (Option<&str>, fn(String) -> StreamEvent) =
                    match d["type"].as_str() {
                        Some("thinking_delta") => (d["thinking"].as_str(), StreamEvent::Reasoning),
                        Some("text_delta") => (d["text"].as_str(), StreamEvent::Text),
                        Some("input_json_delta") => (d["partial_json"].as_str(), |_| {
                            StreamEvent::Text(String::new())
                        }),
                        _ => (None, StreamEvent::Text),
                    };
                if let (Some(p), Some(b)) = (piece, self.blocks.get_mut(idx)) {
                    b.text.push_str(p);
                    if b.kind != "tool_use" && !p.is_empty() {
                        out.push(ev(p.to_owned()));
                    }
                }
            }
            "message_delta" => {
                if let Some(s) = v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    self.stop = Some(s.to_owned());
                }
                if let Some(o) = n("/usage/output_tokens") {
                    self.usage.completion_tokens = o;
                }
                if let Some(t) = LlamaTimings::from_response(v) {
                    self.timings = Some(t);
                }
            }
            "error" => self.error = Some(v["error"].to_string()),
            _ => {}
        }
        out
    }

    pub fn finish(self, tools: &[ToolDef]) -> Completion {
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut calls = Vec::new();
        let mut repairs = Vec::new();
        for b in self.blocks {
            match b.kind.as_str() {
                "text" => text.push_str(&b.text),
                "thinking" => reasoning.push_str(&b.text),
                "tool_use" => {
                    let raw = RawCall {
                        name: b.name.clone(),
                        arguments: RawArgs::Text(b.text),
                    };
                    match repair_call(raw, tools, &mut repairs) {
                        Some((name, arguments)) => calls.push(ToolCall {
                            id: b.id,
                            name,
                            arguments,
                        }),
                        None => {
                            repairs.push(format!("dropped a call to unknown tool {:?}", b.name))
                        }
                    }
                }
                _ => {}
            }
        }
        let mut usage = self.usage;
        if let Some(t) = &self.timings {
            usage.prompt_tokens = t.prompt_n + t.cache_n;
            usage.cached_tokens = t.cache_n;
        }
        Completion {
            message: Message {
                role: Role::Assistant,
                content: text,
                reasoning: (!reasoning.is_empty()).then_some(reasoning),
                tool_calls: calls,
                tool_call_id: None,
                images: Vec::new(),
            },
            finish: self
                .stop
                .as_deref()
                .map_or(FinishReason::Other, FinishReason::parse),
            usage,
            timing: Timing::default(),
            server_timings: self.timings,
            repairs,
            reasoning_capped: false,
        }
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

    #[test]
    fn images_go_as_base64_blocks() {
        let a = Anthropic {
            http: reqwest::Client::new(),
            base_url: "https://api.anthropic.com".into(),
            model: "m".into(),
            key: None,
        };
        let mut m = Message::user("What is this?");
        m.images.push(crate::Image {
            media_type: "image/png".into(),
            data: "AAAA".into(),
        });
        let b = a.body(&ChatRequest {
            messages: vec![m],
            ..ChatRequest::default()
        });
        let blocks = &b["messages"][0]["content"];
        assert_eq!(blocks[0]["text"], "What is this?");
        assert_eq!(
            blocks[1],
            json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}})
        );
    }

    #[test]
    fn tool_results_merge_and_system_is_lifted() {
        let a = Anthropic {
            http: reqwest::Client::new(),
            base_url: "https://api.anthropic.com".into(),
            model: "m".into(),
            key: None,
        };
        let mut asst = Message::new(Role::Assistant, "");
        asst.tool_calls = vec![
            ToolCall {
                id: "a".into(),
                name: "x".into(),
                arguments: json!({}),
            },
            ToolCall {
                id: "b".into(),
                name: "x".into(),
                arguments: json!({}),
            },
        ];
        let req = ChatRequest {
            messages: vec![
                Message::system("sys"),
                Message::user("go"),
                asst,
                Message::tool_result("a", "1"),
                Message::tool_result("b", "2"),
            ],
            reasoning: ReasoningControl {
                enabled: true,
                budget: Some(100),
            },
            max_tokens: Some(500),
            temperature: Some(0.6),
            ..Default::default()
        };
        let b = a.body(&req);
        assert_eq!(b["system"], "sys");
        assert_eq!(b["messages"].as_array().unwrap().len(), 3);
        assert_eq!(b["messages"][2]["content"].as_array().unwrap().len(), 2);
        assert_eq!(b["thinking"]["budget_tokens"], 1024);
        assert_eq!(b["max_tokens"], 1024 + 4096);
        assert!(b.get("temperature").is_none());
    }

    #[test]
    fn reasoning_is_a_thinking_block_ahead_of_the_text() {
        let a = Anthropic {
            http: reqwest::Client::new(),
            base_url: "http://127.0.0.1:8080".into(),
            model: "m".into(),
            key: None,
        };
        let mut asst = Message::new(Role::Assistant, "done");
        asst.reasoning = Some("look".into());
        asst.tool_calls = vec![ToolCall {
            id: "t1".into(),
            name: "read".into(),
            arguments: json!({}),
        }];
        let b = a.body(&ChatRequest {
            messages: vec![Message::user("go"), asst],
            ..ChatRequest::default()
        });
        assert_eq!(
            b["messages"][1]["content"],
            json!([
                {"type": "thinking", "thinking": "look", "signature": ""},
                {"type": "text", "text": "done"},
                {"type": "tool_use", "id": "t1", "name": "read", "input": {}}
            ])
        );
    }
}
