//! `kc run`: the agent, headless.

use crate::common::{McpArgs, ModelArgs, Printer, TeamArgs};
use kc_config::settings::{Mode, Settings};
use kc_core::agent::DEFAULT_TURNS;
use kc_core::agent::{Agent, Config, DEFAULT_COMPACT_AT, StopReason, Totals};
use kc_core::permissions::Policy;
use kc_core::runlog::RunLog;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[derive(clap::Args)]
pub struct RunArgs {
    /// The task. Repeat to run several tasks one after another in the same session.
    #[arg(short, long)]
    pub prompt: Vec<String>,
    /// Read tasks from a file, separated by lines holding only `---`; they run after any -p tasks.
    #[arg(long)]
    pub prompt_file: Option<PathBuf>,
    /// Continue a saved session (number from `kc sessions`, id, or id prefix; `last` for the latest).
    #[arg(long)]
    pub resume: Option<String>,
    /// Project folder the agent works in (default: current folder).
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    #[command(flatten)]
    pub model: ModelArgs,
    #[command(flatten)]
    pub perms: PermArgs,
    #[command(flatten)]
    pub team: TeamArgs,
    #[command(flatten)]
    pub mcp: McpArgs,
    #[command(flatten)]
    pub desktop: crate::common::DesktopArgs,
    /// Model requests allowed before stopping.
    #[arg(long, default_value_t = DEFAULT_TURNS)]
    pub max_turns: u32,
    /// Stop after this many completion tokens in total.
    #[arg(long)]
    pub max_total_tokens: Option<u64>,
    /// Write a JSONL log of requests, tool calls and permission decisions.
    #[arg(long)]
    pub json_log: Option<PathBuf>,
    /// Show the model's reasoning as it streams.
    #[arg(long)]
    pub show_reasoning: bool,
    /// Print the fixed prefix size, mode and rules, then stop without calling the model.
    #[arg(long)]
    pub dry_run: bool,
    /// Leave out skills, memory and notes (no index in the prompt, no skill/memory/notes tools).
    #[arg(long)]
    pub no_knowledge: bool,
    /// Don't save the conversation as a session (`kc resume` can pick up saved ones).
    #[arg(long)]
    pub no_session: bool,
}

#[derive(clap::Args, Clone, Default)]
pub struct PermArgs {
    /// Permission mode: default, accept-edits, plan, bypass (bypass needs --yolo).
    #[arg(long)]
    pub mode: Option<Mode>,
    /// Allow rule, e.g. 'Shell(cargo test:*)' or 'Edit(src/**)'. Repeatable.
    #[arg(long = "allow")]
    pub allow: Vec<String>,
    /// Ask rule (refused in headless runs). Repeatable.
    #[arg(long = "ask")]
    pub ask: Vec<String>,
    /// Deny rule. Repeatable.
    #[arg(long = "deny")]
    pub deny: Vec<String>,
    /// Let mode bypass take effect: everything is allowed. For sandboxed runs only.
    #[arg(long)]
    pub yolo: bool,
}

impl PermArgs {
    pub fn policy(&self, root: &std::path::Path) -> Result<Policy, Box<dyn std::error::Error>> {
        let mut s = Settings::load(root, Settings::user_dir().as_deref())?;
        s.add_flags(self.mode, &self.allow, &self.ask, &self.deny)?;
        Ok(Policy {
            settings: s,
            root: root.to_path_buf(),
            bypass_allowed: self.yolo,
        })
    }
}

