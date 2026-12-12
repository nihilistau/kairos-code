//! Shared by the subcommands: loading a profile into a backend, and printing agent events.

use kc_config::profile::{self, Profile};
use kc_core::agent::Event;
use kc_providers::{Backend, ReasoningControl, StreamEvent};
use std::io::{IsTerminal, Write};

/// MCP servers: `~/.kairos-code/mcp.json`, the project's `.mcp.json` and any `--mcp-config` files.
#[derive(clap::Args, Clone, Default)]
pub struct McpArgs {
    /// Another MCP config file (`.mcp.json` format). Repeatable.
    #[arg(long = "mcp-config")]
    pub mcp_config: Vec<std::path::PathBuf>,
    /// Don't start any MCP servers.
    #[arg(long)]
    pub no_mcp: bool,
}

impl McpArgs {
    /// Starts the configured servers and returns their tools; problems are printed, not fatal.
    pub fn connect(&self, root: &std::path::Path) -> Vec<std::sync::Arc<dyn kc_tools::Tool>> {
        if self.no_mcp {
            return Vec::new();
        }
        let user = kc_config::settings::Settings::user_dir();
        let loaded = kc_mcp::config::load(root, user.as_deref(), &self.mcp_config);
        for w in &loaded.warnings {
            eprintln!("warning: {w}");
        }
        if loaded.servers.is_empty() {
            return Vec::new();
        }
        let set = kc_mcp::McpSet::connect(&loaded.servers);
        for w in &set.warnings {
            eprintln!("warning: {w}");
        }
        let names: Vec<&str> = set.clients.iter().map(|c| c.name.as_str()).collect();
        eprintln!("MCP: {} ({} tools)", names.join(", "), set.tools.len());
        set.tools
    }
}

/// Computer use (Windows), the Blender and Godot bridges, and the model that reads screenshots and renders.
#[derive(clap::Args, Clone, Default)]
pub struct DesktopArgs {
    /// Give the agent the desktop: windows, UI Automation trees, clicks and keys, launching apps. Each app
    /// still needs permission (`Screen(app)` to look, `Desktop(app)` to act).
    #[arg(long)]
    pub desktop: bool,
    /// Give the agent Blender and Godot (whichever is installed; `KC_BLENDER` / `KC_GODOT` point at them):
    /// headless scripts, renders, runs and checks. Runs ask unless a `Blender` / `Godot` rule allows them.
    #[arg(long)]
    pub apps: bool,
    /// Profile that reads screenshots and renders (default: the main profile, if it has `vision = true`).
    #[arg(long, value_name = "PROFILE")]
    pub vision: Option<String>,
}

impl DesktopArgs {
    pub fn tools(&self, main: &Profile) -> Vec<std::sync::Arc<dyn kc_tools::Tool>> {
        let desktop = self.desktop && kc_desktop::supported();
        if self.desktop && !desktop {
            eprintln!("warning: --desktop needs Windows; no desktop tools");
        }
        if !desktop && !self.apps {
            return Vec::new();
        }
        let vision = self.vision(main).map(std::sync::Arc::new);
        let reader = vision
            .as_ref()
            .map_or("nobody (no vision profile)", |v| v.name.as_str())
            .to_owned();
        let mut tools = Vec::new();
        if desktop {
            eprintln!("Desktop: on; screenshots read by {reader}");
            tools.extend(kc_desktop::tools(vision.clone()));
        }
        if self.apps {
            let apps = kc_apps::Apps::find();
            let show = |p: &Option<std::path::PathBuf>| {
                p.as_ref()
                    .map_or("not found".to_owned(), |p| p.display().to_string())
            };
            eprintln!(
                "Apps: Blender {}; Godot {}; images read by {reader}",
                show(&apps.blender),
                show(&apps.godot)
            );
            tools.extend(kc_apps::tools(&apps, vision));
        }
        tools
    }

    fn vision(&self, main: &Profile) -> Option<kc_desktop::Vision> {
        let profile = match self.vision.as_deref() {
            Some(name) => match profile::named(name) {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!("warning: vision profile {name}: {e}");
                    None
                }
            },
            None => main.vision.then(|| main.clone()),
        }?;
        match Backend::from_profile(&profile) {
            Ok(b) => Some(kc_desktop::Vision {
                backend: std::sync::Arc::new(b),
                name: profile.name.clone(),
                max_tokens: 1500,
            }),
            Err(e) => {
                eprintln!("warning: vision profile {}: {e}", profile.name);
                None
            }
        }
    }
}

