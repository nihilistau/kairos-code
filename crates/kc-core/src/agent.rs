//! The loop: model turn, tool calls, results, next turn, until the model stops calling tools or a limit
//! is hit. Context is append-only: messages are never rewritten, so every request after the first should
//! reuse the server's KV cache for everything but the newest turn.

use crate::permissions::{Policy, Verdict, suggest_rule};
use crate::runlog::RunLog;
use kc_providers::{
    Backend, ChatRequest, Completion, FinishReason, Message, ReasoningControl, StreamEvent, ToolDef,
};
use kc_tools::{Ctx, Tool};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

pub struct Config {
    pub max_turns: u32,
    /// Stop after this many completion tokens in total.
    pub max_total_tokens: Option<u64>,
    pub reasoning: ReasoningControl,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    /// The model's context window; the run stops before overflowing it (compaction is M3).
    pub context: u32,
    /// Send earlier turns' reasoning back to the model. Off by default: it was two thirds of the context
    /// in the first benchmark run, and dropping it only costs re-prefilling the newest turn.
    pub keep_reasoning: bool,
}

/// What the caller sees while the agent works.
#[derive(Debug, Clone)]
pub enum Event {
    Model(StreamEvent),
    ToolStart {
        name: String,
        summary: String,
    },
    ToolEnd {
        name: String,
        ok: bool,
        preview: String,
    },
    Refused {
        name: String,
        reason: String,
    },
    Warning(String),
    TurnEnd {
        turn: u32,
        completion: Box<Completion>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The model answered without calling a tool.
    Done,
    MaxTurns,
    TokenBudget,
    ContextFull,
    Cancelled,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub requests: u32,
    pub prompt_tokens: u64,
    pub cached_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    /// llama-server's own prefill and decode time, summed.
    pub prefill_ms: f64,
    pub decode_ms: f64,
    pub tool_calls: u32,
    /// Tool runs that failed, plus refused calls.
    pub tool_errors: u32,
    pub refused: u32,
    pub repairs: u32,
    pub cache_warnings: u32,
    pub cost: f64,
    pub wall_s: f64,
}

pub struct Agent {
    backend: Backend,
    tools: Vec<Arc<dyn Tool>>,
    ctx: Arc<Ctx>,
    policy: Policy,
    cfg: Config,
    log: RunLog,
    pub messages: Vec<Message>,
    pub totals: Totals,
    last_prompt: u64,
    /// Prompt + completion tokens of the last request, and the history length when it was sent: the
    /// next prompt is that plus whatever was appended since.
    last_seen: u64,
    seen_len: usize,
    cache_seen: bool,
}

/// Below this many free tokens the loop stops instead of sending another request.
const MIN_ROOM: u64 = 4096;

/// The fixed system prompt. Kept short: every token here is prefilled on the first request of every run.
pub fn system_prompt(ctx: &Ctx) -> String {
    let os = if cfg!(windows) {
        "Windows"
    } else {
        std::env::consts::OS
    };
    let shell = match ctx.shell {
        kc_tools::ShellKind::PowerShell => "PowerShell",
        kc_tools::ShellKind::Bash => "bash",
    };
    format!(
        "You are Kairos Code, a coding agent. You work in {root} on {os}; shell commands run in {shell}.\n\
         Work on your own until the task is done: inspect, edit and run things with the tools. Don't ask the \
         user questions; make reasonable choices and say what you chose.\n\
         - Paths are relative to the project folder.\n\
         - Read a file before editing it. edit needs old_string to match exactly once; prefer it to rewriting \
         whole files.\n\
         - Run tests and commands with shell. Keep output short (quiet flags, head/tail).\n\
         - For multi-step work, keep a todo list.\n\
         - When the task is complete, reply with a short summary and no tool call.",
        root = ctx.root.display()
    )
}

impl Agent {
    pub fn new(backend: Backend, ctx: Ctx, policy: Policy, cfg: Config, log: RunLog) -> Self {
        let tools: Vec<Arc<dyn Tool>> = kc_tools::builtin().into_iter().map(Arc::from).collect();
        let ctx = Arc::new(ctx);
        let messages = vec![Message::system(system_prompt(&ctx))];
        Self {
            backend,
            tools,
            ctx,
            policy,
            cfg,
            log,
            messages,
            totals: Totals::default(),
            last_prompt: 0,
            last_seen: 0,
            seen_len: 0,
            cache_seen: false,
        }
    }

    pub fn cfg_max_turns(&mut self, n: u32) {
        self.cfg.max_turns = n;
    }

    pub fn tool_defs(&self) -> Vec<ToolDef> {
        self.tools
            .iter()
            .map(|t| ToolDef {
                name: t.name().into(),
                description: t.description().into(),
                parameters: t.schema(),
            })
            .collect()
    }

