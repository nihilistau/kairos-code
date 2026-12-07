//! `kc run`: the agent, headless.

use crate::common::{ModelArgs, Printer};
use kc_config::settings::{Mode, Settings};
use kc_core::agent::{Agent, Config, DEFAULT_COMPACT_AT, StopReason, Totals};
use kc_core::permissions::Policy;
use kc_core::runlog::RunLog;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[derive(clap::Args)]
pub struct RunArgs {
    /// The task.
    #[arg(short, long, default_value = "")]
    pub prompt: String,
    /// Project folder the agent works in (default: current folder).
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    #[command(flatten)]
    pub model: ModelArgs,
    #[command(flatten)]
    pub perms: PermArgs,
    /// Model requests allowed before stopping.
    #[arg(long, default_value_t = 60)]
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

pub fn build_agent(
    root: &std::path::Path,
    model: &ModelArgs,
    policy: Policy,
    max_turns: u32,
    max_total_tokens: Option<u64>,
    log: RunLog,
) -> Result<(kc_config::profile::Profile, Agent), Box<dyn std::error::Error>> {
    let (p, backend) = model.load()?;
    let reasoning = model.reasoning(&p);
    // Planning turns think (with the profile's budget) unless thinking was switched off outright.
    let plan_reasoning = (!model.no_think).then_some(kc_providers::ReasoningControl {
        enabled: true,
        budget: reasoning.budget.or(Some(8000)),
    });
    let cfg = Config {
        max_turns,
        max_total_tokens,
        reasoning,
        plan_reasoning,
        max_tokens: model.max_tokens.or(p.sampler.max_tokens),
        temperature: p.sampler.temperature,
        top_p: p.sampler.top_p,
        top_k: p.sampler.top_k,
        min_p: p.sampler.min_p,
        context: p.context,
        keep_reasoning: false,
        compact_at: model.compact_at.unwrap_or(DEFAULT_COMPACT_AT),
        instructions: kc_core::instructions::find(root),
    };
    let agent = Agent::new(backend, kc_tools::Ctx::new(root), policy, cfg, log);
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
    let (p, mut agent) = build_agent(
        &root,
        &a.model,
        policy,
        a.max_turns,
        a.max_total_tokens,
        log,
    )?;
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
    if a.prompt.trim().is_empty() {
        return Err("give the task with -p".into());
    }
    if !a.no_session
        && let Some(dir) = crate::tui::sessions_dir(&root)
    {
        let store = kc_core::session::SessionStore::create(&dir, &root, &p.name)?;
        eprintln!("session {} (kc resume {})", store.id, store.id);
        agent.attach_session(store, true);
    }
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.cancel();
        }
    });
    let mut printer = Printer::new(a.show_reasoning);
    let stop = agent
        .run(&a.prompt, &mut |e| printer.event(e), &cancel)
        .await?;
    println!();
    eprintln!("{}", summary(stop, &agent.totals));
    Ok(())
}

pub fn summary(stop: StopReason, t: &Totals) -> String {
    let hit = if t.prompt_tokens > 0 {
        100.0 * t.cached_tokens as f64 / t.prompt_tokens as f64
    } else {
        0.0
    };
    format!(
        "stop: {stop:?} | {} requests | prompt {} ({hit:.0}% cached) | out {} | prefill {:.0}s decode {:.0}s | tools {} ({} errors, {} refused) | repairs {} | cache warnings {} | {:.0}s{}",
        t.requests,
        t.prompt_tokens,
        t.completion_tokens,
        t.prefill_ms / 1000.0,
        t.decode_ms / 1000.0,
        t.tool_calls,
        t.tool_errors,
        t.refused,
        t.repairs,
        t.cache_warnings,
        t.wall_s,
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
    let mut out = format!(
        "settings files: {:?}
",
        s.files
    );
    for (label, rules) in [("allow", &s.allow), ("ask", &s.ask), ("deny", &s.deny)] {
        for r in rules {
            out.push_str(&format!(
                "{label:<5} {r}  ({})
",
                r.source
            ));
        }
    }
    Ok(out)
}
