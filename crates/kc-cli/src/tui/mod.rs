//! `kc` / `kc resume`: the interactive TUI.
//!
//! The agent runs in a tokio task and owns itself while it works; the UI gets it back when the job ends.
//! Events, approval requests and key presses all arrive on channels and the screen is redrawn after each.

mod slash;
#[cfg(test)]
mod tests_app;
mod view;

use crate::common::ModelArgs;
use crate::run::{PermArgs, build_agent, root_of};
use kc_config::settings::{Mode, Settings};
use kc_core::agent::{Agent, Answer, Approval, Event, StopReason};
use kc_core::runlog::RunLog;
use kc_core::session::{self, SessionStore};
use kc_providers::{Completion, Role, StreamEvent};
use ratatui::crossterm::event::{self as ct, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Paragraph};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use view::{Entry, kilo};

#[derive(clap::Args, Clone)]
pub struct TuiArgs {
    /// Project folder (default: current folder).
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    #[command(flatten)]
    pub model: ModelArgs,
    #[command(flatten)]
    pub perms: PermArgs,
    #[command(flatten)]
    pub team: crate::common::TeamArgs,
    #[command(flatten)]
    pub mcp: crate::common::McpArgs,
    #[command(flatten)]
    pub desktop: crate::common::DesktopArgs,
    /// Model requests allowed per message before stopping.
    #[arg(long, default_value_t = kc_core::agent::DEFAULT_TURNS)]
    pub max_turns: u32,
    /// Write a JSONL log of requests, tool calls and permission decisions.
    #[arg(long)]
    pub json_log: Option<PathBuf>,
    /// Don't send a one-token request at start to load the prefix into the server's cache.
    #[arg(long)]
    pub no_warm: bool,
}

#[derive(clap::Args)]
pub struct ResumeArgs {
    /// Session id (or a unique prefix, or a number from `kc sessions`). Default: the latest.
    pub id: Option<String>,
    #[command(flatten)]
    pub tui: TuiArgs,
}

enum Job {
    Run(String),
    Compact,
    Warm,
}

enum Msg {
    Key(KeyEvent, bool),
    Paste(String),
    Resize,
    Agent(Event),
    /// An event from a subagent of the team.
    Sub(String, Event),
    Approval(Approval),
    Done(Box<Agent>, JobKind, Result<Option<StopReason>, String>),
    Warmed(Box<Agent>, Box<Result<Completion, String>>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Run,
    Compact,
}

/// Numbers for the status line.
#[derive(Default)]
struct Stats {
    prompt: u64,
    cached: u64,
    out: u64,
    decode_tps: Option<f64>,
    prefill_tps: Option<f64>,
}

pub struct App {
    args: TuiArgs,
    root: PathBuf,
    profile: String,
    context: u32,
    entries: Vec<Entry>,
    input: String,
    /// Byte offset into `input`.
    cursor: usize,
    history: Vec<String>,
    hist_pos: Option<usize>,
    /// Lines scrolled up from the bottom.
    scroll: usize,
    expand: bool,
    agent: Option<Box<Agent>>,
    mode: Mode,
    session_id: String,
    steer: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    cancel: Option<CancellationToken>,
    busy_since: Option<Instant>,
    busy_label: &'static str,
    approval: Option<Approval>,
    /// A plan-mode run finished: y approves, typed text revises.
    plan_review: bool,
    /// Mode to return to when a plan is approved.
    mode_before_plan: Mode,
    /// MCP servers' tools, connected once and given to every agent this session makes.
    mcp: Vec<std::sync::Arc<dyn kc_tools::Tool>>,
    /// Tasks typed while warming or compacting; run in order when the agent is free.
    pending: Vec<String>,
    open_text: Option<usize>,
    open_reason: Option<usize>,
    stats: Stats,
    tx: mpsc::UnboundedSender<Msg>,
    quit: bool,
    team: Option<crate::common::TeamHandle>,
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Default => "default",
        Mode::AcceptEdits => "accept-edits",
        Mode::Plan => "plan",
        Mode::Bypass => "bypass",
    }
}

/// Session files record the mode by its Rust name.
fn mode_from_debug(s: &str) -> Option<Mode> {
    match s {
        "Default" => Some(Mode::Default),
        "AcceptEdits" => Some(Mode::AcceptEdits),
        "Plan" => Some(Mode::Plan),
        "Bypass" => Some(Mode::Bypass),
        _ => None,
    }
}