/// The agent for `root`. With `knowledge`, it gets the project's and user's skills, memory and notes
/// (`kc eval` leaves them out so runs stay comparable across machines).
#[allow(clippy::too_many_arguments)]
pub fn build_agent(
    root: &std::path::Path,
    model: &ModelArgs,
    policy: Policy,
    max_turns: u32,
    max_total_tokens: Option<u64>,
    log: RunLog,
    role_note: Option<String>,
    knowledge: bool,
) -> Result<(kc_config::profile::Profile, Agent), Box<dyn std::error::Error>> {
    let (p, backend) = model.load()?;
    let mut cfg = Config::from_profile(&p);
    cfg.reasoning = model.reasoning(&p);
    if model.no_think {
        // Thinking switched off outright: planning turns too.
        cfg.plan_reasoning = None;
    } else if let Some(pr) = &mut cfg.plan_reasoning {
        pr.budget = cfg.reasoning.budget.or(pr.budget);
    }
    cfg.max_turns = max_turns;
    cfg.max_total_tokens = max_total_tokens;
    cfg.max_tokens = model.max_tokens.or(p.sampler.max_tokens);
    cfg.compact_at = model.compact_at.unwrap_or(DEFAULT_COMPACT_AT);
    cfg.meter = model.meter;
    cfg.instructions = kc_core::instructions::find(root);
    cfg.role_note = role_note;
    let know = knowledge.then(|| {
        kc_core::knowledge::Knowledge::load(
            root,
            kc_config::settings::Settings::user_dir().as_deref(),
        )
    });
    cfg.knowledge = know.as_ref().and_then(|k| k.prompt());
    let mut agent = Agent::new(backend, kc_tools::Ctx::new(root), policy, cfg, log);
    if let Some(k) = &know {
        agent.add_tools(&k.tools());
    }
    Ok((p, agent))
}

pub fn root_of(cwd: &Option<PathBuf>) -> std::io::Result<PathBuf> {
    let dir = match cwd {
        Some(d) => d.clone(),
        None => std::env::current_dir()?,
    };
    let abs = std::fs::canonicalize(&dir)?;
    // Windows canonical paths carry a \\?\ prefix that other tools and the model trip over.
    let s = abs.to_string_lossy();
    Ok(PathBuf::from(
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
    ))
}

pub async fn run(a: RunArgs) -> Result<(), Box<dyn std::error::Error>> {
    let root = root_of(&a.cwd)?;
    let policy = a.perms.policy(&root)?;
    let log = match &a.json_log {
        Some(p) => RunLog::to_file(p)?,
        None => RunLog::none(),
    };
    let mode = policy.mode();
    let team_policy = policy.clone();
    let (p, mut agent) = build_agent(
        &root,
        &a.model,
        policy,
        a.max_turns,
        a.max_total_tokens,
        log,
        a.team.role_note(),
        !a.no_knowledge,
    )?;
    agent.add_tools(&a.mcp.connect(&root));
    agent.add_tools(&a.desktop.tools(&p));
    let (prefix, exact) = agent.prefix_tokens().await;
    eprintln!(
        "kc run | {} | {} | mode {mode:?} | fixed prefix {}{prefix} tokens (system + {} tools)",
        p.name,
        root.display(),
        if exact { "" } else { "~" },
        agent.tool_defs().len()
    );
    if a.dry_run {
        eprint!("{}", settings_view(&a, &root)?);
        return Ok(());
    }
    let mut tasks: Vec<String> = a.prompt.iter().map(|t| t.trim().to_owned()).collect();
    if let Some(f) = &a.prompt_file {
        let text = std::fs::read_to_string(f)?;
        tasks.extend(split_tasks(&text));
    }
    tasks.retain(|t| !t.is_empty());
    if tasks.is_empty() {
        return Err("give the task with -p (or --prompt-file)".into());
    }
    if let Some(key) = &a.resume {
        let key = (key != "last").then_some(key.as_str());
        let path = crate::tui::find_session(&root, key)?;
        let d = kc_core::session::load(&path)?;
        eprintln!("resuming session {} ({} messages)", d.id, d.messages.len());
        agent.resume(d.messages);
        agent.attach_session(kc_core::session::SessionStore::reopen(&path)?, false);
    } else if !a.no_session
        && let Some(dir) = crate::tui::sessions_dir(&root)
    {
        let store = kc_core::session::SessionStore::create(&dir, &root, &p.name)?;
        eprintln!("session {} (kc resume {})", store.id, store.id);
        agent.attach_session(store, true);
    }
    let team = if a.team.enabled() {
        let base = crate::tui::sessions_dir(&root).unwrap_or_else(std::env::temp_dir);
        let name = match agent.session_id() {
            Some(id) => format!("{id}-team"),
            None => format!("{}-team", kc_core::session::new_id()),
        };
        let (tx, mut rx) =
            tokio::sync::mpsc::unbounded_channel::<(String, kc_core::agent::Event)>();
        tokio::spawn(async move {
            while let Some((id, e)) = rx.recv().await {
                if let Some(l) = crate::common::sub_line(&id, &e) {
                    eprintln!("\x1b[2m{l}\x1b[0m");
                }
            }
        });
        let h = a.team.attach(
            &mut agent,
            &root,
            team_policy,
            base.join(name),
            None,
            Some(tx),
        )?;
        if let Some(h) = &h {
            eprintln!("team folder {}", h.team.dir().display());
        }
        h
    } else {
        None
    };
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.cancel();
        }
    });
    let mut printer = Printer::new(a.show_reasoning);
    if let Some(planner) = &a.team.planner {
        let (note, used, name) =
            crate::plan::first(&root, &a.model, planner, &tasks[0], &mut printer, &cancel).await?;
        println!();
        eprintln!("planner ({name}): {}", summary(StopReason::Done, &used));
        if let Some(note) = note {
            tasks[0] = format!("{note}\n\n{}", tasks[0]);
        }
        agent.totals.add(&used);
    }
    let n = tasks.len();
    for (i, task) in tasks.iter().enumerate() {
        if n > 1 {
            eprintln!("\n== task {}/{n}: {}", i + 1, crate::common_short(task));
        }
        let stop = agent.run(task, &mut |e| printer.event(e), &cancel).await?;
        println!();
        eprintln!("{}", summary(stop, &agent.totals));
        if stop == StopReason::Cancelled {
            break;
        }
    }
    if let Some(h) = &team {
        h.team.shutdown();
        eprintln!("{}", h.summary().await);
    }
    Ok(())
}

