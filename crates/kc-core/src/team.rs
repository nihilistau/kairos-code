//! Orchestration: an orchestrator agent hands tasks to worker and reviewer subagents through tools.
//!
//! - `delegate` starts a subagent with a brief, the files in scope and a budget. By default it waits for the
//!   subagent's first question or its report; with `background` it returns at once (cloud workers can then
//!   run side by side).
//! - `wait` returns a subagent's next question or its final report; `reply` answers a question and waits
//!   again; `tell` sends a running subagent more context or a new direction (it reads it before its next
//!   step); `cancel` stops one.
//! - Subagents call `message_orchestrator` with a question or blocker (and wait for the answer) or a progress
//!   note (and carry on).
//!
//! Every message goes to a mailbox file (`mail.jsonl`) in the team folder, next to one run log per agent.
//! Subagents on the local server share its one slot through the slot registry, which parks KV between them.

use crate::agent::{
    Agent, Approval, AsyncTool, Config, Event, Spend, StopReason, ToolFuture, Totals,
};
use crate::instructions::Instructions;
use crate::permissions::Policy;
use crate::runlog::RunLog;
use crate::slots::SlotRegistry;
use kc_config::profile::Profile;
use kc_providers::{Backend, Role, ToolDef};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// How one role runs.
#[derive(Clone)]
pub struct RoleSpec {
    pub profile: Profile,
    /// Another harness (Claude Code, pi…) that runs this role instead of a kc agent on `profile`.
    pub harness: Option<kc_config::harness::Harness>,
    /// Model requests a subagent gets unless the brief asks for fewer.
    pub max_turns: u32,
    pub max_total_tokens: Option<u64>,
    pub wall: Option<Duration>,
}

pub struct TeamConfig {
    pub root: PathBuf,
    /// "worker" and "reviewer" (reviewer falls back to worker).
    pub roles: HashMap<String, RoleSpec>,
    pub policy: Policy,
    /// Mailbox and per-agent logs.
    pub dir: PathBuf,
    pub spend: Arc<Spend>,
    pub slots: Arc<SlotRegistry>,
    /// Subagents' permission prompts go here too (the TUI); None refuses them (headless).
    pub approver: Option<mpsc::UnboundedSender<Approval>>,
    pub instructions: Option<Instructions>,
    /// The skill and memory indexes, for subagents' system prompts (their tools come with `tools`).
    pub knowledge: Option<String>,
    /// Repeated-work points at which a subagent is stopped as stalled (0: never). See `TEAM_STALL_AFTER`.
    pub stall_after: u32,
    /// Subagents' events, tagged with their id, for printing.
    pub events: Option<mpsc::UnboundedSender<(String, Event)>>,
    pub compact_at: f32,
    /// Subagents get the per-turn meter line (`Config::meter`).
    pub meter: bool,
    /// Tools beyond the built-ins (MCP servers') that subagents get too.
    pub tools: Vec<Arc<dyn kc_tools::Tool>>,
}

pub const ORCHESTRATOR_NOTE: &str = "You are the orchestrator of a small team. Break the task into pieces and \
write them to .kc/plan.md: one line per task with its owner and an acceptance check. Give each piece to a worker \
with `delegate`: a self-contained brief (the worker sees nothing of this conversation) and the files in scope. \
Leave max_turns out for a piece that builds something new; pass a small max_turns for a known fix. Whoever \
builds a piece also writes its tests, and each acceptance check is a command whose output shows pass or fail. Workers share this project folder and run one at a time on the local model. Answer their questions \
with `reply`. Check each result yourself or delegate a check to a `reviewer` against the acceptance check, send \
work back with notes if it fails, and tick the task in .kc/plan.md when it passes. You write only under .kc/ \
(the plan, notes): every change to the project's code or tests goes to a worker, even a one-line fix. Finish \
with a short summary.";

const ONE_AT_A_TIME: &str =
    "Workers share this project folder and run one at a time on the local model.";