pub fn sessions_dir(root: &std::path::Path) -> Option<PathBuf> {
    Settings::user_dir().map(|u| session::dir_for(&u, root))
}

/// Finds a session by number (1 = latest), id or id prefix.
pub fn find_session(root: &std::path::Path, key: Option<&str>) -> Result<PathBuf, String> {
    let dir = sessions_dir(root).ok_or("no home folder for sessions")?;
    let list = session::list(&dir);
    if list.is_empty() {
        return Err(format!("no sessions for {}", root.display()));
    }
    let Some(key) = key else {
        return Ok(list[0].path.clone());
    };
    if let Ok(n) = key.parse::<usize>()
        && (1..=list.len()).contains(&n)
    {
        return Ok(list[n - 1].path.clone());
    }
    let hits: Vec<_> = list.iter().filter(|s| s.id.starts_with(key)).collect();
    match hits.len() {
        1 => Ok(hits[0].path.clone()),
        0 => Err(format!("no session matching {key:?}")),
        n => Err(format!("{n} sessions match {key:?}; give more of the id")),
    }
}

/// `kc sessions`: this project's sessions, newest first.
pub fn list_sessions(cwd: &Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let root = root_of(cwd)?;
    let dir = sessions_dir(&root).ok_or("no home folder for sessions")?;
    let list = session::list(&dir);
    if list.is_empty() {
        println!("no sessions for {}", root.display());
    }
    for (i, s) in list.iter().enumerate() {
        println!(
            "{:>3}  {}  {:>4} msgs  {}",
            i + 1,
            s.id,
            s.messages,
            kc_tools::clip(&s.title, 70).replace('\n', " ")
        );
    }
    Ok(())
}

impl App {
    fn new(
        args: TuiArgs,
        root: PathBuf,
        profile: String,
        context: u32,
        tx: mpsc::UnboundedSender<Msg>,
    ) -> Self {
        Self {
            args,
            root,
            profile,
            context,
            entries: Vec::new(),
            input: String::new(),
            cursor: 0,
            history: Vec::new(),
            hist_pos: None,
            scroll: 0,
            expand: false,
            agent: None,
            mode: Mode::Default,
            session_id: String::new(),
            steer: Default::default(),
            cancel: None,
            busy_since: None,
            busy_label: "working",
            approval: None,
            plan_review: false,
            mode_before_plan: Mode::Default,
            mcp: Vec::new(),
            pending: Vec::new(),
            open_text: None,
            open_reason: None,
            stats: Stats::default(),
            tx,
            quit: false,
            team: None,
        }
    }

    fn new_agent(&self) -> Result<Agent, Box<dyn std::error::Error>> {
        let policy = self.args.perms.policy(&self.root)?;
        let log = match &self.args.json_log {
            Some(p) => RunLog::to_file(p)?,
            None => RunLog::none(),
        };
        let (_, mut agent) = build_agent(
            &self.root,
            &self.args.model,
            policy,
            self.args.max_turns,
            None,
            log,
            self.args.team.role_note(),
            true,
        )?;
        agent.add_tools(&self.mcp);
        Ok(agent)
    }