#[derive(clap::Args, Clone)]
pub struct ModelArgs {
    /// Profile name (looked up in profiles/) or path to a profile TOML.
    #[arg(
        short = 'P',
        long,
        default_value = profile::DEFAULT,
        env = "KC_PROFILE"
    )]
    pub profile: String,
    /// Turn thinking on (overrides the profile).
    #[arg(long, conflicts_with = "no_think")]
    pub think: bool,
    /// Turn thinking off (overrides the profile).
    #[arg(long)]
    pub no_think: bool,
    /// Reasoning-token budget (overrides the profile).
    #[arg(long)]
    pub budget: Option<u32>,
    /// Maximum output tokens per request (overrides the profile).
    #[arg(long)]
    pub max_tokens: Option<u32>,
    /// Compact the conversation when the prompt passes this fraction of the context (0 = never).
    #[arg(long)]
    pub compact_at: Option<f32>,
    /// End each turn with a line giving the turn and its limit, how full the context is and the time so far.
    #[arg(long)]
    pub meter: bool,
}

impl ModelArgs {
    pub fn load(&self) -> Result<(Profile, Backend), Box<dyn std::error::Error>> {
        let p = profile::named(&self.profile)?;
        let b = Backend::from_profile(&p)?;
        Ok((p, b))
    }

    pub fn reasoning(&self, p: &Profile) -> ReasoningControl {
        ReasoningControl {
            enabled: if self.think {
                true
            } else if self.no_think {
                false
            } else {
                p.reasoning.thinking
            },
            budget: self.budget.or(p.reasoning.budget),
        }
    }
}

/// Prints agent events: text to stdout, everything else compactly to stderr.
pub struct Printer {
    pub show_reasoning: bool,
    color: bool,
    in_reasoning: bool,
    at_line_start: bool,
    /// One dim line per request: prompt, cache hit, output, speed.
    pub turn_stats: bool,
}

/// `turn 3 | prompt 12345 (99% cached) | out 210 | 35 tok/s | 6.1s`
pub fn turn_line(turn: u32, c: &kc_providers::Completion) -> String {
    let u = &c.usage;
    let hit = if u.prompt_tokens > 0 {
        100.0 * u.cached_tokens as f64 / u.prompt_tokens as f64
    } else {
        0.0
    };
    let mut s = format!(
        "turn {turn} | prompt {} ({hit:.0}% cached) | out {}",
        u.prompt_tokens, u.completion_tokens
    );
    // llama-server's own rate when it sent one; the client-side rate needs streamed chunks, which a
    // tool-call-only turn may not have.
    let tps = c
        .server_timings
        .as_ref()
        .map(|t| t.predicted_per_second)
        .filter(|t| *t > 0.0)
        .or_else(|| c.decode_tps());
    if let Some(t) = tps {
        s.push_str(&format!(" | {t:.0} tok/s"));
    }
    s.push_str(&format!(" | {:.1}s", c.timing.total.as_secs_f64()));
    s
}

impl Printer {
    pub fn new(show_reasoning: bool) -> Self {
        Self {
            show_reasoning,
            color: std::io::stderr().is_terminal(),
            in_reasoning: false,
            at_line_start: true,
            turn_stats: true,
        }
    }

    fn dim(&self, s: &str) -> String {
        if self.color {
            format!("\x1b[2m{s}\x1b[0m")
        } else {
            s.to_owned()
        }
    }

    fn end_reasoning(&mut self) {
        if self.in_reasoning {
            if self.color {
                eprint!("\x1b[0m");
            }
            eprintln!();
            self.in_reasoning = false;
        }
    }

    fn newline(&mut self) {
        if !self.at_line_start {
            println!();
            self.at_line_start = true;
        }
    }