/// The orchestrator's note for workers on a local server with `slots` slots. With more than one, it says
/// that many workers can run at once (`background`), on pieces that don't touch the same files.
pub fn orchestrator_note(slots: u32) -> String {
    if slots <= 1 {
        return ORCHESTRATOR_NOTE.to_owned();
    }
    ORCHESTRATOR_NOTE.replace(
        ONE_AT_A_TIME,
        &format!(
            "Workers share this project folder; up to {slots} run at the same time on the local model, so \
             plan for that. Split the work into modules with one owner each (for a package: parsing, \
             evaluation, formatting, the command line, each in its own file with its own tests) and write the \
             interfaces between them (module, function names, signatures, return values) into .kc/plan.md \
             before delegating, so pieces can be built side by side against them. Start up to {slots} \
             pieces that touch different files together: delegate each with background true, then wait on \
             each id. Only a piece that needs another's finished code waits for it, and one file never has \
             two workers at once."
        ),
    )
}

/// The one folder, under the project root, a team's orchestrator may write to.
pub const ORCHESTRATOR_WRITES: &str = ".kc";

/// Sent to a subagent that ran out of turns, tokens or context, for its last word.
pub const HANDOVER_PROMPT: &str = "You are out of budget and must stop now; do not call tools. Write your report \
for the orchestrator: what you finished (files), what you checked and what it showed, what is unfinished or \
failing and what you were about to do next.";

/// Sent to a subagent stopped for going in circles, for its last word.
pub const STALLED_PROMPT: &str = "You have been stopped because you kept repeating the same calls with the same results; do not call tools. Write your report for the orchestrator: what works now (files), exactly what still fails (the command and its output), what you tried that did not change it, and whether the approach itself looks wrong.";

/// How a stalled subagent's stop reads in the orchestrator's `wait` result.
pub const STALLED_STOP: &str = "stopped for going in circles (repeated calls, no progress)";

/// Repeated-work points (`Config::stall_after`) at which a subagent is stopped: 8 identical results, or two
/// pointed-out circles and two repeats. In the 12-11 team run the workers that got nowhere had 9 to 31
/// repeat notes each; the ones that finished had 0 or 1.
pub const TEAM_STALL_AFTER: u32 = 8;

/// Turns a fix-up or review gets when the brief doesn't say: enough to apply a known fix and check it.
pub const REVIEWER_TURNS: u32 = 30;

/// When a team's agents get their one note about the turns they have left.
pub const TEAM_NUDGE_AT: f32 = 0.75;

fn subagent_note(role: &str, max_turns: u32) -> String {
    let what = if role == "reviewer" {
        "You are a reviewer subagent. Check the work described in the brief against its acceptance check: read \
         the code, run the tests or commands that prove it. You don't change the project's files (scratch checks go under .kc/). End with \
         PASS or FAIL on the first line, then what you checked and, for FAIL, what has to change."
    } else {
        "You are a worker subagent. Do the task in the brief and nothing else. Check your work (build, run the \
         tests) before you finish. Once the brief's check passes, stop: more tests, scratch scripts or edge \
         cases beyond the brief are out of scope. End with a short report: what you changed (files), what you \
         ran to check it and what it showed, and anything left open."
    };
    format!(
        "{what} You have {max_turns} turns. You work for an orchestrator, not a person. If you are blocked or need a decision only it can \
         make, call message_orchestrator with kind question or blocker and wait for the answer; use kind \
         progress for a note it should see while you keep working."
    )
}

enum Out {
    Question(String),
    Progress(String),
    Report {
        text: String,
        stop: String,
        totals: Totals,
    },
}

struct Sub {
    role: String,
    profile: String,
    reply: mpsc::UnboundedSender<String>,
    out: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Out>>>,
    cancel: CancellationToken,
    /// The subagent's steering queue: messages go in before its next request.
    steer: Arc<Mutex<Vec<String>>>,
}

