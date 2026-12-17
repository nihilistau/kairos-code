//! The loop: model turn, tool calls, results, next turn, until the model stops calling tools or a limit
//! is hit. Context is append-only: messages are never rewritten, so every request after the first should
//! reuse the server's KV cache for everything but the newest turn. The one exception is compaction, a
//! deliberate and rare event that replaces history with a summary.

use crate::instructions::Instructions;
use crate::permissions::{Decision, Policy, Verdict, suggest_rule};
use crate::runlog::RunLog;
use crate::session::SessionStore;
use crate::slots::SlotManager;
use kc_config::settings::{self, List, Mode, Rule, Source};
use kc_providers::{
    Backend, ChatRequest, Completion, FinishReason, Message, ReasoningControl, Role, StreamEvent,
    ToolDef,
};
use kc_tools::{Ctx, Tool};
use serde::Serialize;
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub struct Config {
    pub max_turns: u32,
    /// Stop after this many completion tokens in total.
    pub max_total_tokens: Option<u64>,
    /// Reasoning for execution turns.
    pub reasoning: ReasoningControl,
    /// Reasoning while the mode is `plan`; falls back to `reasoning`. Think in planning turns, act in
    /// execution turns.
    pub plan_reasoning: Option<ReasoningControl>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    /// The model's context window; the run compacts or stops before overflowing it.
    pub context: u32,
    /// Send earlier turns' reasoning back to the model. Off by default: it was two thirds of the context
    /// in the first benchmark run, and dropping it only costs re-prefilling the newest turn on llama-server
    /// (`qwen4 serve` caches the prompt, not the reply, so it costs nothing there). When on, compaction
    /// drops it from every kept turn but the newest.
    pub keep_reasoning: bool,
    /// Compact when the next prompt would pass this fraction of the context. 0 turns compaction off.
    pub compact_at: f32,
    /// Project instructions, added to the system prompt.
    pub instructions: Option<Instructions>,
    /// The skill index and memory indexes (`knowledge::Knowledge::prompt`), added to the system prompt.
    pub knowledge: Option<String>,
    /// What this agent is for in a team (orchestrator, worker, reviewer), added to the system prompt.
    pub role_note: Option<String>,
    /// After this fraction of `max_turns`, tell the agent once how many turns are left. 0 is off; teams
    /// turn it on, solo runs leave it off.
    pub turn_nudge_at: f32,
    /// End each turn's last tool result with one line: the turn and its limit, how full the context is, the
    /// time so far. Appended, so the cached prefix is untouched.
    pub meter: bool,
    /// Writes outside this folder (relative to the project root) are refused: a team's orchestrator keeps
    /// to `.kc/` and sends code changes to workers. None: no limit beyond the permissions.
    pub writes_under: Option<std::path::PathBuf>,
    /// What a refused write says, instead of the orchestrator's "delegate it" note.
    pub writes_note: Option<String>,
    /// Stop the run as stalled once this many points of repeated work have built up: a call that returned
    /// what it returned before is 1, a pointed-out circle of calls is 3. 0 is off; teams turn it on for
    /// subagents, whose orchestrator can change the approach.
    pub stall_after: u32,
}

impl Config {
    /// A profile's defaults: its sampler, context and reasoning; planning turns think with its budget.
    pub fn from_profile(p: &kc_config::profile::Profile) -> Self {
        let reasoning = ReasoningControl {
            enabled: p.reasoning.thinking,
            budget: p.reasoning.budget,
        };
        Self {
            reasoning,
            plan_reasoning: Some(ReasoningControl {
                enabled: true,
                budget: reasoning.budget.or(Some(8000)),
            }),
            max_tokens: p.sampler.max_tokens,
            temperature: p.sampler.temperature,
            top_p: p.sampler.top_p,
            top_k: p.sampler.top_k,
            min_p: p.sampler.min_p,
            context: p.context,
            ..Self::default()
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_turns: DEFAULT_TURNS,
            max_total_tokens: None,
            reasoning: ReasoningControl::default(),
            plan_reasoning: None,
            max_tokens: None,
            temperature: None,
            top_p: None,
            top_k: None,
            min_p: None,
            context: 32768,
            keep_reasoning: false,
            compact_at: DEFAULT_COMPACT_AT,
            instructions: None,
            knowledge: None,
            role_note: None,
            turn_nudge_at: 0.0,
            meter: false,
            writes_under: None,
            writes_note: None,
            stall_after: 0,
        }
    }
}

pub type ToolFuture = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// A tool that waits on something other than the disk or a process: another agent, a person. Always
/// allowed by the permission policy (it acts only on the agent's own team), run on the async runtime.
pub trait AsyncTool: Send + Sync {
    fn def(&self) -> ToolDef;
    fn call(&self, args: Value, cancel: CancellationToken) -> ToolFuture;
}

/// Money spent on cloud models, shared by every agent in a team, with an optional cap.
#[derive(Debug, Default)]
pub struct Spend {
    pub used: Mutex<f64>,
    pub cap: Option<f64>,
}

impl Spend {
    pub fn add(&self, d: f64) {
        *self.used.lock().expect("spend lock") += d;
    }
    pub fn used(&self) -> f64 {
        *self.used.lock().expect("spend lock")
    }
    pub fn over(&self) -> bool {
        self.cap.is_some_and(|c| self.used() >= c)
    }
}

/// See `docs/decisions.md` ("Compaction threshold") for how this was picked.
pub const DEFAULT_COMPACT_AT: f32 = 0.75;

/// Model requests a session may make before it stops, unless `--max-turns` says otherwise. 60 cut the spreadsheet
/// benchmark short (the 2026-12-17 harness comparison: 68.5/75 mean at 60, 72/75 with 153 requests used).
pub const DEFAULT_TURNS: u32 = 200;

/// What the caller sees while the agent works.
#[derive(Debug, Clone)]
pub enum Event {
    Model(StreamEvent),
    ToolStart {
        name: String,
        summary: String,
        args: Value,
    },
    ToolEnd {
        name: String,
        ok: bool,
        preview: String,
    },
    Refused {
        name: String,
        /// What the call was for, as the tool line would show it.
        summary: String,
        reason: String,
    },
    Warning(String),
    Info(String),
    /// A message the user typed while the agent was working went into the conversation.
    Steered(String),
    Compacting,
    Compacted {
        /// Estimated prompt tokens before and after.
        before: u64,
        after: u64,
        summary_tokens: u64,
        secs: f64,
    },
    TurnEnd {
        turn: u32,
        completion: Box<Completion>,
    },
}