    pub fn event(&mut self, e: Event) {
        match e {
            Event::Model(StreamEvent::Reasoning(r)) if self.show_reasoning => {
                if !self.in_reasoning && self.color {
                    eprint!("\x1b[2m");
                }
                self.in_reasoning = true;
                eprint!("{r}");
            }
            Event::Model(StreamEvent::Text(t)) => {
                self.end_reasoning();
                print!("{t}");
                self.at_line_start = t.ends_with('\n');
                let _ = std::io::stdout().flush();
            }
            Event::Model(StreamEvent::ReasoningCapped) => {
                self.end_reasoning();
                eprintln!(
                    "{}",
                    self.dim("[reasoning budget reached; asking for the answer]")
                );
            }
            Event::ToolStart { name, summary, .. } => {
                self.end_reasoning();
                self.newline();
                eprintln!("{}", self.dim(&format!("> {name}: {summary}")));
            }
            Event::ToolEnd {
                ok: false, preview, ..
            } => {
                let first = preview.lines().next().unwrap_or("").to_owned();
                eprintln!("{}", self.dim(&format!("  x {first}")));
            }
            Event::Refused {
                name,
                summary,
                reason,
            } => {
                self.end_reasoning();
                self.newline();
                eprintln!(
                    "{}",
                    self.dim(&format!("> {name}: {summary} refused ({reason})"))
                );
            }
            Event::Warning(w) => {
                self.end_reasoning();
                self.newline();
                eprintln!("warning: {w}");
            }
            Event::Info(i) => {
                self.end_reasoning();
                self.newline();
                eprintln!("{}", self.dim(&i));
            }
            Event::Compacted {
                before,
                after,
                summary_tokens,
                secs,
            } => {
                self.end_reasoning();
                self.newline();
                eprintln!(
                    "{}",
                    self.dim(&format!(
                        "[compacted: ~{before} -> ~{after} tokens, {summary_tokens}-token summary, {secs:.0}s]"
                    ))
                );
            }
            Event::TurnEnd { turn, completion } => {
                self.end_reasoning();
                if self.turn_stats {
                    self.newline();
                    eprintln!("{}", self.dim(&turn_line(turn, &completion)));
                }
            }
            _ => {}
        }
    }
}

/// Orchestration flags, shared by `kc run`, `kc eval` and the TUI.
#[derive(clap::Args, Clone, Default)]
pub struct TeamArgs {
    /// Profile for worker subagents, or `harness:<name>` for another harness (`kc harnesses`). Turns orchestration on: the main agent becomes the orchestrator and gets
    /// delegate / wait / reply / cancel.
    #[arg(long)]
    pub worker: Option<String>,
    /// Profile (or `harness:<name>`) for reviewer subagents (default: the worker's).
    #[arg(long)]
    pub reviewer: Option<String>,
    /// Profile that plans the task first (`kc run`, `kc eval`): the planner writes .kc/plan/, and the agent
    /// doing the work follows it. Works with or without --worker.
    #[arg(long)]
    pub planner: Option<String>,
    /// Model requests per subagent.
    #[arg(long, default_value_t = 80)]
    pub worker_turns: u32,
    /// Model requests per reviewer: a review reads and runs checks, it doesn't rebuild.
    #[arg(long, default_value_t = kc_core::team::REVIEWER_TURNS)]
    pub reviewer_turns: u32,
    /// Stop a subagent that keeps repeating calls with the same results, after this many points (a repeated
    /// result is 1, a circle of calls 3). 0 never stops one.
    #[arg(long, default_value_t = kc_core::team::TEAM_STALL_AFTER)]
    pub stall_after: u32,
    /// Wall-clock limit per subagent, in minutes.
    #[arg(long)]
    pub worker_minutes: Option<u64>,
    /// Dollars the whole team may spend on cloud models; at the cap agents stop and no new subagents start.
    #[arg(long)]
    pub max_spend: Option<f64>,
    /// Don't park subagents' KV with llama-server slot save/restore (they re-prefill instead).
    #[arg(long)]
    pub no_park: bool,
}

/// A team attached to an orchestrator agent.
pub struct TeamHandle {
    pub team: std::sync::Arc<kc_core::team::Team>,
    pub slots: std::sync::Arc<kc_core::slots::SlotRegistry>,
    pub spend: std::sync::Arc<kc_core::agent::Spend>,
}

impl TeamHandle {
    /// One line for the end of a run: subagents, their tokens, spend and slot swaps.
    pub async fn summary(&self) -> String {
        let done = self.team.finished.lock().expect("finished lock").clone();
        let out: u64 = done.iter().map(|(_, _, t)| t.completion_tokens).sum();
        let reqs: u32 = done.iter().map(|(_, _, t)| t.requests).sum();
        let mut s = format!(
            "team: {} subagents ({} requests, {} output tokens) | spend ${:.4}",
            done.len(),
            reqs,
            out,
            self.spend.used()
        );
        for m in self.slots.all() {
            let st = m.stats().await;
            s.push_str(&format!(
                " | slot {}: {} handovers, {} saves ({:.0} ms), {} restores ({:.0} ms), {} dropped{}",
                m.server,
                st.handovers,
                st.saves,
                st.save_ms,
                st.restores,
                st.restore_ms,
                st.skipped,
                if m.parking().await {
                    ""
                } else {
                    ", parking off"
                }
            ));
        }
        s
    }
}

impl TeamArgs {
    pub fn enabled(&self) -> bool {
        self.worker.is_some()
    }

    pub fn role_note(&self) -> Option<String> {
        self.enabled()
            .then(|| kc_core::team::orchestrator_note(self.worker_slots()))
    }