pub struct Team {
    cfg: TeamConfig,
    subs: Mutex<HashMap<String, Sub>>,
    next: AtomicU32,
    /// Subagents in a row that stopped without finishing.
    unfinished: AtomicU32,
    mail: Mutex<RunLog>,
    /// Totals of finished subagents, for the run's summary.
    pub finished: Mutex<Vec<(String, String, Totals)>>,
}

impl Team {
    pub fn new(cfg: TeamConfig) -> std::io::Result<Arc<Self>> {
        std::fs::create_dir_all(&cfg.dir)?;
        let mail = RunLog::to_file(&cfg.dir.join("mail.jsonl"))?;
        Ok(Arc::new(Self {
            cfg,
            subs: Mutex::default(),
            next: AtomicU32::new(1),
            unfinished: AtomicU32::new(0),
            mail: Mutex::new(mail),
            finished: Mutex::default(),
        }))
    }

    pub fn dir(&self) -> &PathBuf {
        &self.cfg.dir
    }

    fn mail(&self, from: &str, to: &str, kind: &str, text: &str) {
        self.mail.lock().expect("mail lock").write(
            "mail",
            json!({"from": from, "to": to, "kind": kind, "text": text}),
        );
    }

    /// The orchestrator's tools.
    pub fn tools(self: &Arc<Self>) -> Vec<Arc<dyn AsyncTool>> {
        ["delegate", "wait", "reply", "tell", "cancel"]
            .into_iter()
            .map(|k| {
                Arc::new(OrchTool {
                    team: self.clone(),
                    kind: k,
                }) as Arc<dyn AsyncTool>
            })
            .collect()
    }

    /// Stops every subagent still running (when the orchestrator's run ends).
    pub fn shutdown(&self) {
        for s in self.subs.lock().expect("subs lock").values() {
            s.cancel.cancel();
        }
    }

    fn role(&self, name: &str) -> Result<RoleSpec, String> {
        self.cfg
            .roles
            .get(name)
            .or_else(|| self.cfg.roles.get("worker"))
            .cloned()
            .ok_or_else(|| format!("no profile for role {name:?}"))
    }