/// A tool call that needs the user's go-ahead.
#[derive(Debug)]
pub struct Approval {
    pub tool: String,
    pub summary: String,
    pub args: Value,
    /// Why the policy asks.
    pub reason: String,
    /// A rule that would allow calls like this one, for "always".
    pub suggestion: Option<String>,
    pub reply: oneshot::Sender<Answer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Once,
    /// Allow, and add this rule to the project settings.
    Always(String),
    /// Refuse, with an optional note for the model.
    Deny(Option<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// The model answered without calling a tool.
    Done,
    MaxTurns,
    TokenBudget,
    /// The team's cloud spending cap was reached.
    SpendCap,
    ContextFull,
    /// Going in circles: `Config::stall_after` points of repeated calls.
    Stalled,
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
    /// Tool calls that returned the same as the same call before.
    pub repeats: u32,
    pub cache_warnings: u32,
    pub compactions: u32,
    /// Requests a tool made to another model of its own (the vision profile behind `desktop_look`,
    /// `image_look`, a render's `question`). Their tokens and cost are the run's too.
    pub vision_requests: u32,
    pub vision_prompt_tokens: u64,
    pub vision_completion_tokens: u64,
    pub cost: f64,
    pub wall_s: f64,
}

impl Totals {
    /// Adds another agent's numbers (a team's subagents into the orchestrator's, for one summary row).
    pub fn add(&mut self, o: &Totals) {
        self.requests += o.requests;
        self.prompt_tokens += o.prompt_tokens;
        self.cached_tokens += o.cached_tokens;
        self.completion_tokens += o.completion_tokens;
        self.reasoning_tokens += o.reasoning_tokens;
        self.prefill_ms += o.prefill_ms;
        self.decode_ms += o.decode_ms;
        self.tool_calls += o.tool_calls;
        self.tool_errors += o.tool_errors;
        self.refused += o.refused;
        self.repairs += o.repairs;
        self.repeats += o.repeats;
        self.cache_warnings += o.cache_warnings;
        self.compactions += o.compactions;
        self.vision_requests += o.vision_requests;
        self.vision_prompt_tokens += o.vision_prompt_tokens;
        self.vision_completion_tokens += o.vision_completion_tokens;
        self.cost += o.cost;
    }

    /// Requests tools made to another model (see [`kc_tools::SideUsage`]).
    pub fn add_side(&mut self, s: kc_tools::SideSpend) {
        self.vision_requests += s.requests;
        self.vision_prompt_tokens += s.prompt_tokens;
        self.vision_completion_tokens += s.completion_tokens;
        self.cost += s.cost;
    }
}

pub struct Agent {
    backend: Backend,
    tools: Vec<Arc<dyn Tool>>,
    ctx: Arc<Ctx>,
    policy: Policy,
    cfg: Config,
    log: RunLog,
    session: Option<SessionStore>,
    approver: Option<mpsc::UnboundedSender<Approval>>,
    steer: Arc<Mutex<Vec<String>>>,
    /// Names this agent to the slot manager and in logs.
    pub id: String,
    slots: Option<Arc<SlotManager>>,
    /// A warning from the slot manager (parking turned off), for the next turn to report.
    slot_notice: Option<String>,
    async_tools: Vec<Arc<dyn AsyncTool>>,
    extra_tools: Vec<Arc<dyn Tool>>,
    spend: Option<Arc<Spend>>,
    pub messages: Vec<Message>,
    pub totals: Totals,
    last_prompt: u64,
    /// Prompt + completion tokens of the last request, and the history length when it was sent: the
    /// next prompt is that plus whatever was appended since.
    last_seen: u64,
    seen_len: usize,
    cache_seen: bool,
    /// A compaction left the history over the threshold, so automatic compaction would only repeat itself.
    auto_compact_off: bool,
    /// The current task and anything steered into it, kept verbatim across compaction.
    last_task: String,
    /// Tool calls since the last compaction: call (name and arguments) to (times, hash of the result).
    calls_seen: std::collections::HashMap<String, (u32, u64)>,
    /// How often each command was killed at its timeout, whatever timeout it asked for.
    timed_out: std::collections::HashMap<String, u32>,
    /// Hashes of the newest calls (name and arguments), for spotting a run going in a circle.
    recent_calls: Vec<u64>,
    /// When this agent was made, for the meter.
    born: Instant,
    /// Points of repeated work so far (see `Config::stall_after`).
    stall_points: u32,
}

/// Below this many free tokens the loop stops instead of sending another request.
const MIN_ROOM: u64 = 4096;
/// Output cap for a compaction summary. Decoding it is most of what a compaction costs (~22 tok/s locally).
const SUMMARY_MAX: u32 = 2048;
/// Most history kept verbatim after a compaction, in estimated tokens; never more than a quarter of the
/// compaction threshold, so the result is well under it.
const TAIL_TOKENS: u64 = 8000;

/// The turn after which the budget note goes out, if any: `at` of the way through, never the last turn.
pub fn nudge_turn(max_turns: u32, at: f32) -> Option<u32> {
    (at > 0.0 && at < 1.0 && max_turns >= 4)
        .then(|| ((max_turns as f32 * at).ceil() as u32).clamp(1, max_turns - 1))
}

/// The budget note: how many turns are left and what to do with them.
pub fn turn_nudge(left: u32, max_turns: u32) -> String {
    format!(
        "{left} of your {max_turns} turns are left. Finish what the task asks: run its check, fix what fails, then          stop and give your final answer. Don't start work the task didn't ask for."
    )
}

/// The line that ends a turn when `Config::meter` is on.
pub fn meter_line(turn: u32, max_turns: u32, used: u64, context: u32, secs: u64) -> String {
    let pct = if context == 0 {
        0
    } else {
        (used * 100 / u64::from(context)).min(100)
    };
    let time = if secs >= 60 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    };
    format!("[turn {turn} of {max_turns} | context {pct}% full | {time} so far]")
}

/// The longest circle of calls the agent is told about.
const MAX_CYCLE: usize = 12;

/// A call without the timeout it asked for, so the same command with a longer timeout is the same call.
fn timeout_key(name: &str, args: &Value) -> String {
    let mut a = args.clone();
    if let Some(o) = a.as_object_mut() {
        o.remove("timeout_s");
    }
    format!("{name} {a}")
}

/// The length of a circle the newest calls close: the smallest p (2 to `MAX_CYCLE`) whose last p calls
/// are the p before them again, in order. A single call made twice is `note_repeat`'s business.
pub fn cycle_period(calls: &[u64]) -> Option<usize> {
    let n = calls.len();
    (2..=MAX_CYCLE).find(|&p| n >= 2 * p && calls[n - p..] == calls[n - 2 * p..n - p])
}

const EMPTY_TURN_NUDGE: &str = "Your last turn ended with no answer and no tool call. Carry on with the task: \
call a tool, or if the task is done, give your final answer.";