/// Tasks in a file, separated by lines holding only `---`.
fn split_tasks(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for line in text.lines() {
        if line.trim() == "---" {
            out.push(String::new());
        } else {
            let cur = out.last_mut().expect("one task");
            cur.push_str(line);
            cur.push('\n');
        }
    }
    out.into_iter()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect()
}

pub fn summary(stop: StopReason, t: &Totals) -> String {
    let hit = if t.prompt_tokens > 0 {
        100.0 * t.cached_tokens as f64 / t.prompt_tokens as f64
    } else {
        0.0
    };
    format!(
        "stop: {stop:?} | {} requests | prompt {} ({hit:.0}% cached) | out {} | prefill {:.0}s decode {:.0}s | tools {} ({} errors, {} refused, {} repeats) | repairs {} | cache warnings {} | {:.0}s{}{}",
        t.requests,
        t.prompt_tokens,
        t.completion_tokens,
        t.prefill_ms / 1000.0,
        t.decode_ms / 1000.0,
        t.tool_calls,
        t.tool_errors,
        t.refused,
        t.repeats,
        t.repairs,
        t.cache_warnings,
        t.wall_s,
        if t.vision_requests > 0 {
            format!(
                " | vision {} requests ({} in, {} out)",
                t.vision_requests, t.vision_prompt_tokens, t.vision_completion_tokens
            )
        } else {
            String::new()
        },
        if t.cost > 0.0 {
            format!(" | ${:.4}", t.cost)
        } else {
            String::new()
        }
    )
}

fn settings_view(
    a: &RunArgs,
    root: &std::path::Path,
) -> Result<String, Box<dyn std::error::Error>> {
    let p = a.perms.policy(root)?;
    let s = &p.settings;
    let mut out = format!("settings files: {:?}\n", s.files);
    for (label, rules) in [("allow", &s.allow), ("ask", &s.ask), ("deny", &s.deny)] {
        for r in rules {
            out.push_str(&format!("{label:<5} {r}  ({})\n", r.source));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn tasks_split_on_dashes() {
        assert_eq!(
            super::split_tasks("one\nline two\n---\n\n---\nthree\n"),
            ["one\nline two", "three"]
        );
    }
}