    fn start(self: &Arc<Self>, args: &Value) -> Result<String, String> {
        let role = args["role"].as_str().unwrap_or("worker").to_owned();
        if role != "worker" && role != "reviewer" {
            return Err(format!("role must be worker or reviewer, not {role:?}"));
        }
        let task = args["task"]
            .as_str()
            .filter(|t| !t.trim().is_empty())
            .ok_or("missing task")?;
        if self.cfg.spend.over() {
            return Err("the team's spending cap is reached; finish without more subagents".into());
        }
        let spec = self.role(&role)?;
        let n = self.next.fetch_add(1, Ordering::Relaxed);
        let id = format!("{}{n}", if role == "reviewer" { "r" } else { "w" });
        let max_turns = args["max_turns"]
            .as_u64()
            .map_or(spec.max_turns, |m| (m as u32).min(spec.max_turns));

        if let Some(h) = spec.harness.clone() {
            return Ok(self.start_external(id, role, h, args, task, spec.wall));
        }
        let backend = Backend::from_profile(&spec.profile).map_err(|e| e.to_string())?;
        let mut cfg = Config::from_profile(&spec.profile);
        cfg.max_turns = max_turns;
        cfg.max_total_tokens = spec.max_total_tokens;
        cfg.compact_at = self.cfg.compact_at;
        cfg.meter = self.cfg.meter;
        cfg.instructions = self.cfg.instructions.clone();
        cfg.knowledge = self.cfg.knowledge.clone();
        cfg.role_note = Some(subagent_note(&role, max_turns));
        cfg.turn_nudge_at = TEAM_NUDGE_AT;
        cfg.stall_after = self.cfg.stall_after;
        if role == "reviewer" {
            // A reviewer reports; changes go back through the orchestrator to a worker.
            cfg.writes_under = Some(ORCHESTRATOR_WRITES.into());
            cfg.writes_note = Some(
                "you are reviewing, not fixing: write only under .kc/ (scratch checks) and put what has to \
                 change in your report"
                    .into(),
            );
        }
        let log = RunLog::to_file(&self.cfg.dir.join(format!("{id}.jsonl")))
            .map_err(|e| e.to_string())?;
        let mut agent = Agent::new(
            backend,
            kc_tools::Ctx::new(&self.cfg.root),
            self.cfg.policy.clone(),
            cfg,
            log,
        );
        agent.id = id.clone();
        agent.add_tools(&self.cfg.tools);
        agent.set_spend(self.cfg.spend.clone());
        if let Some(s) = self.cfg.slots.for_backend(agent.backend()) {
            agent.set_slots(s);
        }
        if let Some(a) = &self.cfg.approver {
            agent.set_approver(a.clone());
        }
        let steer = agent.steering();
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (reply_tx, reply_rx) = mpsc::unbounded_channel();
        let reply_rx = Arc::new(tokio::sync::Mutex::new(reply_rx));
        agent.add_async_tool(Arc::new(MessageTool {
            team: self.clone(),
            id: id.clone(),
            out: out_tx.clone(),
            reply: reply_rx,
        }));

        let mut brief = task.trim().to_owned();
        if let Some(files) = args["files"].as_array().filter(|f| !f.is_empty()) {
            let list: Vec<&str> = files.iter().filter_map(Value::as_str).collect();
            brief.push_str(&format!("\n\nFiles in scope: {}", list.join(", ")));
        }
        self.mail("orchestrator", &id, "delegate", &brief);

        let cancel = CancellationToken::new();
        if let Some(w) = spec.wall {
            let c = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(w).await;
                c.cancel();
            });
        }
        self.subs.lock().expect("subs lock").insert(
            id.clone(),
            Sub {
                role: role.clone(),
                profile: spec.profile.name.clone(),
                reply: reply_tx,
                out: Arc::new(tokio::sync::Mutex::new(out_rx)),
                cancel: cancel.clone(),
                steer,
            },
        );
        let events = self.cfg.events.clone();
        let id2 = id.clone();
        tokio::spawn(async move {
            let mut on = |e: Event| {
                if let Some(tx) = &events {
                    let _ = tx.send((id2.clone(), e));
                }
            };
            let res = agent.run(&brief, &mut on, &cancel).await;
            // Out of budget mid-task, the last thing said is usually "let me check…": ask for a handover so the
            // orchestrator gets the state of the work instead of redoing it. The answer becomes the report.
            match res {
                Ok(StopReason::MaxTurns | StopReason::TokenBudget | StopReason::ContextFull) => {
                    agent.wrap_up(HANDOVER_PROMPT, &mut on, &cancel).await;
                }
                Ok(StopReason::Stalled) => {
                    agent.wrap_up(STALLED_PROMPT, &mut on, &cancel).await;
                }
                _ => {}
            }
            agent.leave_slot().await;
            let (text, stop) = match res {
                Ok(stop) => {
                    let text = agent
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.role == Role::Assistant && !m.content.trim().is_empty())
                        .map(|m| m.content.trim().to_owned())
                        .unwrap_or_else(|| "(no report)".into());
                    let stop = match stop {
                        StopReason::Cancelled if cancel.is_cancelled() => {
                            "cancelled or out of time"
                        }
                        StopReason::Done => "done",
                        StopReason::MaxTurns => "turn budget used up",
                        StopReason::TokenBudget => "token budget used up",
                        StopReason::SpendCap => "spending cap reached",
                        StopReason::ContextFull => "context full",
                        StopReason::Stalled => STALLED_STOP,
                        StopReason::Cancelled => "cancelled",
                    };
                    (text, stop.to_owned())
                }
                Err(e) => (format!("error: {e}"), "error".to_owned()),
            };
            let _ = out_tx.send(Out::Report {
                text,
                stop,
                totals: agent.totals.clone(),
            });
        });
        Ok(id)
    }

    /// A worker that is another harness: one process, no questions, its output is the report.
    fn start_external(
        self: &Arc<Self>,
        id: String,
        role: String,
        h: kc_config::harness::Harness,
        args: &Value,
        task: &str,
        wall: Option<Duration>,
    ) -> String {
        let mut brief = task.trim().to_owned();
        if let Some(files) = args["files"].as_array().filter(|f| !f.is_empty()) {
            let list: Vec<&str> = files.iter().filter_map(Value::as_str).collect();
            brief.push_str(&format!("\n\nFiles in scope: {}", list.join(", ")));
        }
        self.mail("orchestrator", &id, "delegate", &brief);
        let full = format!("{}\n\n{brief}", crate::harness::EXTERNAL_NOTE);
        let cancel = CancellationToken::new();
        if let Some(w) = wall {
            let c = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(w).await;
                c.cancel();
            });
        }
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (reply_tx, _) = mpsc::unbounded_channel();
        self.subs.lock().expect("subs lock").insert(
            id.clone(),
            Sub {
                role,
                profile: format!("harness:{}", h.name),
                reply: reply_tx,
                out: Arc::new(tokio::sync::Mutex::new(out_rx)),
                cancel: cancel.clone(),
                steer: Arc::default(),
            },
        );
        let root = self.cfg.root.clone();
        let scratch = self.cfg.dir.join("briefs");
        let spend = self.cfg.spend.clone();
        let mut log = RunLog::to_file(&self.cfg.dir.join(format!("{id}.jsonl"))).ok();
        tokio::spawn(async move {
            if let Some(l) = &mut log {
                l.write(
                    "external",
                    json!({"harness": h.name, "command": h.command, "brief": full}),
                );
            }
            let e = crate::harness::run(&h, &root, &full, &scratch, &cancel).await;
            spend.add(e.totals.cost);
            if let Some(l) = &mut log {
                l.write(
                    "stop",
                    json!({"reason": e.stop, "report": e.text, "cost": e.totals.cost, "wall_s": e.totals.wall_s}),
                );
            }
            let _ = out_tx.send(Out::Report {
                text: e.text,
                stop: e.stop,
                totals: e.totals,
            });
        });
        id
    }

    /// The next question or the report from `id`. Progress notes that arrive first are included.
    async fn wait(&self, id: &str, cancel: &CancellationToken) -> Result<String, String> {
        let out = {
            let subs = self.subs.lock().expect("subs lock");
            subs.get(id)
                .ok_or_else(|| format!("no running subagent {id:?}"))?
                .out
                .clone()
        };
        let mut rx = out.lock().await;
        let mut notes = Vec::new();
        loop {
            let msg = tokio::select! {
                m = rx.recv() => m,
                _ = cancel.cancelled() => return Err("interrupted".into()),
            };
            match msg {
                None => return Err(format!("{id} stopped without a report")),
                Some(Out::Progress(p)) => notes.push(p),
                Some(Out::Question(q)) => {
                    let mut s = notes_text(id, &notes);
                    s.push_str(&format!(
                        "{id} asks: {q}\nAnswer with reply (id {id}); it waits until you do."
                    ));
                    return Ok(s);
                }
                Some(Out::Report { text, stop, totals }) => {
                    let sub = self.subs.lock().expect("subs lock").remove(id);
                    let (role, profile) = sub.map(|s| (s.role, s.profile)).unwrap_or_default();
                    self.mail(id, "orchestrator", "report", &text);
                    let mut s = notes_text(id, &notes);
                    s.push_str(&format!(
                        "{id} ({role}, {profile}) finished: {stop}. {} requests, {} tool calls ({} failed), \
                         {} output tokens{}.\nReport:\n{text}",
                        totals.requests,
                        totals.tool_calls,
                        totals.tool_errors,
                        totals.completion_tokens,
                        if totals.cost > 0.0 {
                            format!(", ${:.4}", totals.cost)
                        } else {
                            String::new()
                        }
                    ));
                    s.push_str(&self.after_report(id, &role, &stop));
                    self.finished.lock().expect("finished lock").push((
                        id.to_owned(),
                        role,
                        totals,
                    ));
                    return Ok(s);
                }
            }
        }
    }

    /// What the orchestrator is told after a report that isn't a clean finish: how to hand the piece on,
    /// and, after two in a row, to change the approach instead of sending the same fix again.
    fn after_report(&self, id: &str, role: &str, stop: &str) -> String {
        if stop == "done" {
            // A finished review says nothing about whether the piece is fixed.
            if role != "reviewer" {
                self.unfinished.store(0, Ordering::Relaxed);
            }
            return String::new();
        }
        if stop.starts_with("cancelled") || stop.starts_with("error") {
            return String::new();
        }
        let n = self.unfinished.fetch_add(1, Ordering::Relaxed) + 1;
        if n >= 2 {
            format!(
                "\n[{n} subagents in a row have stopped without finishing. Don't send the same fix again. \
                 Change the approach: pick the simplest design that meets the spec for this piece (replace \
                 the part that keeps failing instead of repairing it), or split it into smaller pieces, each \
                 with a test command as its check.]"
            )
        } else {
            format!(
                "\n[{id} did not finish. Check the state yourself before delegating again. If you hand the \
                 rest on, quote this report in the brief word for word, name the failing command, and pass \
                 max_turns {REVIEWER_TURNS} for a known fix.]"
            )
        }
    }

    fn send_reply(&self, id: &str, text: &str) -> Result<(), String> {
        let subs = self.subs.lock().expect("subs lock");
        let s = subs
            .get(id)
            .ok_or_else(|| format!("no running subagent {id:?}"))?;
        if let Some(h) = s.profile.strip_prefix("harness:") {
            return Err(format!(
                "{id} runs in {h}, which takes no messages; wait for its report or cancel it"
            ));
        }
        s.reply
            .send(text.to_owned())
            .map_err(|_| format!("{id} is no longer listening"))?;
        drop(subs);
        self.mail("orchestrator", id, "reply", text);
        Ok(())
    }

    fn tell(&self, id: &str, text: &str) -> Result<(), String> {
        let subs = self.subs.lock().expect("subs lock");
        let s = subs
            .get(id)
            .ok_or_else(|| format!("no running subagent {id:?}"))?;
        if let Some(h) = s.profile.strip_prefix("harness:") {
            return Err(format!(
                "{id} runs in {h}, which takes no messages; wait for its report or cancel it"
            ));
        }
        s.steer
            .lock()
            .expect("steer lock")
            .push(format!("Message from the orchestrator: {text}"));
        drop(subs);
        self.mail("orchestrator", id, "tell", text);
        Ok(())
    }

    fn cancel(&self, id: &str) -> Result<(), String> {
        let subs = self.subs.lock().expect("subs lock");
        let s = subs
            .get(id)
            .ok_or_else(|| format!("no running subagent {id:?}"))?;
        s.cancel.cancel();
        self.mail("orchestrator", id, "cancel", "");
        Ok(())
    }
}