const COMPACT_PROMPT: &str = "Pause the task. The earlier messages are about to be removed to free context, \
and you will continue from a summary. Write that summary now: the task and every constraint the user gave; \
what has been done (files created or changed, commands run and what they showed); decisions made and why; the \
current state and what is left to do, in order; exact paths, names and error messages that matter. Reply with \
the summary only, as plain text, in under 400 words. Do not call tools.";

/// The fixed system prompt. Kept short: every token here is prefilled on the first request of every run.
pub fn system_prompt(
    ctx: &Ctx,
    instructions: Option<&Instructions>,
    knowledge: Option<&str>,
    role_note: Option<&str>,
) -> String {
    let os = if cfg!(windows) {
        "Windows"
    } else {
        std::env::consts::OS
    };
    let shell = match ctx.shell {
        kc_tools::ShellKind::PowerShell => "PowerShell",
        kc_tools::ShellKind::Bash => "bash",
    };
    let mut s = format!(
        "You are Kairos Code, a coding agent. You work in {root} on {os}; shell commands run in {shell}.\n\
         Work on your own until the task is done: inspect, edit and run things with the tools. Don't ask the \
         user questions; make reasonable choices and say what you chose.\n\
         - Paths are relative to the project folder.\n\
         - Read a file before editing it. edit needs old_string to match exactly once; prefer it to rewriting \
         whole files.\n\
         - In large files, grep for what you need and read just those lines (offset/limit).\n\
         - Run tests and commands with shell. Keep output short (quiet flags, head/tail).\n\
         - For multi-step work, keep a todo list.\n\
         - When the task is complete, reply with a short summary and no tool call.",
        root = ctx.root.display()
    );
    if let Some(r) = role_note {
        s.push_str(
            "

",
        );
        s.push_str(r);
    }
    if let Some(i) = instructions {
        s.push_str(&format!(
            "\n\nProject instructions (from {}):\n{}",
            i.file, i.text
        ));
    }
    if let Some(k) = knowledge {
        s.push_str("\n\n");
        s.push_str(k);
    }
    s
}

/// Approximate tokens of a message, at 3 characters a token (on the high side for code and logs).
fn est_tokens(m: &Message) -> u64 {
    let chars = m.content.len()
        + m.reasoning.as_deref().map_or(0, str::len)
        + m.tool_calls
            .iter()
            .map(|c| c.name.len() + c.arguments.to_string().len())
            .sum::<usize>();
    (chars as u64).div_ceil(3)
}

/// With `keep_reasoning` on, compaction drops reasoning from every assistant turn in the kept tail but
/// the newest. Compaction rewrites the prefix anyway, so this is the one place it costs no extra miss.
fn fold_tail_reasoning(tail: &mut [Message]) {
    let Some(last) = tail.iter().rposition(|m| m.role == Role::Assistant) else {
        return;
    };
    for m in tail[..last]
        .iter_mut()
        .filter(|m| m.role == Role::Assistant)
    {
        m.reasoning = None;
    }
}

impl Agent {
    pub fn new(backend: Backend, ctx: Ctx, policy: Policy, cfg: Config, log: RunLog) -> Self {
        let tools: Vec<Arc<dyn Tool>> = kc_tools::builtin_for(&ctx.root)
            .into_iter()
            .map(Arc::from)
            .collect();
        let ctx = Arc::new(ctx);
        let messages = vec![Message::system(system_prompt(
            &ctx,
            cfg.instructions.as_ref(),
            cfg.knowledge.as_deref(),
            cfg.role_note.as_deref(),
        ))];
        Self {
            backend,
            tools,
            ctx,
            policy,
            cfg,
            log,
            session: None,
            approver: None,
            steer: Arc::default(),
            id: "main".into(),
            slots: None,
            slot_notice: None,
            async_tools: Vec::new(),
            extra_tools: Vec::new(),
            spend: None,
            messages,
            totals: Totals::default(),
            last_prompt: 0,
            last_seen: 0,
            seen_len: 0,
            cache_seen: false,
            auto_compact_off: false,
            last_task: String::new(),
            calls_seen: Default::default(),
            timed_out: Default::default(),
            recent_calls: Vec::new(),
            born: Instant::now(),
            stall_points: 0,
        }
    }

    /// Records the conversation to a session file from here on, starting with what's already in it.
    pub fn attach_session(&mut self, mut s: SessionStore, write_existing: bool) {
        if write_existing {
            for m in &self.messages {
                s.message(m);
            }
        }
        self.session = Some(s);
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session.as_ref().map(|s| s.id.as_str())
    }