    fn install(&mut self, mut agent: Agent) {
        let (atx, mut arx) = mpsc::unbounded_channel();
        agent.set_approver(atx.clone());
        if let Some(h) = &self.team {
            h.team.shutdown();
        }
        self.team = None;
        if self.args.team.enabled() {
            let (etx, mut erx) = mpsc::unbounded_channel::<(String, Event)>();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                while let Some((id, e)) = erx.recv().await {
                    if tx.send(Msg::Sub(id, e)).is_err() {
                        break;
                    }
                }
            });
            let base = sessions_dir(&self.root).unwrap_or_else(std::env::temp_dir);
            let name = format!(
                "{}-team",
                agent
                    .session_id()
                    .map_or_else(session::new_id, str::to_owned)
            );
            let policy = agent.policy().clone();
            match self.args.team.attach(
                &mut agent,
                &self.root,
                policy,
                base.join(name),
                Some(atx),
                Some(etx),
            ) {
                Ok(h) => self.team = h,
                Err(e) => self.error(format!("team: {e}")),
            }
        }
        let tx = self.tx.clone();
        tokio::spawn(async move {
            while let Some(a) = arx.recv().await {
                if tx.send(Msg::Approval(a)).is_err() {
                    break;
                }
            }
        });
        self.steer = agent.steering();
        self.mode = agent.policy().mode();
        self.session_id = agent.session_id().unwrap_or("").to_owned();
        self.agent = Some(Box::new(agent));
    }

    /// Starts a fresh session.
    fn fresh(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let mut agent = self.new_agent()?;
        if let Some(dir) = sessions_dir(&self.root) {
            let store = SessionStore::create(&dir, &self.root, &self.profile)?;
            agent.attach_session(store, true);
        }
        self.install(agent);
        if let Some(i) = &self
            .agent
            .as_ref()
            .and_then(|a| a.config().instructions.clone())
        {
            self.info(format!(
                "project instructions: {} ({} chars)",
                i.file,
                i.text.len()
            ));
        }
        Ok(())
    }

    /// Loads a saved session and keeps appending to its file.
    fn load(&mut self, path: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        let d = session::load(path)?;
        let mut agent = self.new_agent()?;
        if !d.profile.is_empty() && d.profile != self.profile {
            self.warn(format!(
                "session was recorded with profile {}, continuing with {}",
                d.profile, self.profile
            ));
        }
        agent.resume(d.messages.clone());
        agent.attach_session(SessionStore::reopen(path)?, false);
        if let Some(m) = d.mode.as_deref().and_then(mode_from_debug) {
            agent.set_mode(m);
        }
        self.entries.clear();
        for m in d.messages.iter().skip(1) {
            match m.role {
                Role::User => self.entries.push(Entry::User {
                    text: m.content.clone(),
                    queued: false,
                }),
                Role::Assistant => {
                    if !m.content.trim().is_empty() {
                        self.entries.push(Entry::Assistant(m.content.clone()));
                    }
                    for c in &m.tool_calls {
                        self.entries.push(Entry::Tool {
                            name: c.name.clone(),
                            summary: kc_core::agent::summarize(&c.name, &c.arguments),
                            args: c.arguments.clone(),
                            ok: Some(true),
                            output: String::new(),
                        });
                    }
                }
                Role::Tool => {
                    if let Some(Entry::Tool { output, ok, .. }) = self
                        .entries
                        .iter_mut()
                        .rev()
                        .find(|e| matches!(e, Entry::Tool { output, .. } if output.is_empty()))
                    {
                        *ok = Some(
                            !m.content.starts_with("error:")
                                && !m.content.starts_with("not permitted"),
                        );
                        *output = m.content.clone();
                    }
                }
                Role::System => {}
            }
        }
        self.install(agent);
        self.info(format!(
            "resumed session {} ({} messages{})",
            d.id,
            d.messages.len(),
            if d.compactions > 0 {
                format!(", compacted {} times", d.compactions)
            } else {
                String::new()
            }
        ));
        Ok(())
    }

    fn info(&mut self, s: impl Into<String>) {
        self.entries.push(Entry::Info(s.into()));
    }
    fn warn(&mut self, s: impl Into<String>) {
        self.entries.push(Entry::Warn(s.into()));
    }
    fn error(&mut self, s: impl Into<String>) {
        self.entries.push(Entry::Error(s.into()));
    }

    fn busy(&self) -> bool {
        self.agent.is_none()
    }

    fn start(&mut self, job: Job) {
        let Some(mut agent) = self.agent.take() else {
            return;
        };
        let tx = self.tx.clone();
        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        self.busy_since = Some(Instant::now());
        self.busy_label = match job {
            Job::Run(_) => "working",
            Job::Compact => "compacting",
            Job::Warm => "warming the server",
        };
        self.open_text = None;
        self.open_reason = None;
        tokio::spawn(async move {
            let tx2 = tx.clone();
            let mut on = move |e: Event| {
                let _ = tx2.send(Msg::Agent(e));
            };
            match job {
                Job::Run(task) => {
                    let r = agent.run(&task, &mut on, &cancel).await;
                    let _ = tx.send(Msg::Done(
                        agent,
                        JobKind::Run,
                        r.map(Some).map_err(|e| e.to_string()),
                    ));
                }
                Job::Compact => {
                    let r = agent.compact(&mut on, &cancel).await;
                    let _ = tx.send(Msg::Done(
                        agent,
                        JobKind::Compact,
                        r.map(|_| None).map_err(|e| e.to_string()),
                    ));
                }
                Job::Warm => {
                    let r = agent.warm(&cancel).await;
                    let _ = tx.send(Msg::Warmed(agent, Box::new(r.map_err(|e| e.to_string()))));
                }
            }
        });
    }

    fn run_task(&mut self, task: String) {
        self.entries.push(Entry::User {
            text: task.clone(),
            queued: false,
        });
        self.scroll = 0;
        self.start(Job::Run(task));
    }

    fn finished(&mut self) {
        self.cancel = None;
        self.busy_since = None;
        self.open_text = None;
        self.open_reason = None;
        if let Some(next) = (!self.pending.is_empty()).then(|| self.pending.remove(0)) {
            // It was shown as queued when typed; show it again as it starts.
            self.run_task(next);
        }
    }

    fn on_agent(&mut self, e: Event) {
        match e {
            Event::Model(StreamEvent::Text(t)) => {
                self.open_reason = None;
                match self.open_text {
                    Some(i) => {
                        if let Entry::Assistant(s) = &mut self.entries[i] {
                            s.push_str(&t);
                        }
                    }
                    None => {
                        self.entries.push(Entry::Assistant(t));
                        self.open_text = Some(self.entries.len() - 1);
                    }
                }
            }
            Event::Model(StreamEvent::Reasoning(t)) => match self.open_reason {
                Some(i) => {
                    if let Entry::Reasoning(s) = &mut self.entries[i] {
                        s.push_str(&t);
                    }
                }
                None => {
                    self.entries.push(Entry::Reasoning(t));
                    self.open_reason = Some(self.entries.len() - 1);
                }
            },
            Event::Model(StreamEvent::ReasoningCapped) => {
                self.info("reasoning budget reached; asking for the answer")
            }
            Event::Model(StreamEvent::ToolCallStart { .. }) => {}
            Event::ToolStart {
                name,
                summary,
                args,
            } => {
                self.open_text = None;
                self.open_reason = None;
                self.entries.push(Entry::Tool {
                    name,
                    summary,
                    args,
                    ok: None,
                    output: String::new(),
                });
            }
            Event::ToolEnd { name, ok, preview } => {
                if let Some(Entry::Tool { ok: o, output, .. }) = self
                    .entries
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, Entry::Tool { name: n, ok: None, .. } if *n == name))
                {
                    *o = Some(ok);
                    *output = preview;
                }
            }
            Event::Refused {
                name,
                summary,
                reason,
            } => self.warn(format!("{name} {summary} refused: {reason}")),
            Event::Warning(w) => self.warn(w),
            Event::Info(i) => self.info(i),
            Event::Steered(s) => {
                if let Some(Entry::User { queued, .. }) = self
                    .entries
                    .iter_mut()
                    .find(|e| matches!(e, Entry::User { text, queued: true } if *text == s))
                {
                    *queued = false;
                }
                self.open_text = None;
                self.open_reason = None;
            }
            Event::Compacting => self.busy_label = "compacting",
            Event::Compacted {
                before,
                after,
                summary_tokens,
                secs,
            } => {
                self.busy_label = "working";
                self.info(format!(
                    "compacted: ~{} -> ~{} tokens ({summary_tokens}-token summary, {secs:.0}s)",
                    kilo(before),
                    kilo(after)
                ));
            }
            Event::TurnEnd { completion: c, .. } => {
                self.open_text = None;
                self.open_reason = None;
                self.stats = Stats {
                    prompt: c.usage.prompt_tokens,
                    cached: c.usage.cached_tokens,
                    out: c.usage.completion_tokens,
                    decode_tps: c
                        .server_timings
                        .as_ref()
                        .map(|t| t.predicted_per_second)
                        .filter(|t| *t > 0.0)
                        .or_else(|| c.decode_tps()),
                    prefill_tps: c
                        .server_timings
                        .as_ref()
                        .filter(|t| t.prompt_ms > 0.0 && t.prompt_n > 0)
                        .map(|t| t.prompt_n as f64 * 1000.0 / t.prompt_ms),
                };
            }
        }
    }

    fn on_done(
        &mut self,
        agent: Box<Agent>,
        kind: JobKind,
        res: Result<Option<StopReason>, String>,
    ) {
        let leftover = agent.take_steer();
        self.mode = agent.policy().mode();
        self.agent = Some(agent);
        match res {
            Err(e) => self.error(e),
            Ok(Some(stop)) => {
                if stop != StopReason::Done {
                    self.warn(format!("stopped: {stop:?}"));
                }
                if kind == JobKind::Run && stop == StopReason::Done && self.mode == Mode::Plan {
                    self.plan_review = true;
                }
            }
            Ok(None) => {}
        }
        if !leftover.is_empty() {
            // Interrupted before they went in: back to the input box to send or edit.
            self.entries
                .retain(|e| !matches!(e, Entry::User { queued: true, .. }));
            let text = leftover.join("\n");
            self.input = if self.input.is_empty() {
                text
            } else {
                format!("{text}\n{}", self.input)
            };
            self.cursor = self.input.len();
            self.info("interrupted: your queued message is back in the input box");
        }
        self.finished();
    }

    fn submit(&mut self) {
        let text = std::mem::take(&mut self.input);
        self.cursor = 0;
        self.hist_pos = None;
        let trimmed = text.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        if self.history.last() != Some(&trimmed) {
            self.history.push(trimmed.clone());
        }
        if let Some(a) = self.approval.take() {
            // Typed text while asked: deny, with the text as the reason.
            let _ = a.reply.send(Answer::Deny(Some(trimmed.clone())));
            self.warn(format!("denied {}: {trimmed}", a.tool));
            return;
        }
        if trimmed.starts_with('/') {
            slash::run(self, &trimmed);
            return;
        }
        if self.plan_review {
            // Feedback on the plan: keep planning.
            self.plan_review = false;
        }
        if !self.busy() {
            self.run_task(trimmed);
        } else if self.busy_label == "working" {
            self.steer.lock().expect("steer lock").push(trimmed.clone());
            self.entries.push(Entry::User {
                text: trimmed,
                queued: true,
            });
        } else {
            self.pending.push(trimmed.clone());
            self.entries.push(Entry::User {
                text: trimmed,
                queued: true,
            });
        }
        self.scroll = 0;
    }

    fn approve_plan(&mut self) {
        self.plan_review = false;
        let back = if self.mode_before_plan == Mode::Plan {
            Mode::AcceptEdits
        } else {
            self.mode_before_plan
        };
        if let Some(a) = &mut self.agent {
            a.set_mode(back);
            self.mode = back;
        }
        self.info(format!("plan approved; mode {}", mode_name(back)));
        self.run_task("The plan is approved. Implement it now.".into());
    }

    fn key(&mut self, k: KeyEvent, burst: bool) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        // Approval keys act only when nothing is typed, so a reason can be written.
        if self.approval.is_some() && self.input.is_empty() && !ctrl {
            let answer = match k.code {
                KeyCode::Char('y') | KeyCode::Char('1') => Some(Answer::Once),
                KeyCode::Char('a') | KeyCode::Char('2') => {
                    let rule = self.approval.as_ref().and_then(|a| a.suggestion.clone());
                    Some(rule.map_or(Answer::Once, Answer::Always))
                }
                KeyCode::Char('n') | KeyCode::Char('3') | KeyCode::Esc => Some(Answer::Deny(None)),
                _ => None,
            };
            if let Some(ans) = answer {
                let a = self.approval.take().expect("approval");
                if matches!(ans, Answer::Deny(_)) {
                    self.warn(format!("denied {}: {}", a.tool, a.summary));
                }
                let _ = a.reply.send(ans);
                return;
            }
        }
        if self.plan_review && self.input.is_empty() && !ctrl {
            match k.code {
                KeyCode::Char('y') => return self.approve_plan(),
                KeyCode::Esc => {
                    self.plan_review = false;
                    return;
                }
                _ => {}
            }
        }
        match k.code {
            KeyCode::Char('c') if ctrl => {
                if let Some(c) = &self.cancel {
                    c.cancel();
                    self.info("interrupted");
                } else if !self.input.is_empty() {
                    self.input.clear();
                    self.cursor = 0;
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Char('d') if ctrl && self.input.is_empty() && !self.busy() => self.quit = true,
            KeyCode::Esc => {
                if let Some(c) = &self.cancel {
                    c.cancel();
                    self.info("interrupted");
                }
            }
            KeyCode::Char('o') if ctrl => self.expand = !self.expand,
            KeyCode::Char('j') if ctrl => self.insert('\n'),
            KeyCode::Enter if alt || k.modifiers.contains(KeyModifiers::SHIFT) || burst => {
                self.insert('\n')
            }
            KeyCode::Enter => self.submit(),
            KeyCode::Char('u') if ctrl => {
                self.input.drain(..self.cursor);
                self.cursor = 0;
            }
            KeyCode::Char(c) => self.insert(c),
            KeyCode::Backspace => {
                if let Some(c) = self.input[..self.cursor].chars().next_back() {
                    self.cursor -= c.len_utf8();
                    self.input.remove(self.cursor);
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.input.len() {
                    self.input.remove(self.cursor);
                }
            }
            KeyCode::Left => {
                if let Some(c) = self.input[..self.cursor].chars().next_back() {
                    self.cursor -= c.len_utf8();
                }
            }
            KeyCode::Right => {
                if let Some(c) = self.input[self.cursor..].chars().next() {
                    self.cursor += c.len_utf8();
                }
            }
            KeyCode::Home => {
                self.cursor = self.input[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
            }
            KeyCode::End => {
                self.cursor += self.input[self.cursor..]
                    .find('\n')
                    .unwrap_or(self.input.len() - self.cursor)
            }
            KeyCode::Up if ctrl => self.scroll += 3,
            KeyCode::Down if ctrl => self.scroll = self.scroll.saturating_sub(3),
            KeyCode::PageUp => self.scroll += 15,
            KeyCode::PageDown => self.scroll = self.scroll.saturating_sub(15),
            KeyCode::Up if !self.input.contains('\n') => self.recall(-1),
            KeyCode::Down if !self.input.contains('\n') => self.recall(1),
            _ => {}
        }
    }

    fn insert(&mut self, c: char) {
        self.input.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    fn recall(&mut self, dir: i32) {
        if self.history.is_empty() {
            return;
        }
        let n = self.history.len();
        let pos = match (self.hist_pos, dir) {
            (None, -1) => Some(n - 1),
            (None, _) => None,
            (Some(0), -1) => Some(0),
            (Some(p), -1) => Some(p - 1),
            (Some(p), _) if p + 1 < n => Some(p + 1),
            (Some(_), _) => None,
        };
        self.hist_pos = pos;
        self.input = pos.map(|p| self.history[p].clone()).unwrap_or_default();
        self.cursor = self.input.len();
    }

    fn status_line(&self) -> Line<'static> {
        let sep = Span::styled(" │ ", Style::default().fg(Color::DarkGray));
        let used = self.stats.prompt + self.stats.out;
        let pct = 100.0 * used as f64 / f64::from(self.context.max(1));
        let ctx_color = if pct > 75.0 {
            Color::Yellow
        } else {
            Color::Gray
        };
        let mut s = vec![
            Span::styled(self.profile.clone(), Style::default().fg(Color::Cyan)),
            sep.clone(),
            Span::styled(
                format!("mode {}", mode_name(self.mode)),
                Style::default().fg(if self.mode == Mode::Plan {
                    Color::Magenta
                } else {
                    Color::Gray
                }),
            ),
            sep.clone(),
            Span::styled(
                format!(
                    "ctx {}/{} ({pct:.0}%)",
                    kilo(used),
                    kilo(u64::from(self.context))
                ),
                Style::default().fg(ctx_color),
            ),
        ];
        if self.stats.prompt > 0 {
            let hit = 100.0 * self.stats.cached as f64 / self.stats.prompt as f64;
            s.push(sep.clone());
            s.push(Span::styled(
                format!("cache {hit:.0}%"),
                Style::default().fg(if hit < 90.0 {
                    Color::Yellow
                } else {
                    Color::Gray
                }),
            ));
        }
        if let Some(p) = self.stats.prefill_tps {
            s.push(sep.clone());
            s.push(Span::raw(format!("prefill {p:.0} t/s")));
        }
        if let Some(d) = self.stats.decode_tps {
            s.push(sep.clone());
            s.push(Span::raw(format!("decode {d:.0} t/s")));
        }
        if let Some(t) = self.busy_since {
            const SPIN: [char; 4] = ['◐', '◓', '◑', '◒'];
            let e = t.elapsed();
            s.push(sep.clone());
            s.push(Span::styled(
                format!(
                    "{} {} {}s · esc to interrupt",
                    SPIN[(e.as_millis() / 250) as usize % 4],
                    self.busy_label,
                    e.as_secs()
                ),
                Style::default().fg(Color::Yellow),
            ));
        }
        Line::from(s)
    }

    fn draw(&self, f: &mut ratatui::Frame) {
        let area = f.area();
        let width = area.width as usize;
        let input_w = width.saturating_sub(4).max(8);
        let input_lines = view::wrap(&self.input, input_w, Style::default(), Span::raw(""), "");
        let input_h = (input_lines.len() as u16).clamp(1, 8) + 2;
        let [main, input_area, status] = Layout::vertical([
            Constraint::Min(1),
            Constraint::Length(input_h),
            Constraint::Length(1),
        ])
        .areas(area);

        // Transcript, bottom-anchored, scrolled up by `scroll` lines.
        let lines = view::transcript(&self.entries, width.saturating_sub(1), self.expand);
        let h = main.height as usize;
        let max_scroll = lines.len().saturating_sub(h);
        let scroll = self.scroll.min(max_scroll);
        let end = lines.len() - scroll;
        let start = end.saturating_sub(h);
        let mut shown: Vec<Line> = lines[start..end].to_vec();
        if shown.len() < h {
            let mut pad = vec![Line::raw(""); h - shown.len()];
            pad.append(&mut shown);
            shown = pad;
        }
        f.render_widget(Paragraph::new(Text::from(shown)), main);
        if scroll > 0 {
            let tag = format!(" ↑ {scroll} lines up · pgdn ");
            let w = tag.chars().count() as u16;
            let r = Rect::new(main.right().saturating_sub(w + 1), main.y, w, 1);
            f.render_widget(
                Paragraph::new(Span::styled(tag, Style::default().bg(Color::DarkGray))),
                r,
            );
        }

        // Input box; its title doubles as the prompt for approvals and plan review.
        let (title, color) = if let Some(a) = &self.approval {
            let always = a
                .suggestion
                .as_deref()
                .map(|r| format!(" · a always ({r})"))
                .unwrap_or_default();
            (
                format!(
                    " allow {}: {}? y once{always} · n no · or type why not ",
                    a.tool, a.summary
                ),
                Color::Yellow,
            )
        } else if self.plan_review {
            (
                " plan ready: y approve and implement · type feedback to revise · esc dismiss "
                    .to_owned(),
                Color::Magenta,
            )
        } else if self.busy() && self.busy_label == "working" {
            (
                " message (goes in before the next request) ".to_owned(),
                Color::DarkGray,
            )
        } else {
            (
                " message · / for commands · ctrl+o expand ".to_owned(),
                Color::DarkGray,
            )
        };
        let block = Block::bordered()
            .title(Span::styled(
                kc_tools::clip(&title, width.saturating_sub(4)),
                Style::default().fg(color),
            ))
            .border_style(Style::default().fg(color));
        let inner = block.inner(input_area);
        let visible = inner.height as usize;
        let (cy, cx) = cursor_pos(&self.input[..self.cursor], input_w);
        let first = (cy + 1).saturating_sub(visible);
        let text: Vec<Line> = input_lines.into_iter().skip(first).take(visible).collect();
        f.render_widget(Paragraph::new(Text::from(text)).block(block), input_area);
        f.set_cursor_position(Position::new(
            inner.x + cx as u16,
            inner.y + (cy - first) as u16,
        ));

        f.render_widget(
            Paragraph::new(self.status_line()).style(Style::default().add_modifier(Modifier::DIM)),
            status,
        );
    }
}

/// Row and column of the end of `before` when hard-wrapped at `width` (same rule as `view::wrap`).
fn cursor_pos(before: &str, width: usize) -> (usize, usize) {
    use unicode_width::UnicodeWidthChar;
    let width = width.max(8);
    let (mut row, mut col) = (0, 0);
    for ch in before.chars() {
        if ch == '\n' {
            row += 1;
            col = 0;
            continue;
        }
        let w = if ch == '\t' {
            4
        } else {
            ch.width().unwrap_or(0)
        };
        if col + w > width && col > 0 {
            row += 1;
            col = 0;
        }
        col += w;
    }
    (row, col)
}

/// Reads terminal events on a thread. A key that arrives with more input already waiting is part of a
/// paste (Windows consoles deliver pastes as keystrokes), so Enter there becomes a newline, not a submit.
fn spawn_input(tx: mpsc::UnboundedSender<Msg>) {
    std::thread::spawn(move || {
        while let Ok(ev) = ct::read() {
            let burst = ct::poll(Duration::ZERO).unwrap_or(false);
            let msg = match ev {
                ct::Event::Key(k) if k.kind != KeyEventKind::Release => Msg::Key(k, burst),
                ct::Event::Paste(p) => Msg::Paste(p),
                ct::Event::Resize(..) => Msg::Resize,
                _ => continue,
            };
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
}

pub async fn main(
    args: TuiArgs,
    resume: Option<Option<String>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let root = root_of(&args.cwd)?;
    let (p, _) = args.model.load()?;
    let resume_path = match &resume {
        Some(key) => Some(find_session(&root, key.as_deref())?),
        None => None,
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut app = App::new(
        args.clone(),
        root.clone(),
        p.name.clone(),
        p.context,
        tx.clone(),
    );
    app.mcp = args.mcp.connect(&root);
    app.mcp.extend(args.desktop.tools(&p));
    app.info(format!(
        "Kairos Code {} · {} · {} · /help for commands",
        env!("CARGO_PKG_VERSION"),
        p.name,
        root.display()
    ));
    match &resume_path {
        Some(path) => app.load(path)?,
        None => app.fresh()?,
    }
    if !args.no_warm {
        app.start(Job::Warm);
    }

    let mut term = ratatui::init();
    spawn_input(tx.clone());
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let res: Result<(), Box<dyn std::error::Error>> = async {
        loop {
            term.draw(|f| app.draw(f))?;
            if app.quit {
                break;
            }
            tokio::select! {
                m = rx.recv() => {
                    let Some(m) = m else { break };
                    app.handle(m);
                    // Drain whatever else is ready before redrawing: streaming tokens arrive in bursts.
                    while let Ok(m) = rx.try_recv() {
                        app.handle(m);
                    }
                }
                _ = tick.tick(), if app.busy_since.is_some() => {}
            }
        }
        Ok(())
    }
    .await;
    if let Some(c) = &app.cancel {
        c.cancel();
    }
    ratatui::restore();
    res?;
    if !app.session_id.is_empty() {
        println!(
            "session {} · continue with: kc resume {}",
            app.session_id, app.session_id
        );
    }
    Ok(())
}

impl App {
    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Key(k, burst) => self.key(k, burst),
            Msg::Paste(p) => {
                for c in p.chars().filter(|c| *c != '\r') {
                    self.insert(c);
                }
            }
            Msg::Resize => {}
            Msg::Agent(e) => self.on_agent(e),
            Msg::Sub(id, e) => {
                if let Some(l) = crate::common::sub_line(&id, &e) {
                    self.info(l);
                }
            }
            Msg::Approval(a) => {
                self.scroll = 0;
                self.approval = Some(a);
            }
            Msg::Done(agent, kind, res) => self.on_done(agent, kind, res),
            Msg::Warmed(agent, res) => {
                self.agent = Some(agent);
                match *res {
                    Ok(c) => {
                        let t = c.server_timings.as_ref();
                        self.info(format!(
                            "server warm: prefix {} tokens ({} cached) in {:.1}s",
                            c.usage.prompt_tokens,
                            t.map_or(c.usage.cached_tokens, |t| t.cache_n),
                            c.timing.total.as_secs_f64()
                        ));
                    }
                    Err(e) => self.warn(format!("warm-up failed: {e}")),
                }
                self.finished();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_follows_wrapping() {
        assert_eq!(cursor_pos("", 10), (0, 0));
        assert_eq!(cursor_pos("abc", 10), (0, 3));
        assert_eq!(cursor_pos("abcdefghijk", 10), (1, 1));
        assert_eq!(cursor_pos("ab\ncd", 10), (1, 2));
    }

    #[test]
    fn modes_round_trip_through_session_names() {
        for m in [Mode::Default, Mode::AcceptEdits, Mode::Plan, Mode::Bypass] {
            assert_eq!(mode_from_debug(&format!("{m:?}")), Some(m));
        }
    }
}