fn notes_text(id: &str, notes: &[String]) -> String {
    notes
        .iter()
        .map(|n| format!("{id} progress: {n}\n"))
        .collect()
}

struct OrchTool {
    team: Arc<Team>,
    kind: &'static str,
}

impl AsyncTool for OrchTool {
    fn def(&self) -> ToolDef {
        let (description, parameters) = match self.kind {
            "delegate" => (
                "Start a subagent on a task. It sees only the brief, so make it self-contained. Waits for its \
                 first question or its report unless background is true.",
                json!({"type": "object", "properties": {
                    "role": {"type": "string", "enum": ["worker", "reviewer"]},
                    "task": {"type": "string", "description": "The brief: goal, context, acceptance check"},
                    "files": {"type": "array", "items": {"type": "string"}},
                    "max_turns": {"type": "integer", "description": "Lower the default turn budget (rarely needed)"},
                    "background": {"type": "boolean"}
                }, "required": ["task"]}),
            ),
            "wait" => (
                "Wait for a subagent's next question or its final report.",
                json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}),
            ),
            "reply" => (
                "Answer a subagent's question, then wait for its next question or report.",
                json!({"type": "object", "properties": {"id": {"type": "string"}, "text": {"type": "string"}},
                       "required": ["id", "text"]}),
            ),
            "tell" => (
                "Send a running subagent more context or a change of direction; it reads it before its next step. \
                 Returns at once.",
                json!({"type": "object", "properties": {"id": {"type": "string"}, "text": {"type": "string"}},
                       "required": ["id", "text"]}),
            ),
            _ => (
                "Stop a subagent; returns what it reported.",
                json!({"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]}),
            ),
        };
        ToolDef {
            name: self.kind.into(),
            description: description.into(),
            parameters,
        }
    }

