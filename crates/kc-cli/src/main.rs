mod admin;
mod common;
mod dashboard;
mod eval;
mod know;
mod plan;
mod run;
mod serve;
mod tui;
mod tune;

use clap::{Parser, Subcommand};
use kc_config::profile::{self, Profile};

use kc_providers::{Backend, ChatRequest, Completion, Message, ReasoningControl, StreamEvent};
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use tokio_util::sync::CancellationToken;

/// Kairos Code: a local-first coding and agent harness. With no subcommand, opens the interactive TUI in
/// the current folder.
#[derive(Parser)]
#[command(name = "kc", version, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    #[command(flatten)]
    chat: tui::TuiArgs,
}

#[derive(Subcommand)]
enum Cmd {
    /// Ask a model one question and stream the answer, with a stats footer.
    Ask(AskArgs),
    /// Have the planner write a plan for a goal: PLAN.md and a file per milestone, in .kc/plan/.
    Plan(plan::PlanArgs),
    /// Run the agent on a task, headless.
    Run(run::RunArgs),
    /// Run the benchmark (built in, or --bench) and record the score.
    Eval(eval::EvalArgs),
    /// Open the interactive TUI (the default).
    Chat(tui::TuiArgs),
    /// Continue a saved session in the TUI.
    Resume(tui::ResumeArgs),
    /// Serve tasks over MCP on stdio, for Kairos, Claude or any MCP client.
    Mcp(serve::TaskArgs),
    /// Serve tasks over HTTP with server-sent events (and MCP at /mcp), for the Kairos UI.
    Serve(serve::ServeArgs),
    /// Open the Kairos room in its own window (Windows; a browser tab elsewhere), serving it unless kc serve already is.
    Room(serve::RoomArgs),
    /// Build a static HTML page of the `kc eval` results over time.
    Dashboard(dashboard::DashboardArgs),
    /// List the model profiles kc can use, where each comes from, and whether its key is there.
    Profiles(ProfilesArgs),
    /// Tune a skill file from scored runs: small edits, kept only when a held-out task takes less work.
    Tune(tune::TuneArgs),
    /// List the skills the agent can load, and where kc looks for them.
    Skills(know::SkillsArgs),
    /// List the project's and user's memory files, or print one.
    Memory(know::MemoryArgs),
    /// Print the project notebook (.kc/notes.md), or add an entry to it.
    Notes(know::NotesArgs),
    /// List the other harnesses (Claude Code, pi, Codex, opencode) a team can use as workers.
    Harnesses,
    /// Check whether a newer kc has been released.
    Update,
    /// List this project's saved sessions.
    Sessions {
        /// Project folder (default: current folder).
        #[arg(long)]
        cwd: Option<std::path::PathBuf>,
    },
}

#[derive(clap::Args)]
struct ProfilesArgs {
    /// Print one JSON array instead of the table. The key itself is never in it.
    #[arg(long)]
    json: bool,
}

/// First line of a prompt, shortened, for step headers.
pub(crate) fn common_short(s: &str) -> String {
    kc_tools::clip(s.lines().next().unwrap_or(""), 100)
}

#[derive(clap::Args)]
struct AskArgs {
    /// The question. Several words are joined; `-` reads it from stdin.
    #[arg(required = true)]
    prompt: Vec<String>,
    /// Profile name (looked up in profiles/) or path to a profile TOML.
    // `-P` like every other command; `-p` still works, since ask had it first.
    #[arg(
        short = 'P',
        short_alias = 'p',
        long,
        default_value = profile::DEFAULT,
        env = "KC_PROFILE"
    )]
    profile: String,
    /// Turn thinking on (overrides the profile).
    #[arg(long, conflicts_with = "no_think")]
    think: bool,
    /// Turn thinking off (overrides the profile).
    #[arg(long)]
    no_think: bool,
    /// Reasoning-token budget (overrides the profile).
    #[arg(long)]
    budget: Option<u32>,
    /// Maximum output tokens (overrides the profile).
    #[arg(long)]
    max_tokens: Option<u32>,
    /// System prompt.
    #[arg(long)]
    system: Option<String>,
    /// Don't show the reasoning as it streams.
    #[arg(long)]
    hide_reasoning: bool,
    /// Print the stats as one JSON line on stderr instead of the footer.
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let res = match cli.cmd {
        None => rt.block_on(tui::main(cli.chat, None)),
        Some(Cmd::Chat(a)) => rt.block_on(tui::main(a, None)),
        Some(Cmd::Resume(a)) => rt.block_on(tui::main(a.tui, Some(a.id))),
        Some(Cmd::Sessions { cwd }) => tui::list_sessions(&cwd),
        Some(Cmd::Profiles(a)) => admin::profiles(a.json),
        Some(Cmd::Dashboard(a)) => dashboard::dashboard(a),
        Some(Cmd::Update) => admin::update(),
        Some(Cmd::Harnesses) => admin::harnesses(),
        Some(Cmd::Skills(a)) => know::skills(a),
        Some(Cmd::Tune(a)) => tune::tune(a),
        Some(Cmd::Memory(a)) => know::memory(a),
        Some(Cmd::Notes(a)) => know::notes(a),
        Some(Cmd::Ask(a)) => rt.block_on(ask(a)),
        Some(Cmd::Run(a)) => rt.block_on(run::run(a)),
        Some(Cmd::Plan(a)) => rt.block_on(plan::plan(a)),
        Some(Cmd::Eval(a)) => rt.block_on(eval::eval(a)),
        Some(Cmd::Mcp(a)) => rt.block_on(serve::mcp(a)),
        Some(Cmd::Serve(a)) => rt.block_on(serve::serve(a)),
        Some(Cmd::Room(a)) => serve::room_window(a),
    };
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kc: {e}");
            ExitCode::FAILURE
        }
    }
}