    /// Tokens the next prompt will take: the last request's prompt and output (exact, from usage) plus the
    /// messages appended after it, at 3 characters a token (on the high side for code and logs).
    fn next_prompt_estimate(&self) -> u64 {
        let new: usize = self.messages[self.seen_len.min(self.messages.len())..]
            .iter()
            .filter(|m| self.seen_len == 0 || m.role != kc_providers::Role::Assistant)
            .map(|m| {
                m.content.len()
                    + m.tool_calls
                        .iter()
                        .map(|c| c.name.len() + c.arguments.to_string().len())
                        .sum::<usize>()
            })
            .sum();
        self.last_seen + (new as u64).div_ceil(3)
    }

    fn request(&self) -> ChatRequest {
        ChatRequest {
            messages: self.messages.clone(),
            tools: self.tool_defs(),
            reasoning: self.cfg.reasoning,
            max_tokens: self.cfg.max_tokens,
            temperature: self.cfg.temperature,
            top_p: self.cfg.top_p,
            top_k: self.cfg.top_k,
            min_p: self.cfg.min_p,
        }
    }

    /// Size of the fixed prefix (system prompt + tool schemas): exact on llama-server, else estimated
    /// at 4 characters a token. Returns (tokens, exact).
    pub async fn prefix_tokens(&self) -> (u64, bool) {
        let mut req = self.request();
        req.messages.push(Message::user(""));
        if let Ok(Some(n)) = self.backend.count_prompt_tokens(&req).await {
            return (n, true);
        }
        let chars = self.messages[0].content.len()
            + self
                .tool_defs()
                .iter()
                .map(|t| t.name.len() + t.description.len() + t.parameters.to_string().len())
                .sum::<usize>();
        ((chars / 4) as u64, false)
    }

    /// Adds `task` as a user turn and works until the model stops or a limit is hit. Call again with
    /// the next instruction to continue the same session.
    pub async fn run(
        &mut self,
        task: &str,
        on: &mut (dyn FnMut(Event) + Send),
        cancel: &CancellationToken,
    ) -> Result<StopReason, kc_providers::ProviderError> {
        let started = Instant::now();
        self.messages.push(Message::user(task));
        self.log.write("task", json!({"text": task}));
        let mut turns = 0;
        let stop = loop {
            if cancel.is_cancelled() {
                break StopReason::Cancelled;
            }
            if turns >= self.cfg.max_turns {
                break StopReason::MaxTurns;
            }
            if self
                .cfg
                .max_total_tokens
                .is_some_and(|m| self.totals.completion_tokens >= m)
            {
                break StopReason::TokenBudget;
            }
            let room = u64::from(self.cfg.context).saturating_sub(self.next_prompt_estimate());
            if room < MIN_ROOM {
                break StopReason::ContextFull;
            }
            turns += 1;
            let mut req = self.request();
            // Output gets whatever room is left rather than stopping early to keep a full max_tokens free.
            req.max_tokens = req
                .max_tokens
                .map(|m| m.min(u32::try_from(room).unwrap_or(u32::MAX)));
            let mut fwd = |e: StreamEvent| on(Event::Model(e));
            let c = self.backend.chat(&req, &mut fwd, cancel).await?;
            self.account(turns, &c, on);
            let calls = c.message.tool_calls.clone();
            let finish = c.finish;
            let mut kept = c.message.clone();
            if !self.cfg.keep_reasoning {
                kept.reasoning = None;
            }
            self.messages.push(kept);
            on(Event::TurnEnd {
                turn: turns,
                completion: Box::new(c),
            });
            if finish == FinishReason::Cancelled {
                break StopReason::Cancelled;
            }
            if calls.is_empty() {
                if finish == FinishReason::Length {
                    // Cut off mid-answer: let it carry on.
                    self.messages.push(Message::user("Continue."));
                    continue;
                }
                break StopReason::Done;
            }
            for call in calls {
                let result = self.call_tool(&call.name, &call.arguments, on).await;
                self.messages.push(Message::tool_result(call.id, result));
            }
        };
        self.totals.wall_s += started.elapsed().as_secs_f64();
        self.log.write(
            "stop",
            json!({"reason": stop, "turns": turns, "totals": self.totals}),
        );
        Ok(stop)
    }