    /// Continues a saved conversation. The saved system prompt is kept as it was, so the prefix still
    /// matches what the server may have cached.
    pub fn resume(&mut self, messages: Vec<Message>) {
        if messages.first().is_some_and(|m| m.role == Role::System) {
            self.messages = messages;
        } else {
            self.messages.truncate(1);
            self.messages.extend(messages);
        }
        self.last_task = self
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| m.content.clone())
            .unwrap_or_default();
        self.last_prompt = 0;
        self.last_seen = 0;
        self.seen_len = 0;
    }

    /// Takes turns on a shared llama-server slot with the other agents using `slots`.
    pub fn set_slots(&mut self, slots: Arc<SlotManager>) {
        self.slots = Some(slots);
    }

    /// This agent is done with the shared slot: its KV is dropped rather than parked.
    pub async fn leave_slot(&self) {
        if let Some(s) = &self.slots {
            s.retire(&self.id).await;
        }
    }

    /// Adds tools beyond the built-in ones (MCP servers'). They are permission-checked like the rest and come
    /// after the built-ins, so the prefix stays the same from one request to the next.
    pub fn add_tools(&mut self, tools: &[Arc<dyn Tool>]) {
        self.tools.extend(tools.iter().cloned());
        self.extra_tools.extend(tools.iter().cloned());
    }

    /// The tools added with `add_tools`, for subagents.
    pub fn extra_tools(&self) -> &[Arc<dyn Tool>] {
        &self.extra_tools
    }

    pub fn add_async_tool(&mut self, t: Arc<dyn AsyncTool>) {
        self.async_tools.push(t);
    }

    pub fn set_spend(&mut self, s: Arc<Spend>) {
        self.spend = Some(s);
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    /// The slot for one request; None without a shared slot. A cold slot means the next prompt re-prefills,
    /// so the cache check is skipped for it.
    async fn take_slot(&mut self) -> Option<crate::slots::SlotGuard> {
        let s = self.slots.clone()?;
        let mut g = s.acquire(&self.id, &self.backend).await;
        if g.cold {
            self.last_prompt = 0;
        }
        if let Some(n) = g.notice.take() {
            self.slot_notice = Some(n);
        }
        Some(g)
    }

    /// Tool calls that need approval go to this channel instead of being refused.
    pub fn set_approver(&mut self, tx: mpsc::UnboundedSender<Approval>) {
        self.approver = Some(tx);
    }

    /// Messages pushed here while the agent works are added as user turns before its next request.
    pub fn steering(&self) -> Arc<Mutex<Vec<String>>> {
        self.steer.clone()
    }

    /// Sets the skill and memory section and rebuilds the system prompt with it. Only before the first
    /// request: afterwards it would change the cached prefix.
    pub fn cfg_knowledge(&mut self, section: Option<String>) {
        self.cfg.knowledge = section;
        self.messages[0] = Message::system(system_prompt(
            &self.ctx,
            self.cfg.instructions.as_ref(),
            self.cfg.knowledge.as_deref(),
            self.cfg.role_note.as_deref(),
        ));
    }

    pub fn cfg_meter(&mut self, on: bool) {
        self.cfg.meter = on;
    }

    pub fn cfg_max_turns(&mut self, n: u32) {
        self.cfg.max_turns = n;
    }

    pub fn cfg_turn_nudge_at(&mut self, at: f32) {
        self.cfg.turn_nudge_at = at;
    }

    pub fn cfg_writes_under(&mut self, dir: Option<std::path::PathBuf>) {
        self.cfg.writes_under = dir;
    }

    /// Why a write falls outside `writes_under`, if it does.
    fn outside_scope(&self, tool: &dyn Tool, args: &Value) -> Option<String> {
        let dir = self.cfg.writes_under.as_ref()?;
        if tool.access() != kc_tools::Access::Write {
            return None;
        }
        let path = tool.subject(args)?;
        let root = &self.policy.root;
        let full = kc_tools::normalize(&root.join(&path));
        if full.starts_with(kc_tools::normalize(&root.join(dir))) {
            return None;
        }
        if let Some(n) = &self.cfg.writes_note {
            return Some(n.clone());
        }
        Some(format!(
            "you write only under {}: give code changes to a worker with delegate (or send its work back              with notes) instead of making them yourself",
            dir.display()
        ))
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }

    pub fn config_mut(&mut self) -> &mut Config {
        &mut self.cfg
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub fn policy_mut(&mut self) -> &mut Policy {
        &mut self.policy
    }

    pub fn ctx(&self) -> &Ctx {
        &self.ctx
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.policy.settings.mode = mode;
        self.policy.settings.mode_source = Some(Source::Flag);
        self.log.write("mode", json!({"mode": format!("{mode:?}")}));
        if let Some(s) = &mut self.session {
            s.event("mode", json!({"mode": format!("{mode:?}")}));
        }
    }

    fn push(&mut self, m: Message) {
        if let Some(s) = &mut self.session {
            s.message(&m);
        }
        self.messages.push(m);
    }

    pub fn tool_defs(&self) -> Vec<ToolDef> {
        self.tools
            .iter()
            .map(|t| ToolDef {
                name: t.name().into(),
                description: t.description().into(),
                parameters: t.schema(),
            })
            .chain(self.async_tools.iter().map(|t| t.def()))
            .collect()
    }

    /// Tokens the next prompt will take: the last request's prompt and output (exact, from usage) plus the
    /// messages appended after it, estimated.
    pub fn next_prompt_estimate(&self) -> u64 {
        let new: u64 = self.messages[self.seen_len.min(self.messages.len())..]
            .iter()
            .filter(|m| self.seen_len == 0 || m.role != Role::Assistant)
            .map(est_tokens)
            .sum();
        self.last_seen + new
    }

    fn reasoning(&self) -> ReasoningControl {
        if self.policy.mode() == Mode::Plan {
            self.cfg.plan_reasoning.unwrap_or(self.cfg.reasoning)
        } else {
            self.cfg.reasoning
        }
    }

    fn request(&self) -> ChatRequest {
        ChatRequest {
            messages: self.messages.clone(),
            tools: self.tool_defs(),
            reasoning: self.reasoning(),
            max_tokens: self.cfg.max_tokens,
            temperature: self.cfg.temperature,
            top_p: self.cfg.top_p,
            top_k: self.cfg.top_k,
            min_p: self.cfg.min_p,
            slot: None,
        }
    }

    /// Size of the fixed prefix (system prompt + tool schemas): exact on llama-server, else estimated
    /// at 4 characters a token. Returns (tokens, exact).
    pub async fn prefix_tokens(&self) -> (u64, bool) {
        let mut req = self.request();
        req.messages.truncate(1);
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

    /// Prefills the current history (plus a throwaway user turn) for one output token, so the server has
    /// the prefix in its KV cache and its experts warm before the first real request. Not recorded.
    pub async fn warm(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Completion, kc_providers::ProviderError> {
        let mut req = self.request();
        req.messages.push(Message::user("Reply OK."));
        req.max_tokens = Some(1);
        req.reasoning = ReasoningControl::default();
        self.backend.chat(&req, &mut |_| {}, cancel).await
    }

    /// Messages queued for steering that never went in (the run ended first).
    pub fn take_steer(&self) -> Vec<String> {
        std::mem::take(&mut *self.steer.lock().expect("steer lock"))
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
        self.push(Message::user(task));
        self.last_task = task.to_owned();
        self.log.write("task", json!({"text": task}));
        let mut turns = 0;
        let res = self.work(&mut turns, on, cancel).await;
        self.totals.wall_s += started.elapsed().as_secs_f64();
        let stop = res?;
        self.log.write(
            "stop",
            json!({"reason": stop, "turns": turns, "totals": self.totals}),
        );
        if let Some(s) = &mut self.session {
            s.event("totals", json!({"stop": stop, "totals": self.totals}));
        }
        Ok(stop)
    }

    async fn work(
        &mut self,
        turns: &mut u32,
        on: &mut (dyn FnMut(Event) + Send),
        cancel: &CancellationToken,
    ) -> Result<StopReason, kc_providers::ProviderError> {
        let mut empty_turns = 0u32;
        Ok(loop {
            if cancel.is_cancelled() {
                break StopReason::Cancelled;
            }
            for s in self.take_steer() {
                self.log.write("steer", json!({"text": s}));
                self.last_task.push_str("\n\n");
                self.last_task.push_str(&s);
                self.push(Message::user(s.clone()));
                on(Event::Steered(s));
            }
            if *turns >= self.cfg.max_turns {
                break StopReason::MaxTurns;
            }
            if self.cfg.stall_after > 0 && self.stall_points >= self.cfg.stall_after {
                self.log
                    .write("stalled", json!({"points": self.stall_points}));
                break StopReason::Stalled;
            }
            if self
                .cfg
                .max_total_tokens
                .is_some_and(|m| self.totals.completion_tokens >= m)
            {
                break StopReason::TokenBudget;
            }
            if self.spend.as_ref().is_some_and(|s| s.over()) {
                break StopReason::SpendCap;
            }
            let context = u64::from(self.cfg.context);
            let est = self.next_prompt_estimate();
            let room = context.saturating_sub(est);
            let over = self.cfg.compact_at > 0.0
                && (est as f64 >= f64::from(self.cfg.compact_at) * context as f64
                    || room < MIN_ROOM + u64::from(SUMMARY_MAX));
            if over && !self.auto_compact_off && self.messages.len() > 3 {
                self.compact(on, cancel).await?;
                if cancel.is_cancelled() {
                    break StopReason::Cancelled;
                }
            }
            let room = context.saturating_sub(self.next_prompt_estimate());
            if room < MIN_ROOM {
                break StopReason::ContextFull;
            }
            *turns += 1;
            let mut req = self.request();
            // Output gets whatever room is left rather than stopping early to keep a full max_tokens free.
            req.max_tokens = req
                .max_tokens
                .map(|m| m.min(u32::try_from(room).unwrap_or(u32::MAX)));
            let slot = self.take_slot().await;
            req.slot = slot.as_ref().and_then(|g| g.slot);
            if let Some(n) = self.slot_notice.take() {
                self.log.write("warning", json!({"text": n}));
                on(Event::Warning(n));
            }
            let mut fwd = |e: StreamEvent| on(Event::Model(e));
            let c = self.backend.chat(&req, &mut fwd, cancel).await?;
            drop(slot);
            self.account(*turns, &c, on);
            let finish = c.finish;
            let mut kept = c.message.clone();
            if !self.cfg.keep_reasoning {
                kept.reasoning = None;
            }
            if finish == FinishReason::Cancelled {
                // Calls that never ran would leave history without their results.
                kept.tool_calls.clear();
            }
            let calls = kept.tool_calls.clone();
            if !(finish == FinishReason::Cancelled && kept.content.is_empty()) {
                self.push(kept);
            }
            on(Event::TurnEnd {
                turn: *turns,
                completion: Box::new(c),
            });
            if finish == FinishReason::Cancelled {
                break StopReason::Cancelled;
            }
            if calls.is_empty() {
                if finish == FinishReason::Length {
                    // Cut off mid-answer: let it carry on.
                    self.push(Message::user("Continue."));
                    continue;
                }
                if !self.steer.lock().expect("steer lock").is_empty() {
                    continue;
                }
                // A turn that is all reasoning and then nothing isn't an answer (seen on OpenRouter: 21k
                // reasoning tokens, empty content). Ask twice before taking it as the end.
                if self
                    .messages
                    .last()
                    .is_some_and(|m| m.content.trim().is_empty())
                    && empty_turns < 2
                {
                    empty_turns += 1;
                    on(Event::Warning(
                        "the model ended its turn with no answer and no tool call; asking it to go on".into(),
                    ));
                    self.push(Message::user(EMPTY_TURN_NUDGE));
                    continue;
                }
                break StopReason::Done;
            }
            let last = calls.len().saturating_sub(1);
            for (i, call) in calls.into_iter().enumerate() {
                let mut result = if cancel.is_cancelled() {
                    "cancelled: the user interrupted before this call ran".to_owned()
                } else {
                    self.call_tool(&call.name, &call.arguments, on, cancel)
                        .await
                };
                if self.cfg.meter && i == last {
                    let line = meter_line(
                        *turns,
                        self.cfg.max_turns,
                        self.next_prompt_estimate() + result.len() as u64 / 4,
                        self.cfg.context,
                        self.born.elapsed().as_secs(),
                    );
                    // The tool's own log entry was written before this line existed.
                    self.log
                        .write("meter", json!({"turn": *turns, "text": line}));
                    result.push('\n');
                    result.push_str(&line);
                }
                self.push(Message::tool_result(call.id, result));
            }
            if nudge_turn(self.cfg.max_turns, self.cfg.turn_nudge_at) == Some(*turns) {
                let note = turn_nudge(self.cfg.max_turns - *turns, self.cfg.max_turns);
                self.log
                    .write("nudge", json!({"turn": *turns, "text": note}));
                self.push(Message::user(note));
            }
        })
    }

    /// One more request after a run stopped on a budget, asking for a handover in `prompt`; the history is the
    /// cached prefix, so it costs only the answer. Both turns go into the history. None if there is no room
    /// or nothing came back.
    pub async fn wrap_up(
        &mut self,
        prompt: &str,
        on: &mut (dyn FnMut(Event) + Send),
        cancel: &CancellationToken,
    ) -> Option<String> {
        let before = self.next_prompt_estimate();
        let room = u64::from(self.cfg.context).saturating_sub(before + 300);
        if room < 512 || cancel.is_cancelled() {
            return None;
        }
        let mut req = self.request();
        req.reasoning = ReasoningControl::default();
        req.messages.push(Message::user(prompt));
        req.max_tokens = Some(SUMMARY_MAX.min(u32::try_from(room).unwrap_or(u32::MAX)));
        let slot = self.take_slot().await;
        req.slot = slot.as_ref().and_then(|g| g.slot);
        let c = self.backend.chat(&req, &mut |_| {}, cancel).await.ok()?;
        drop(slot);
        self.account(0, &c, on);
        let text = c.message.content.trim().to_owned();
        if text.is_empty() {
            return None;
        }
        self.push(Message::user(prompt));
        self.push(Message::new(Role::Assistant, text.clone()));
        Some(text)
    }

    /// Replaces history with a summary written by the model, keeping the system prompt, the current task
    /// verbatim and a short tail of recent turns. Costs one request whose prompt is the cached history,
    /// then a re-prefill of the new, much shorter prefix.
    pub async fn compact(
        &mut self,
        on: &mut (dyn FnMut(Event) + Send),
        cancel: &CancellationToken,
    ) -> Result<bool, kc_providers::ProviderError> {
        let t0 = Instant::now();
        let before = self.next_prompt_estimate();
        on(Event::Compacting);
        let mut req = self.request();
        req.reasoning = ReasoningControl::default();
        req.messages.push(Message::user(COMPACT_PROMPT));
        let room = u64::from(self.cfg.context).saturating_sub(before + 300);
        req.max_tokens = Some(SUMMARY_MAX.min(u32::try_from(room).unwrap_or(u32::MAX)));
        let slot = self.take_slot().await;
        req.slot = slot.as_ref().and_then(|g| g.slot);
        let c = self.backend.chat(&req, &mut |_| {}, cancel).await?;
        drop(slot);
        self.account(0, &c, on);
        let summary = c.message.content.trim().to_owned();
        if c.finish == FinishReason::Cancelled || summary.is_empty() {
            on(Event::Warning("compaction produced no summary".into()));
            self.log
                .write("compact_failed", json!({"finish": c.finish}));
            return Ok(false);
        }

        // The tail starts at an assistant turn so every tool result keeps its call.
        let threshold = self.threshold();
        let budget = TAIL_TOKENS.min(threshold / 4);
        let mut start = self.messages.len();
        let mut tokens = 0;
        for i in (1..self.messages.len()).rev() {
            tokens += est_tokens(&self.messages[i]);
            if tokens > budget {
                break;
            }
            if self.messages[i].role == Role::Assistant {
                start = i;
            }
        }
        // The latest turn always stays, whatever its size: dropping results the model just asked for makes it
        // ask again, and with a large read that repeats forever. If that leaves too much, the check below turns
        // automatic compaction off.
        if let Some(last) = self
            .messages
            .iter()
            .rposition(|m| m.role == Role::Assistant)
        {
            start = start.min(last.max(1));
        }
        let mut tail: Vec<Message> = self.messages[start..].to_vec();
        fold_tail_reasoning(&mut tail);
        let task_in_tail = tail.iter().any(|m| {
            m.role == Role::User
                && !m.content.is_empty()
                && self.last_task.ends_with(m.content.as_str())
        });
        self.calls_seen.clear();
        self.recent_calls.clear();
        let todos = self
            .ctx
            .todos
            .lock()
            .expect("todo lock")
            .iter()
            .map(|t| format!("- [{:?}] {}", t.status, t.content))
            .collect::<Vec<_>>()
            .join("\n");
        let mut text = format!(
            "The conversation so far was compacted to save context. Your summary of it:\n\n{summary}"
        );
        if !task_in_tail && !self.last_task.is_empty() {
            text.push_str(&format!(
                "\n\nThe current request, verbatim:\n{}",
                self.last_task
            ));
        }
        if !todos.is_empty() {
            text.push_str(&format!("\n\nYour todo list:\n{todos}"));
        }
        text.push_str(
            "\n\nTrust this summary: don't re-read files to learn again what it already says, and don't redo \
             steps it lists as done (that includes reading the project's docs). Bring the todo list up to date if \
             it is stale, then go on with the next step, reading only the lines you are about to change.",
        );
        let mut fresh = vec![self.messages[0].clone(), Message::user(text)];
        fresh.extend(tail);
        if let Some(s) = &mut self.session {
            s.compact(&fresh);
        }
        self.messages = fresh;
        self.last_prompt = 0;
        self.last_seen = 0;
        self.seen_len = 0;
        self.totals.compactions += 1;
        let after = self.next_prompt_estimate();
        let secs = t0.elapsed().as_secs_f64();
        if self.cfg.compact_at > 0.0 && after as f64 >= 0.8 * threshold as f64 {
            self.auto_compact_off = true;
            on(Event::Warning(format!(
                "compaction left ~{after} tokens against a threshold of {threshold}; automatic compaction is off                  for this session"
            )));
        }
        self.log.write(
            "compact",
            json!({"before": before, "after": after, "summary_tokens": c.usage.completion_tokens,
                   "secs": secs, "kept_messages": self.messages.len()}),
        );
        on(Event::Compacted {
            before,
            after,
            summary_tokens: c.usage.completion_tokens,
            secs,
        });
        Ok(true)
    }

    /// Tokens at which the loop compacts (for sizing the tail; `/compact` uses 0.75 when automatic
    /// compaction is off).
    fn threshold(&self) -> u64 {
        let f = if self.cfg.compact_at > 0.0 {
            self.cfg.compact_at
        } else {
            DEFAULT_COMPACT_AT
        };
        (f64::from(f) * f64::from(self.cfg.context)) as u64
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
        if let (Some(s), Some(c)) = (&self.spend, u.cost) {
            s.add(c);
        }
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
        // An interrupted request reports no usage; keep the last real numbers for the estimate.
        if u.prompt_tokens > 0 {
            self.last_prompt = u.prompt_tokens;
            self.last_seen = u.prompt_tokens + u.completion_tokens;
            self.seen_len = self.messages.len();
        }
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

    /// Asks the user through the approver. None when there is nobody to ask.
    async fn ask(
        &mut self,
        tool: &dyn Tool,
        args: &Value,
        reason: &str,
        cancel: &CancellationToken,
    ) -> Option<Answer> {
        let tx = self.approver.as_ref()?;
        let (reply, rx) = oneshot::channel();
        tx.send(Approval {
            tool: tool.name().into(),
            summary: summarize(tool.name(), args),
            args: args.clone(),
            reason: reason.into(),
            suggestion: suggest_rule(tool, args),
            reply,
        })
        .ok()?;
        let answer = tokio::select! {
            a = rx => a.unwrap_or(Answer::Deny(None)),
            _ = cancel.cancelled() => Answer::Deny(Some("interrupted".into())),
        };
        Some(answer)
    }

    async fn call_tool(
        &mut self,
        name: &str,
        args: &Value,
        on: &mut (dyn FnMut(Event) + Send),
        cancel: &CancellationToken,
    ) -> String {
        self.totals.tool_calls += 1;
        if let Some(t) = self
            .async_tools
            .iter()
            .find(|t| t.def().name == name)
            .cloned()
        {
            let summary = summarize(name, args);
            on(Event::ToolStart {
                name: name.into(),
                summary: summary.clone(),
                args: args.clone(),
            });
            let t0 = Instant::now();
            let res = t.call(args.clone(), cancel.clone()).await;
            let (ok, text) = match res {
                Ok(t) => (true, t),
                Err(e) => {
                    self.totals.tool_errors += 1;
                    (false, format!("error: {e}"))
                }
            };
            self.log.write(
                "tool",
                json!({"tool": name, "summary": summary, "ok": ok,
                       "ms": t0.elapsed().as_millis() as u64, "output": kc_tools::clip(&text, 2000)}),
            );
            on(Event::ToolEnd {
                name: name.into(),
                ok,
                preview: kc_tools::clip(&text, 2000),
            });
            return text;
        }
        let Some(tool) = self.tools.iter().find(|t| t.name() == name).cloned() else {
            self.totals.tool_errors += 1;
            return format!("error: no tool named {name:?}");
        };
        let decision = match self.outside_scope(tool.as_ref(), args) {
            Some(why) => Decision::new(Verdict::Deny, why),
            None => self.policy.check(tool.as_ref(), args),
        };
        self.log.write(
            "permission",
            json!({"tool": name, "args": args, "decision": decision}),
        );
        let mut refusal = None;
        match decision.verdict {
            Verdict::Allow => {}
            Verdict::Deny => refusal = Some(decision.reason.clone()),
            Verdict::Ask => match self
                .ask(tool.as_ref(), args, &decision.reason, cancel)
                .await
            {
                None => refusal = Some(decision.reason.clone()),
                Some(answer) => {
                    self.log.write(
                        "approval",
                        json!({"tool": name, "answer": format!("{answer:?}")}),
                    );
                    match answer {
                        Answer::Once => {}
                        Answer::Always(rule) => self.allow_always(&rule, on),
                        Answer::Deny(note) => {
                            self.totals.refused += 1;
                            self.totals.tool_errors += 1;
                            on(Event::Refused {
                                name: name.into(),
                                summary: summarize(name, args),
                                reason: "denied by the user".into(),
                            });
                            return match note {
                                Some(n) => format!("the user denied this call: {n}"),
                                None => "the user denied this call. Try another way or ask what they want."
                                    .into(),
                            };
                        }
                    }
                }
            },
        }
        if let Some(reason) = refusal {
            // Headless, or a deny rule: there's nobody to ask.
            self.totals.refused += 1;
            self.totals.tool_errors += 1;
            let hint = match (decision.verdict, suggest_rule(tool.as_ref(), args)) {
                (Verdict::Ask, Some(r)) => format!(" (the user can allow it with the rule {r})"),
                _ => String::new(),
            };
            on(Event::Refused {
                name: name.into(),
                summary: summarize(name, args),
                reason: reason.clone(),
            });
            return format!("not permitted: {reason}{hint}. Try another way or finish without it.");
        }
        let slow_key = timeout_key(name, args);
        if self.timed_out.get(&slow_key).copied().unwrap_or(0) >= 2 {
            // Each further try costs a whole timeout of wall time and tells the model nothing new.
            self.totals.repeats += 1;
            self.stall_points += 3;
            self.log.write(
                "timeout_repeat",
                json!({"tool": name, "args": args, "ran": false}),
            );
            return "not run: this same command was already killed at its timeout twice, and it would be \
                    again. Waiting longer is not the answer. Make the work smaller (a smaller input, one \
                    case), fix what makes it slow, or finish and report it as open."
                .into();
        }
        let summary = summarize(name, args);
        on(Event::ToolStart {
            name: name.into(),
            summary: summary.clone(),
            args: args.clone(),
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
        self.take_side_usage();
        on(Event::ToolEnd {
            name: name.into(),
            ok,
            preview: kc_tools::clip(&text, 2000),
        });
        if ok
            && text
                .trim_end()
                .rsplit('\n')
                .next()
                .is_some_and(|l| l.starts_with("[killed after "))
        {
            let n = self.timed_out.entry(slow_key).or_insert(0);
            *n += 1;
            if *n >= 2 {
                self.totals.repeats += 1;
                self.stall_points += 3;
                self.log.write(
                    "timeout_repeat",
                    json!({"tool": name, "args": args, "ran": true}),
                );
                return format!(
                    "{text}\n[This same command has now been killed at its timeout {n} times. A longer \
                     timeout will not help and it will not be run again. Make the work smaller (a smaller \
                     input, one case) or fix what makes it slow.]"
                );
            }
        }
        self.note_repeat(name, args, text)
    }

    /// What a tool asked another model for since the last check (the vision profile behind
    /// `desktop_look`, `image_look`, a render's `question`) goes into this agent's totals, so the run's
    /// tokens and cost include it.
    fn take_side_usage(&mut self) {
        let side = self.ctx.side.take();
        if side.requests == 0 {
            return;
        }
        self.totals.add_side(side);
        if let Some(s) = &self.spend {
            s.add(side.cost);
        }
        self.log.write(
            "vision",
            json!({"requests": side.requests, "prompt_tokens": side.prompt_tokens,
                   "completion_tokens": side.completion_tokens, "cost": side.cost}),
        );
    }

    /// Small models can circle through the same searches for dozens of turns. When a call returns exactly
    /// what the same call returned before, say so, which nothing else in the history does.
    fn note_repeat(&mut self, name: &str, args: &Value, text: String) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let hash = h.finish();
        let key = format!("{name} {args}");
        let mut kh = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut kh);
        self.recent_calls.push(kh.finish());
        if self.recent_calls.len() > 2 * MAX_CYCLE {
            self.recent_calls.remove(0);
        }
        if let Some(p) = cycle_period(&self.recent_calls) {
            // start over, so the same circle is pointed out again only after two more rounds
            self.recent_calls.clear();
            self.totals.repeats += 1;
            self.stall_points += 3;
            self.log.write("cycle", json!({"tool": name, "period": p}));
            return format!(
                "{text}
[Your last {p} tool calls are the same {p} calls, with the same arguments and in the                  same order, as the {p} before them: you are going in a circle. Stop repeating them. Work out                  why the result isn't changing and try something different, or finish and report what is left                  open.]"
            );
        }
        let e = self.calls_seen.entry(key).or_insert((0, hash));
        if e.1 != hash {
            *e = (0, hash);
        }
        e.0 += 1;
        let times = e.0;
        if times < 2 {
            return text;
        }
        self.totals.repeats += 1;
        self.stall_points += 1;
        self.log.write(
            "repeat",
            json!({"tool": name, "args": args, "times": times}),
        );
        format!(
            "{text}\n[You have made this exact call {times} times and got this same result each time; \
             nothing has changed. Don't look it up again: use what you have to take the next step of the \
             task (make the edit, run the check) or finish.]"
        )
    }

    /// "Always allow": the rule takes effect now and is written to the project settings.
    fn allow_always(&mut self, rule: &str, on: &mut (dyn FnMut(Event) + Send)) {
        match Rule::parse(rule, Source::Project) {
            Ok(r) => self.policy.settings.add_rule(List::Allow, r),
            Err(e) => {
                on(Event::Warning(e.to_string()));
                return;
            }
        }
        let Some(path) = settings::file_for(Source::Project, &self.policy.root) else {
            return;
        };
        match settings::edit_rule(&path, List::Allow, rule, true) {
            Ok(_) => {
                self.log
                    .write("rule_added", json!({"rule": rule, "file": path}));
                on(Event::Info(format!(
                    "added allow {rule} to {}",
                    path.display()
                )));
            }
            Err(e) => on(Event::Warning(e.to_string())),
        }
    }
}

/// One line describing a call, for logs and the terminal.
pub fn summarize(name: &str, args: &Value) -> String {
    let s = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or("");
    let one = match name {
        "read" | "write" | "edit" => s("path").to_owned(),
        "glob" => s("pattern").to_owned(),
        "grep" => format!("{} {}", s("pattern"), s("path")),
        "shell" if args.get("background").and_then(Value::as_bool) == Some(true) => {
            format!("(background) {}", s("command"))
        }
        "shell" => s("command").to_owned(),
        "job" => match args.get("id") {
            Some(id) if args.get("stop").and_then(Value::as_bool) == Some(true) => {
                format!("stop {id}")
            }
            Some(id) => format!("{id}"),
            None => "list".to_owned(),
        },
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn message_token_estimate_counts_reasoning() {
        let mut m = Message::new(Role::Assistant, "abcd");
        assert_eq!(est_tokens(&m), 2);
        m.reasoning = Some("abcdef".into());
        assert_eq!(est_tokens(&m), 4);
    }

    #[test]
    fn compaction_tail_keeps_only_the_newest_reasoning() {
        let mut tail = vec![
            Message::new(Role::Assistant, "a"),
            Message::tool_result("1", "r"),
            Message::new(Role::Assistant, "b"),
        ];
        tail[0].reasoning = Some("old".into());
        tail[2].reasoning = Some("new".into());
        fold_tail_reasoning(&mut tail);
        assert_eq!(tail[0].reasoning, None);
        assert_eq!(tail[2].reasoning.as_deref(), Some("new"));
    }

    #[test]
    fn cycle_period_finds_the_shortest_circle() {
        assert_eq!(cycle_period(&[1, 2, 3, 1, 2, 3]), Some(3));
        assert_eq!(cycle_period(&[9, 1, 2, 1, 2]), Some(2));
        assert_eq!(cycle_period(&[1, 2, 3, 4, 1, 2, 3]), None);
        assert_eq!(cycle_period(&[5, 5]), None);
        assert_eq!(cycle_period(&[1, 2, 1, 3]), None);
        let eight: Vec<u64> = (0..8).chain(0..8).collect();
        assert_eq!(cycle_period(&eight), Some(8));
    }

    #[test]
    fn nudge_turn_is_inside_the_budget() {
        assert_eq!(nudge_turn(80, 0.75), Some(60));
        assert_eq!(nudge_turn(60, 0.75), Some(45));
        assert_eq!(nudge_turn(5, 0.75), Some(4));
        assert_eq!(nudge_turn(4, 0.99), Some(3));
        assert_eq!(nudge_turn(3, 0.75), None);
        assert_eq!(nudge_turn(80, 0.0), None);
        assert_eq!(nudge_turn(80, 1.0), None);
    }

    #[test]
    fn meter_line_reads() {
        assert_eq!(
            meter_line(12, 80, 8000, 32000, 754),
            "[turn 12 of 80 | context 25% full | 12m34s so far]"
        );
        assert_eq!(
            meter_line(1, 10, 5, 0, 9),
            "[turn 1 of 10 | context 0% full | 9s so far]"
        );
    }

    #[test]
    fn turn_nudge_counts_down() {
        assert!(turn_nudge(20, 80).starts_with("20 of your 80 turns are left."));
    }

    #[test]
    fn summarize_read_write_edit() {
        let args = json!({"path": "src/main.rs"});
        assert_eq!(summarize("read", &args), "src/main.rs");
        assert_eq!(summarize("write", &args), "src/main.rs");
        assert_eq!(summarize("edit", &args), "src/main.rs");
    }

    #[test]
    fn summarize_glob() {
        let args = json!({"pattern": "**/*.rs"});
        assert_eq!(summarize("glob", &args), "**/*.rs");
    }

    #[test]
    fn summarize_grep() {
        let args = json!({"pattern": "fn main", "path": "src/"});
        assert_eq!(summarize("grep", &args), "fn main src/");
    }

    #[test]
    fn summarize_shell() {
        let args = json!({"command": "cargo test --quiet"});
        assert_eq!(summarize("shell", &args), "cargo test --quiet");
    }

    #[test]
    fn summarize_todo() {
        let args = json!({"todos": [
            {"content": "first", "status": "pending"},
            {"content": "second", "status": "completed"}
        ]});
        assert_eq!(summarize("todo", &args), "2 items");
    }

    #[test]
    fn summarize_todo_empty() {
        let args = json!({"todos": []});
        assert_eq!(summarize("todo", &args), "0 items");
    }

    #[test]
    fn summarize_unknown_tool() {
        let args = json!({"url": "http://example.com"});
        // Falls through to args.to_string()
        let result = summarize("fetch", &args);
        assert!(result.contains("example.com"));
    }

    #[test]
    fn summarize_multiline_keeps_first_line_only() {
        let args = json!({"command": "cargo test\nthen this second line\nand a third"});
        assert_eq!(summarize("shell", &args), "cargo test");
    }

    #[test]
    fn summarize_long_input_clipped() {
        let long_path = "a".repeat(200);
        let args = json!({"path": long_path});
        let result = summarize("read", &args);
        // clip(s, 160) keeps head + tail with a cut marker
        assert!(result.len() <= 200); // clip output is at most ~160 + marker text
        assert!(result.contains("[") && result.contains("characters cut"));
    }

    #[test]
    fn system_prompt_without_instructions() {
        let ctx = Ctx::new("/tmp/project");
        let prompt = system_prompt(&ctx, None, None, None);
        assert!(prompt.contains("Kairos Code"));
        assert!(prompt.contains("/tmp/project"));
        assert!(prompt.contains("todo list"));
        assert!(!prompt.contains("Project instructions"));
    }

    #[test]
    fn system_prompt_with_instructions() {
        let ctx = Ctx::new("/home/user/proj");
        let inst = Instructions {
            file: "KAIROS.md".into(),
            text: "Use tabs for indentation.".into(),
        };
        let prompt = system_prompt(&ctx, Some(&inst), None, None);
        assert!(prompt.contains("Kairos Code"));
        assert!(prompt.contains("/home/user/proj"));
        assert!(prompt.contains("Project instructions (from KAIROS.md)"));
        assert!(prompt.contains("Use tabs for indentation."));
    }

    #[test]
    fn system_prompt_with_knowledge_after_instructions() {
        let ctx = Ctx::new("/p");
        let inst = Instructions {
            file: "KAIROS.md".into(),
            text: "Tabs.".into(),
        };
        let prompt = system_prompt(&ctx, Some(&inst), Some("Skills (...):\n- a: b"), None);
        assert!(
            prompt.ends_with("Tabs.\n\nSkills (...):\n- a: b"),
            "{prompt}"
        );
    }

    /// What a tool asked the vision model for lands in the run's totals, and `add` carries it into the
    /// orchestrator's numbers.
    #[test]
    fn vision_usage_counts_toward_the_totals() {
        let t = Totals {
            vision_requests: 2,
            vision_prompt_tokens: 700,
            vision_completion_tokens: 60,
            cost: 0.0025,
            ..Totals::default()
        };
        let mut all = Totals::default();
        all.add(&t);
        assert_eq!(
            (
                all.vision_requests,
                all.vision_prompt_tokens,
                all.vision_completion_tokens
            ),
            (2, 700, 60)
        );
        assert!((all.cost - 0.0025).abs() < 1e-9);

        // Each side request is counted once, however many tool calls follow it.
        let side = kc_tools::SideUsage::default();
        side.record(381, 40, 0.0);
        side.record(418, 55, 0.0015);
        let mut run = Totals::default();
        run.add_side(side.take());
        run.add_side(side.take());
        assert_eq!(
            (
                run.vision_requests,
                run.vision_prompt_tokens,
                run.vision_completion_tokens
            ),
            (2, 799, 95)
        );
        assert!((run.cost - 0.0015).abs() < 1e-9);
    }
}