async fn ask(a: AskArgs) -> Result<(), Box<dyn std::error::Error>> {
    let p = profile::named(&a.profile)?;
    let backend = Backend::from_profile(&p)?;

    let mut question = a.prompt.join(" ");
    if question == "-" {
        question = std::io::read_to_string(std::io::stdin())?;
    }
    let mut messages = Vec::new();
    if let Some(s) = &a.system {
        messages.push(Message::system(s.clone()));
    }
    messages.push(Message::user(question));
    let thinking = if a.think {
        true
    } else if a.no_think {
        false
    } else {
        p.reasoning.thinking
    };
    let req = ChatRequest {
        messages,
        tools: Vec::new(),
        reasoning: ReasoningControl {
            enabled: thinking,
            budget: a.budget.or(p.reasoning.budget),
        },
        max_tokens: a.max_tokens.or(p.sampler.max_tokens),
        temperature: p.sampler.temperature,
        top_p: p.sampler.top_p,
        top_k: p.sampler.top_k,
        min_p: p.sampler.min_p,
        slot: None,
    };

    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.cancel();
        }
    });

    let color = std::io::stderr().is_terminal();
    let show_reasoning = !a.hide_reasoning;
    let mut in_reasoning = false;
    let mut on_event = |e: StreamEvent| match e {
        StreamEvent::Reasoning(r) if show_reasoning => {
            if !in_reasoning && color {
                eprint!("\x1b[2m");
            }
            in_reasoning = true;
            eprint!("{r}");
        }
        StreamEvent::Text(t) => {
            if in_reasoning {
                if color {
                    eprint!("\x1b[0m");
                }
                eprintln!();
                in_reasoning = false;
            }
            print!("{t}");
            let _ = std::io::stdout().flush();
        }
        StreamEvent::ReasoningCapped => {
            eprintln!("\n[reasoning budget reached; asking for the answer]")
        }
        StreamEvent::ToolCallStart { name } => eprintln!("[tool call: {name}]"),
        _ => {}
    };
    let c = backend.chat(&req, &mut on_event, &cancel).await?;
    if in_reasoning && color {
        eprint!("\x1b[0m");
    }
    println!();
    if a.json {
        eprintln!("{}", stats_json(&p, &c));
    } else {
        eprintln!("{}", footer(&p, &c, color));
    }
    Ok(())
}

fn footer(p: &Profile, c: &Completion, color: bool) -> String {
    let u = &c.usage;
    let mut parts = vec![p.name.clone()];
    parts.push(format!(
        "in {} ({} cached)",
        u.prompt_tokens, u.cached_tokens
    ));
    // Client-side prefill speed only means something on a local server; over the internet the time to
    // first token is mostly queueing and network.
    if let (Some(t), Some(_)) = (c.prefill_tps(), &c.server_timings) {
        parts.push(format!("prefill {t:.0} tok/s"));
    }
    parts.push(format!("ttft {:.2}s", c.timing.ttft.as_secs_f64()));
    let reasoning = u
        .reasoning_tokens
        .map(|r| format!(" ({r} reasoning)"))
        .unwrap_or_default();
    parts.push(format!("out {}{reasoning}", u.completion_tokens));
    if let Some(t) = c.decode_tps() {
        parts.push(format!("decode {t:.1} tok/s"));
    }
    parts.push(format!("{:.1}s", c.timing.total.as_secs_f64()));
    if let Some(cost) = u.cost {
        parts.push(format!("${cost:.5}"));
    }
    if c.reasoning_capped {
        parts.push("reasoning capped".into());
    }
    if !c.repairs.is_empty() {
        parts.push(format!("{} repairs", c.repairs.len()));
    }
    parts.push(format!("{:?}", c.finish).to_lowercase());
    let line = parts.join(" | ");
    if color {
        format!("\x1b[2m{line}\x1b[0m")
    } else {
        line
    }
}

fn stats_json(p: &Profile, c: &Completion) -> serde_json::Value {
    serde_json::json!({
        "profile": p.name,
        "finish": c.finish,
        "usage": c.usage,
        "ttft_s": c.timing.ttft.as_secs_f64(),
        "decode_s": c.timing.decode.as_secs_f64(),
        "total_s": c.timing.total.as_secs_f64(),
        "chunks": c.timing.chunks,
        "prefill_tps": c.prefill_tps(),
        "decode_tps": c.decode_tps(),
        "server": c.server_timings.as_ref().map(|t| serde_json::json!({
            "prompt_n": t.prompt_n, "cache_n": t.cache_n, "prompt_per_second": t.prompt_per_second,
            "predicted_n": t.predicted_n, "predicted_per_second": t.predicted_per_second,
        })),
        "reasoning_capped": c.reasoning_capped,
        "repairs": c.repairs,
    })
}