    fn call(&self, args: Value, cancel: CancellationToken) -> ToolFuture {
        let team = self.team.clone();
        let kind = self.kind;
        Box::pin(async move {
            let id = args["id"].as_str().unwrap_or_default().to_owned();
            match kind {
                "delegate" => {
                    let id = team.start(&args)?;
                    if args["background"].as_bool() == Some(true) {
                        Ok(format!(
                            "started {id}; call wait with id {id} for its questions and report"
                        ))
                    } else {
                        team.wait(&id, &cancel).await
                    }
                }
                "wait" => team.wait(&id, &cancel).await,
                "tell" => {
                    team.tell(&id, args["text"].as_str().unwrap_or_default())?;
                    Ok(format!("sent to {id}"))
                }
                "reply" => {
                    team.send_reply(&id, args["text"].as_str().unwrap_or_default())?;
                    team.wait(&id, &cancel).await
                }
                _ => {
                    team.cancel(&id)?;
                    team.wait(&id, &cancel).await
                }
            }
        })
    }
}

/// A subagent's line to the orchestrator.
struct MessageTool {
    team: Arc<Team>,
    id: String,
    out: mpsc::UnboundedSender<Out>,
    reply: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<String>>>,
}

impl AsyncTool for MessageTool {
    fn def(&self) -> ToolDef {
        ToolDef {
            name: "message_orchestrator".into(),
            description: "Send the orchestrator a question or blocker (waits for its answer) or a progress note \
                          (returns at once)."
                .into(),
            parameters: json!({"type": "object", "properties": {
                "kind": {"type": "string", "enum": ["question", "blocker", "progress"]},
                "text": {"type": "string"}
            }, "required": ["kind", "text"]}),
        }
    }

    fn call(&self, args: Value, cancel: CancellationToken) -> ToolFuture {
        let team = self.team.clone();
        let id = self.id.clone();
        let out = self.out.clone();
        let reply = self.reply.clone();
        Box::pin(async move {
            let kind = args["kind"].as_str().unwrap_or("question").to_owned();
            let text = args["text"].as_str().unwrap_or_default().to_owned();
            team.mail(&id, "orchestrator", &kind, &text);
            if kind == "progress" {
                out.send(Out::Progress(text))
                    .map_err(|_| "the orchestrator is gone".to_string())?;
                return Ok("noted".into());
            }
            out.send(Out::Question(text))
                .map_err(|_| "the orchestrator is gone".to_string())?;
            let mut rx = reply.lock().await;
            tokio::select! {
                r = rx.recv() => r.map(|a| format!("orchestrator: {a}")).ok_or_else(|| "no answer".to_string()),
                _ = cancel.cancelled() => Err("cancelled".into()),
            }
        })
    }
}