    /// Slots on the workers' server (the worker profile's `slots`); 1 for a harness or an unknown name.
    fn worker_slots(&self) -> u32 {
        self.worker
            .as_deref()
            .and_then(|w| profile::named(w).ok())
            .map_or(1, |p| p.slots)
    }

    /// Makes `agent` the orchestrator of a new team whose files go in `dir`. None when orchestration is off.
    #[allow(clippy::too_many_arguments)]
    pub fn attach(
        &self,
        agent: &mut kc_core::agent::Agent,
        root: &std::path::Path,
        policy: kc_core::permissions::Policy,
        dir: std::path::PathBuf,
        approver: Option<tokio::sync::mpsc::UnboundedSender<kc_core::agent::Approval>>,
        events: Option<tokio::sync::mpsc::UnboundedSender<(String, Event)>>,
    ) -> Result<Option<TeamHandle>, Box<dyn std::error::Error>> {
        use kc_core::team::{RoleSpec, Team, TeamConfig};
        use std::sync::Arc;
        let Some(worker) = &self.worker else {
            return Ok(None);
        };
        // `harness:NAME` is another harness; a bare name is a profile, else a harness of that name.
        let spec = |name: &str| -> Result<RoleSpec, Box<dyn std::error::Error>> {
            let explicit = name.strip_prefix("harness:");
            let found = match explicit {
                Some(h) => Err(format!("no harness {h:?} (kc harnesses lists them)").into()),
                None => profile::named(name).map_err(Box::<dyn std::error::Error>::from),
            };
            let (profile, harness) = match found {
                Ok(p) => (p, None),
                Err(e) => match kc_config::harness::named(explicit.unwrap_or(name), Some(root)) {
                    Some(h) => {
                        let h = h?;
                        // The role runs no kc model; the profile only names it in summaries.
                        let mut p = profile::named(profile::DEFAULT)?;
                        p.name = format!("harness:{}", h.name);
                        (p, Some(h))
                    }
                    None => return Err(e),
                },
            };
            Ok(RoleSpec {
                profile,
                harness,
                max_turns: self.worker_turns,
                max_total_tokens: None,
                wall: self
                    .worker_minutes
                    .map(|m| std::time::Duration::from_secs(m * 60)),
            })
        };
        let mut roles = std::collections::HashMap::new();
        roles.insert("worker".to_owned(), spec(worker)?);
        let mut reviewer = spec(self.reviewer.as_deref().unwrap_or(worker))?;
        reviewer.max_turns = self.reviewer_turns;
        roles.insert("reviewer".to_owned(), reviewer);
        let tag = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "team".into());
        let slots = Arc::new(
            kc_core::slots::SlotRegistry::new(&tag, !self.no_park).with_slots(self.worker_slots()),
        );
        let spend = Arc::new(kc_core::agent::Spend {
            cap: self.max_spend,
            ..Default::default()
        });
        let team = Team::new(TeamConfig {
            root: root.to_path_buf(),
            roles,
            policy,
            dir,
            spend: spend.clone(),
            slots: slots.clone(),
            approver,
            instructions: agent.config().instructions.clone(),
            knowledge: agent.config().knowledge.clone(),
            stall_after: self.stall_after,
            events,
            compact_at: agent.config().compact_at,
            meter: agent.config().meter,
            tools: agent.extra_tools().to_vec(),
        })?;
        agent.id = "orchestrator".into();
        agent.cfg_turn_nudge_at(kc_core::team::TEAM_NUDGE_AT);
        agent.cfg_writes_under(Some(kc_core::team::ORCHESTRATOR_WRITES.into()));
        agent.set_spend(spend.clone());
        if let Some(m) = slots.for_backend(agent.backend()) {
            agent.set_slots(m);
        }
        for t in team.tools() {
            agent.add_async_tool(t);
        }
        Ok(Some(TeamHandle { team, slots, spend }))
    }
}

/// One dim line per subagent event worth seeing: its tool calls, refusals, warnings and turn stats.
pub fn sub_line(id: &str, e: &Event) -> Option<String> {
    Some(match e {
        Event::ToolStart { name, summary, .. } => format!("[{id}] > {name}: {summary}"),
        Event::ToolEnd {
            ok: false, preview, ..
        } => format!("[{id}]   x {}", preview.lines().next().unwrap_or_default()),
        Event::Refused {
            name,
            summary,
            reason,
        } => format!("[{id}] > {name}: {summary} refused ({reason})"),
        Event::Warning(w) => format!("[{id}] warning: {w}"),
        Event::Compacted { before, after, .. } => {
            format!("[{id}] compacted ~{before} -> ~{after} tokens")
        }
        Event::TurnEnd { turn, completion } => format!("[{id}] {}", turn_line(*turn, completion)),
        _ => return None,
    })
}