    fn account(&mut self, turn: u32, c: &Completion, on: &mut (dyn FnMut(Event) + Send)) {
        let t = &mut self.totals;
        let u = &c.usage;
        t.requests += 1;
        t.prompt_tokens += u.prompt_tokens;
        t.cached_tokens += u.cached_tokens;
        t.completion_tokens += u.completion_tokens;
        t.reasoning_tokens += u.reasoning_tokens.unwrap_or(0);
        t.repairs += c.repairs.len() as u32;
        t.cost += u.cost.unwrap_or(0.0);
        if let Some(s) = &c.server_timings {
            t.prefill_ms += s.prompt_ms;
            t.decode_ms += s.predicted_ms;
        }
        // Append-only context: everything sent last time is a prefix of this request, so it should all
        // be cached. A drop means something rewrote history or the server evicted the slot.
        if u.cached_tokens > 0 {
            self.cache_seen = true;
        }
        let expected = self.last_prompt;
        let hit = if u.prompt_tokens > 0 {
            u.cached_tokens as f64 / u.prompt_tokens as f64
        } else {
            0.0
        };
        // Only where cache counts are exact (llama-server's timings); cloud providers cache in blocks and
        // report partial hits that aren't a bug.
        let exact = c.server_timings.is_some();
        if exact
            && self.cache_seen
            && expected > 0
            && (u.cached_tokens as f64) < 0.9 * expected as f64
        {
            t.cache_warnings += 1;
            let msg = format!(
                "cache hit dropped on turn {turn}: {} cached of {} prompt tokens, expected at least {}",
                u.cached_tokens, u.prompt_tokens, expected
            );
            self.log.write(
                "cache_warning",
                json!({"turn": turn, "cached": u.cached_tokens, "expected": expected}),
            );
            on(Event::Warning(msg));
        }
        self.last_prompt = u.prompt_tokens;
        self.last_seen = u.prompt_tokens + u.completion_tokens;
        self.seen_len = self.messages.len();
        self.log.write(
            "request",
            json!({
                "turn": turn,
                "finish": c.finish,
                "usage": u,
                "cache_hit": hit,
                "ttft_s": c.timing.ttft.as_secs_f64(),
                "total_s": c.timing.total.as_secs_f64(),
                "prefill_tps": c.prefill_tps(),
                "decode_tps": c.decode_tps(),
                "server": c.server_timings.as_ref().map(|s| json!({
                    "prompt_n": s.prompt_n, "cache_n": s.cache_n, "prompt_ms": s.prompt_ms,
                    "predicted_n": s.predicted_n, "predicted_ms": s.predicted_ms})),
                "repairs": c.repairs,
                "reasoning_capped": c.reasoning_capped,
                "text": c.message.content,
                "tool_calls": c.message.tool_calls,
            }),
        );
    }

    async fn call_tool(
        &mut self,
        name: &str,
        args: &Value,
        on: &mut (dyn FnMut(Event) + Send),
    ) -> String {
        self.totals.tool_calls += 1;
        let Some(tool) = self.tools.iter().find(|t| t.name() == name).cloned() else {
            self.totals.tool_errors += 1;
            return format!("error: no tool named {name:?}");
        };
        let decision = self.policy.check(tool.as_ref(), args);
        self.log.write(
            "permission",
            json!({"tool": name, "args": args, "decision": decision}),
        );
        if decision.verdict != Verdict::Allow {
            // Headless: there's nobody to ask, so "ask" refuses too.
            self.totals.refused += 1;
            self.totals.tool_errors += 1;
            let hint = match (decision.verdict, suggest_rule(tool.as_ref(), args)) {
                (Verdict::Ask, Some(r)) => format!(" (the user can allow it with the rule {r})"),
                _ => String::new(),
            };
            on(Event::Refused {
                name: name.into(),
                reason: decision.reason.clone(),
            });
            return format!(
                "not permitted: {}{hint}. Try another way or finish without it.",
                decision.reason
            );
        }
        let summary = summarize(name, args);
        on(Event::ToolStart {
            name: name.into(),
            summary: summary.clone(),
        });
        let t0 = Instant::now();
        let ctx = self.ctx.clone();
        let args2 = args.clone();
        let res = tokio::task::spawn_blocking(move || tool.run(&args2, &ctx))
            .await
            .unwrap_or_else(|e| Err(format!("tool panicked: {e}")));
        let ms = t0.elapsed().as_millis() as u64;
        let (ok, text) = match res {
            Ok(t) => (true, t),
            Err(e) => {
                self.totals.tool_errors += 1;
                (false, format!("error: {e}"))
            }
        };
        self.log.write(
            "tool",
            json!({"tool": name, "summary": summary, "ok": ok, "ms": ms, "chars": text.len(),
                   "output": kc_tools::clip(&text, 2000)}),
        );
        on(Event::ToolEnd {
            name: name.into(),
            ok,
            preview: kc_tools::clip(&text, 300),
        });
        text
    }
}

/// One line describing a call, for logs and the terminal.
pub fn summarize(name: &str, args: &Value) -> String {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
    let one = match name {
        "read" | "write" | "edit" => s("path").to_owned(),
        "glob" => s("pattern").to_owned(),
        "grep" => format!("{} {}", s("pattern"), s("path")),
        "shell" => s("command").to_owned(),
        "todo" => format!(
            "{} items",
            args.get("todos")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        ),
        _ => args.to_string(),
    };
    let one = one.lines().next().unwrap_or("").to_owned();
    kc_tools::clip(one.trim(), 160)
}
