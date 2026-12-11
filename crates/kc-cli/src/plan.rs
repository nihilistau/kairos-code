//! `kc plan`: the planner writes plan files for a goal. Also `--planner` on `kc run` and `kc eval`, which
//! plans first (often on a stronger model) and hands the plan to the agent that does the work.

use crate::common::{ModelArgs, Printer};
use crate::run::{PermArgs, build_agent, root_of};
use kc_config::settings::Mode;
use kc_core::agent::Totals;
use kc_core::planner::{self, PLAN_DIR, Plan};
use kc_core::runlog::RunLog;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

#[derive(clap::Args)]
pub struct PlanArgs {
    /// What to plan. Several words are joined.
    #[arg(required = true)]
    goal: Vec<String>,
    /// Where the plan goes, relative to the project (default: .kc/plan).
    #[arg(long)]
    out: Option<String>,
    /// Project folder (default: current folder).
    #[arg(long)]
    cwd: Option<PathBuf>,
    #[command(flatten)]
    model: ModelArgs,
    /// Model requests allowed.
    #[arg(long, default_value_t = PLANNER_TURNS)]
    max_turns: u32,
    /// Show the model's reasoning as it streams.
    #[arg(long)]
    show_reasoning: bool,
}

/// Enough to read a spec and a project and write a handful of files.
pub const PLANNER_TURNS: u32 = 40;

/// What the planner may be told to assign work to: every profile, with whether its key is there, and the
/// harnesses whose program is installed.
fn resources(root: &Path) -> String {
    let profiles: Vec<_> = kc_config::profile::list()
        .into_iter()
        .filter_map(|(_, _, p)| p.ok())
        .map(|p| {
            let usable = p.key.as_ref().is_none_or(|k| k.resolve().is_ok());
            (p, usable)
        })
        .collect();
    let harnesses: Vec<_> = kc_config::harness::list(Some(root))
        .into_iter()
        .filter_map(|(_, _, h)| h.ok())
        .map(|h| {
            let found = kc_config::harness::find_program(&h.command[0]).is_some();
            (h, found)
        })
        .collect();
    planner::resources(&profiles, &harnesses)
}

/// Runs the planner on `goal` in `root`, writing into `out` (relative). Returns the plan it left, if any,
/// what it used, and its profile's name.
pub async fn make(
    root: &Path,
    model: &ModelArgs,
    goal: &str,
    out: &str,
    max_turns: u32,
    printer: &mut Printer,
    cancel: &CancellationToken,
) -> Result<(Option<Plan>, Totals, String), Box<dyn std::error::Error>> {
    // Reads are allowed everywhere in the project; writes are accepted but only reach the plan folder.
    let perms = PermArgs {
        mode: Some(Mode::AcceptEdits),
        ..Default::default()
    };
    let policy = perms.policy(root)?;
    let mut model = model.clone();
    if !model.no_think {
        model.think = true;
    }
    let dir = root.join(out);
    std::fs::create_dir_all(dir.join("milestones"))?;
    let log = RunLog::to_file(&dir.join("planner.jsonl"))?;
    let note = planner::note(out, &resources(root));
    let (p, mut agent) = build_agent(root, &model, policy, max_turns, None, log, Some(note), true)?;
    agent.cfg_writes_under(Some(out.into()));
    agent.config_mut().writes_note = Some(format!(
        "you are planning, not building: write only under {out}/"
    ));
    eprintln!("kc plan | {} | {} -> {out}/", p.name, root.display());
    agent.run(goal, &mut |e| printer.event(e), cancel).await?;
    Ok((planner::read(&dir), agent.totals.clone(), p.name))
}

pub async fn plan(a: PlanArgs) -> Result<(), Box<dyn std::error::Error>> {
    let root = root_of(&a.cwd)?;
    let out = a.out.clone().unwrap_or_else(|| PLAN_DIR.into());
    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.cancel();
        }
    });
    let mut printer = Printer::new(a.show_reasoning);
    let (plan, totals, _) = make(
        &root,
        &a.model,
        &a.goal.join(" "),
        &out,
        a.max_turns,
        &mut printer,
        &cancel,
    )
    .await?;
    println!();
    eprintln!(
        "{}",
        crate::run::summary(kc_core::agent::StopReason::Done, &totals)
    );
    match plan {
        Some(p) => {
            eprintln!("plan: {}", p.dir.join("PLAN.md").display());
            for m in &p.milestones {
                eprintln!("  {}", m.display());
            }
            eprintln!("Carry it out with: kc run -p \"Carry out the plan in {out}/PLAN.md\"");
            Ok(())
        }
        None => Err(format!("the planner left no {out}/PLAN.md").into()),
    }
}

/// For `--planner PROFILE`: plans `task` with that profile, and returns the note that goes before the task
/// (None if no plan came out, with a warning) and what planning used.
pub async fn first(
    root: &Path,
    base: &ModelArgs,
    planner_profile: &str,
    task: &str,
    printer: &mut Printer,
    cancel: &CancellationToken,
) -> Result<(Option<String>, Totals, String), Box<dyn std::error::Error>> {
    let mut model = base.clone();
    planner_profile.clone_into(&mut model.profile);
    // The worker model's thinking and token flags are its own; the planner uses its profile's.
    model.think = false;
    model.no_think = false;
    model.budget = None;
    model.max_tokens = None;
    let goal = format!("Plan this task; do not carry it out.\n\n{task}");
    let (plan, totals, name) = make(
        root,
        &model,
        &goal,
        PLAN_DIR,
        PLANNER_TURNS,
        printer,
        cancel,
    )
    .await?;
    let note = match &plan {
        Some(p) => Some(planner::follow_note(p, root)),
        None => {
            eprintln!(
                "warning: the planner ({name}) left no {PLAN_DIR}/PLAN.md; carrying on without a plan"
            );
            None
        }
    };
    Ok((note, totals, name))
}
