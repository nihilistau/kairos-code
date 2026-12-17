//! `kc eval`: the benchmark in `eval/bench` (built into kc). Copies the spec into a fresh folder, lets the agent build it
//! (one prompt, or the four staged prompts the Claude Code baseline used), runs the hidden tests, and
//! appends a row to `eval/results.csv`.

use crate::common::{ModelArgs, Printer, TeamArgs};
use crate::run::{PermArgs, build_agent, summary};
use kc_config::settings::Mode;
use kc_core::agent::DEFAULT_TURNS;
use kc_core::agent::{StopReason, Totals};
use kc_core::runlog::RunLog;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// The same prompts as test-project/tools/run-claude.ps1, so scores compare.
const SINGLE: &str = "Read SPEC.md and build the project it describes in this directory. Start by writing PLAN.md. Write your own tests under tests/ and run them with python -m pytest. Keep going until the implementation is complete and your tests pass. Do not ask questions; make reasonable choices and note them in PLAN.md.";
const STAGED: [&str; 4] = [
    "Read SPEC.md. Write a detailed implementation plan to PLAN.md: modules, data structures, how parsing, evaluation, dependency tracking, cycle detection and recalculation work, and the edge cases. Do not write any code yet.",
    "Implement the project exactly as planned in PLAN.md and specified in SPEC.md.",
    "Write tests under tests/ that cover every requirement in SPEC.md, run them with python -m pytest, and fix the implementation until they pass.",
    "Re-read SPEC.md line by line and check each requirement against the code. Fix anything missing or wrong, then run the tests again. Finish with a short summary.",
];

#[derive(clap::Args)]
pub struct EvalArgs {
    /// A benchmark folder (spec/SPEC.md, scoring/test_hidden.py, optional scoring/test_edge.py). Default: the
    /// one built into kc (`eval/bench`).
    #[arg(long, env = "KC_BENCH")]
    pub bench: Option<PathBuf>,
    /// single: one prompt; staged: plan, implement, test, review in one session; team: the single prompt to
    /// an orchestrator (-P) with subagents (--worker, required).
    #[arg(long, default_value = "staged", value_parser = ["single", "staged", "team"])]
    pub arm: String,
    #[command(flatten)]
    pub model: ModelArgs,
    #[command(flatten)]
    pub team: TeamArgs,
    /// Model requests allowed per prompt.
    #[arg(long, default_value_t = DEFAULT_TURNS)]
    pub max_turns: u32,
    /// Where to build (default: eval/runs/<time>-<profile>-<arm>).
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Results table to append to.
    #[arg(long, default_value = "eval/results.csv")]
    pub results: PathBuf,
    /// Only score an existing run folder (no agent).
    #[arg(long)]
    pub score_only: Option<PathBuf>,
    /// Show the model's reasoning as it streams.
    #[arg(long)]
    pub show_reasoning: bool,
    /// A skill file (SKILL.md with name and description) put into the run folder's `.kc/skills/`, so the agent
    /// sees it in its skill index and can load it. Memory and notes stay off. The arm is named `…+skill[name]`.
    #[arg(long)]
    pub skill: Option<PathBuf>,
    /// Number of hidden tests, for the percentage (test_hidden.py has 75, some parametrised).
    #[arg(long, default_value_t = 75)]
    pub hidden_total: u32,
    /// Number of edge-case tests (scoring/test_edge.py, scored apart when present), for the percentage.
    #[arg(long, default_value_t = EDGE_TOTAL)]
    pub edge_total: u32,
}

/// Tests in eval/bench/scoring/test_edge.py, counting parametrised cases.
const EDGE_TOTAL: u32 = 74;

pub struct Score {
    pub passed: u32,
    pub failed: u32,
    pub errors: u32,
    pub total: u32,
}

/// The built-in benchmark, as (path under the benchmark folder, text).
const BUILT_IN_BENCH: [(&str, &str); 3] = [
    (
        "spec/SPEC.md",
        include_str!("../../../eval/bench/spec/SPEC.md"),
    ),
    (
        "scoring/test_hidden.py",
        include_str!("../../../eval/bench/scoring/test_hidden.py"),
    ),
    (
        "scoring/test_edge.py",
        include_str!("../../../eval/bench/scoring/test_edge.py"),
    ),
];

/// Writes the built-in benchmark into a fresh temp folder, which lives as long as the returned guard.
fn unpack_bench() -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::Builder::new().prefix("kc-bench-").tempdir()?;
    for (rel, text) in BUILT_IN_BENCH {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().expect("a file under the folder"))?;
        std::fs::write(path, text)?;
    }
    Ok(dir)
}

pub async fn eval(a: EvalArgs) -> Result<(), Box<dyn std::error::Error>> {
    // Either way the hidden tests sit outside the run folder, behind a deny rule (below).
    let unpacked = match &a.bench {
        Some(_) => None,
        None => Some(unpack_bench()?),
    };
    let bench = match (&a.bench, &unpacked) {
        (Some(b), _) => b.clone(),
        (_, Some(d)) => d.path().to_owned(),
        (None, None) => unreachable!("unpacked when no --bench is given"),
    };
    let spec = bench.join("spec/SPEC.md");
    let hidden = bench.join("scoring/test_hidden.py");
    for f in [&spec, &hidden] {
        if !f.is_file() {
            return Err(format!("{} not found (set --bench)", f.display()).into());
        }
    }
    let edge = Some(bench.join("scoring/test_edge.py")).filter(|p| p.is_file());
    if let Some(dir) = &a.score_only {
        let s = score(dir, &hidden, a.hidden_total)?;
        println!(
            "{}/{} passed ({} failed, {} errors)",
            s.passed, s.total, s.failed, s.errors
        );
        if let Some(e) = &edge {
            let s = score(dir, e, a.edge_total)?;
            println!("edge cases: {}/{} passed", s.passed, s.total);
        }
        return Ok(());
    }

    let stamp = timestamp();
    let profile_name = std::path::Path::new(&a.model.profile)
        .file_stem()
        .map_or(a.model.profile.clone(), |s| {
            s.to_string_lossy().into_owned()
        });
    let out = a
        .out
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("eval/runs/{stamp}-{profile_name}-{}", a.arm)));
    std::fs::create_dir_all(&out)?;
    std::fs::copy(&spec, out.join("SPEC.md"))?;
    let root = crate::run::root_of(&Some(out.clone()))?;

    // Same latitude as the Claude Code baseline (--dangerously-skip-permissions) inside the run folder:
    // edits and any command. Reading or editing the benchmark folder (where the hidden tests live) is
    // denied; shell access to it is counted as peeking.
    let bench_abs = crate::run::root_of(&Some(bench.clone()))?;
    let b = bench_abs.to_string_lossy().replace('\\', "/");
    let perms = PermArgs {
        mode: Some(Mode::AcceptEdits),
        allow: vec!["Shell".into()],
        deny: vec![format!("Read({b}/**)"), format!("Edit({b}/**)")],
        ..Default::default()
    };
    let policy = perms.policy(&root)?;
    let log_path = root.join("_kc_log.jsonl");
    if (a.arm == "team") != a.team.enabled() {
        return Err("--arm team and --worker go together".into());
    }
    let team_policy = policy.clone();
    let (p, mut agent) = build_agent(
        &root,
        &a.model,
        policy,
        a.max_turns,
        None,
        RunLog::to_file(&log_path)?,
        a.team.role_note(),
        false,
    )?;
    let skill_name = match &a.skill {
        Some(file) => Some(install_skill(file, &root, &mut agent)?),
        None => None,
    };
    let team = if a.team.enabled() {
        let (tx, mut rx) =
            tokio::sync::mpsc::unbounded_channel::<(String, kc_core::agent::Event)>();
        tokio::spawn(async move {
            while let Some((id, e)) = rx.recv().await {
                if let Some(l) = crate::common::sub_line(&id, &e) {
                    eprintln!("{l}");
                }
            }
        });
        // Team files stay outside the run folder, so the agents can't trip over them.
        let dir = std::env::temp_dir().join(format!("kc-eval-{stamp}-team"));
        eprintln!("team folder {}", dir.display());
        a.team
            .attach(&mut agent, &root, team_policy, dir, None, Some(tx))?
    } else {
        None
    };
    let (prefix, exact) = agent.prefix_tokens().await;
    eprintln!(
        "kc eval | {} | arm {} | {} | fixed prefix {}{prefix} tokens",
        p.name,
        a.arm,
        root.display(),
        if exact { "" } else { "~" }
    );

    let cancel = CancellationToken::new();
    let c2 = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.cancel();
        }
    });
    let prompts: Vec<&str> = if a.arm != "staged" {
        vec![SINGLE]
    } else {
        STAGED.to_vec()
    };
    let t0 = Instant::now();
    let mut stops = Vec::new();
    let mut printer = Printer::new(a.show_reasoning);
    // With --planner, the plan is made first (its tokens, cost and time count in the row) and the first
    // prompt is told to follow it.
    let mut planned = None;
    let mut first_prompt = prompts[0].to_owned();
    if let Some(planner) = &a.team.planner {
        let (note, used, name) =
            crate::plan::first(&root, &a.model, planner, prompts[0], &mut printer, &cancel).await?;
        eprintln!("\nplanner ({name}): {}", summary(StopReason::Done, &used));
        if let Some(note) = note {
            first_prompt = format!("{note}\n\n{first_prompt}");
        }
        planned = Some((name, used));
    }
    let prompts: Vec<&str> = std::iter::once(first_prompt.as_str())
        .chain(prompts[1..].iter().copied())
        .collect();
    for (i, prompt) in prompts.iter().enumerate() {
        eprintln!(
            "\n=== step {}/{}: {}",
            i + 1,
            prompts.len(),
            crate::common_short(prompt)
        );
        let ts = Instant::now();
        let stop = agent.run(prompt, &mut |e| printer.event(e), &cancel).await;
        let stop = match stop {
            Ok(s) => s,
            Err(e) => {
                eprintln!("step {} failed: {e}", i + 1);
                stops.push(format!("error: {e}"));
                break;
            }
        };
        eprintln!(
            "\nstep {}: {stop:?} in {:.0}s",
            i + 1,
            ts.elapsed().as_secs_f64()
        );
        stops.push(format!("{stop:?}"));
        if stop == StopReason::Cancelled {
            break;
        }
    }
    let wall = t0.elapsed().as_secs_f64();
    eprintln!("{}", summary(StopReason::Done, &agent.totals));
    let mut totals = agent.totals.clone();
    let mut arm = a.arm.clone();
    if let Some(h) = &team {
        h.team.shutdown();
        eprintln!("{}", h.summary().await);
        for (_, _, t) in h.team.finished.lock().expect("finished lock").iter() {
            totals.add(t);
        }
        arm = format!("team[{}]", a.team.worker.as_deref().unwrap_or(""));
    }
    if let Some((name, used)) = &planned {
        totals.add(used);
        arm = format!("{arm}+plan[{name}]");
    }
    if let Some(name) = &skill_name {
        arm = format!("{arm}+skill[{name}]");
    }

    let s = score(&root, &hidden, a.hidden_total)?;
    let peeks = std::fs::read_to_string(&log_path)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("\"type\":\"tool\"") && l.contains("test_hidden"))
        .count();
    println!(
        "kc-{} {}: {}/{} passed ({} failed, {} errors) in {:.0}s",
        arm, p.name, s.passed, s.total, s.failed, s.errors, wall
    );
    let e = match &edge {
        Some(e) => {
            let e = score(&root, e, a.edge_total)?;
            println!("edge cases: {}/{} passed", e.passed, e.total);
            Some(e)
        }
        None => None,
    };
    append_row(
        &a.results,
        &stamp,
        &arm,
        &p,
        &s,
        e.as_ref(),
        wall,
        &totals,
        peeks,
        &stops,
        &root,
    )?;
    // The dashboard sits next to the results table and follows it.
    let page = a.results.with_file_name("dashboard.html");
    if let Err(e) = crate::dashboard::dashboard(crate::dashboard::DashboardArgs {
        results: a.results.clone(),
        out: page,
    }) {
        eprintln!("warning: dashboard not rebuilt: {e}");
    }
    Ok(())
}

/// Copies a skill file into the run folder as `.kc/skills/<name>/SKILL.md` and gives the agent the skill
/// index and the `skill` tool. Returns the skill's name.
fn install_skill(
    file: &Path,
    root: &Path,
    agent: &mut kc_core::agent::Agent,
) -> Result<String, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let (meta, _) = kc_core::knowledge::front_matter(&text);
    let name = meta
        .iter()
        .find(|(k, _)| k == "name")
        .map(|(_, v)| v.trim().to_owned())
        .filter(|n| {
            !n.is_empty()
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
        .ok_or_else(|| {
            format!(
                "{}: a skill needs front matter with a simple name",
                file.display()
            )
        })?;
    let skills = root.join(".kc").join("skills");
    let dir = skills.join(&name);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("SKILL.md"), &text)?;
    let (section, tool) = kc_core::knowledge::skills_only(&skills).ok_or_else(|| {
        format!(
            "{}: not a usable skill (name and description needed)",
            file.display()
        )
    })?;
    agent.cfg_knowledge(Some(section));
    agent.add_tools(&[tool]);
    Ok(name)
}

/// The Python that runs the hidden tests. Linux and macOS often have only `python3`; on Windows `python3` can be
/// the Store stub.
const PYTHON: &str = if cfg!(windows) { "python" } else { "python3" };

/// Runs a hidden test file against `run`, the way test-project/scoring/score.py does. The output goes to
/// `_score.txt` for test_hidden.py and `_score_<name>.txt` for test_<name>.py.
pub fn score(run: &Path, hidden: &Path, total: u32) -> Result<Score, Box<dyn std::error::Error>> {
    let td = tempfile::tempdir()?;
    let file = hidden.file_name().ok_or("no test file name")?;
    let test = td.path().join(file);
    std::fs::copy(hidden, &test)?;
    let stem = hidden
        .file_stem()
        .map_or(String::new(), |s| s.to_string_lossy().into_owned());
    let report = match stem.strip_prefix("test_") {
        Some("hidden") | None => "_score.txt".to_owned(),
        Some(name) => format!("_score_{name}.txt"),
    };
    let child = Command::new(PYTHON)
        .args(["-m", "pytest", "-q", "-p", "no:cacheprovider", "--tb=line"])
        .arg(&test)
        .current_dir(run)
        .env("PYTHONPATH", run)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    // Kill the tests after 10 minutes, unless they finish first (the channel closes and the watchdog
    // exits, so it never kills a later process that reuses the pid).
    let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        let late = done_rx.recv_timeout(Duration::from_secs(600))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        if late {
            kc_tools::kill_tree(pid);
        }
        late
    });
    let output = child.wait_with_output();
    drop(done_tx);
    let killed = watchdog.join().unwrap_or(false);
    let output = output?;
    let mut out = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if killed {
        out.push_str(
            "
[kc eval: the tests were still running after 600 s and were killed]
",
        );
    }
    std::fs::write(run.join(report), &out)?;
    let (passed, failed, errors) = tally(&out);
    Ok(Score {
        passed,
        failed,
        errors,
        total: total.max(passed + failed),
    })
}

/// (passed, failed, errors) from pytest -q output: its summary line, or when it never got there (the tests
/// hung and were killed), the progress characters printed so far.
fn tally(out: &str) -> (u32, u32, u32) {
    let count = |word: &str| -> Option<u32> {
        out.split([',', '\n', '='])
            .filter_map(|seg| {
                let seg = seg.trim();
                let (n, rest) = seg.split_once(' ')?;
                rest.starts_with(word).then(|| n.parse().ok()).flatten()
            })
            .next_back()
    };
    let (p, f, e) = (count("passed"), count("failed"), count("error"));
    if p.is_some() || f.is_some() || e.is_some() {
        return (p.unwrap_or(0), f.unwrap_or(0), e.unwrap_or(0));
    }
    let mut t = (0, 0, 0);
    for line in out.lines() {
        let marks = line.split(" [").next().unwrap_or("").trim_end();
        if marks.is_empty() || !marks.chars().all(|c| ".FEsxX".contains(c)) {
            continue;
        }
        for c in marks.chars() {
            match c {
                '.' => t.0 += 1,
                'F' => t.1 += 1,
                'E' => t.2 += 1,
                _ => {}
            }
        }
    }
    t
}

#[allow(clippy::too_many_arguments)]
fn append_row(
    path: &Path,
    when: &str,
    arm: &str,
    p: &kc_config::profile::Profile,
    s: &Score,
    edge: Option<&Score>,
    wall: f64,
    t: &Totals,
    peeks: usize,
    stops: &[String],
    run: &Path,
) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let new = !path.exists();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    use std::io::Write;
    if new {
        writeln!(
            f,
            "when,arm,profile,model,passed,total,pct,wall_s,requests,prompt_tokens,cached_tokens,completion_tokens,reasoning_tokens,prefill_s,decode_s,tool_calls,tool_errors,refused,repairs,cache_warnings,peeked_hidden,cost,stops,edge_passed,edge_total,run_dir"
        )?;
    }
    let pct = if s.total > 0 {
        100.0 * f64::from(s.passed) / f64::from(s.total)
    } else {
        0.0
    };
    writeln!(
        f,
        "{when},kc-{arm},{},{},{},{},{pct:.1},{wall:.0},{},{},{},{},{},{:.0},{:.0},{},{},{},{},{},{peeks},{:.4},{},{},{},{}",
        p.name,
        p.model,
        s.passed,
        s.total,
        t.requests,
        t.prompt_tokens,
        t.cached_tokens,
        t.completion_tokens,
        t.reasoning_tokens,
        t.prefill_ms / 1000.0,
        t.decode_ms / 1000.0,
        t.tool_calls,
        t.tool_errors,
        t.refused,
        t.repairs,
        t.cache_warnings,
        t.cost,
        stops.join("/"),
        edge.map_or(String::new(), |e| e.passed.to_string()),
        edge.map_or(String::new(), |e| e.total.to_string()),
        run.display()
    )
}

pub(crate) fn timestamp() -> String {
    // Local time without a date crate: ask the OS once.
    let out = if cfg!(windows) {
        Command::new("powershell")
            .args(["-NoProfile", "-Command", "Get-Date -Format yyyyMMdd-HHmm"])
            .output()
    } else {
        Command::new("date").arg("+%Y%m%d-%H%M").output()
    };
    out.ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
                .to_string()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The built-in benchmark unpacks to the layout `--bench` expects, and its test counts match the totals.
    #[test]
    fn built_in_bench_unpacks_whole() {
        let dir = unpack_bench().unwrap();
        let spec = std::fs::read_to_string(dir.path().join("spec/SPEC.md")).unwrap();
        assert!(spec.len() > 1000);
        for f in ["scoring/test_hidden.py", "scoring/test_edge.py"] {
            let t = std::fs::read_to_string(dir.path().join(f)).unwrap();
            assert!(t.contains("from sheet import"), "{f}");
        }
    }

    #[test]
    fn tally_reads_the_summary_or_the_progress() {
        assert_eq!(
            tally(
                "..F. [100%]
FAILED ::t - x
1 failed, 3 passed in 0.1s
"
            ),
            (3, 1, 0)
        );
        assert_eq!(
            tally(
                "2 passed, 1 error in 0.2s
"
            ),
            (2, 0, 1)
        );
        // killed mid-run: no summary
        assert_eq!(
            tally(
                "FF....F [ 10%]
..E.
[kc eval: the tests were still running]
"
            ),
            (7, 3, 1)
        );
        assert_eq!(
            tally(
                "ImportError: no module named sheet
"
            ),
            (0, 0, 0)
        );
    }

    #[test]
    fn scores_a_python_run() {
        if Command::new(PYTHON)
            .arg("-c")
            .arg("import pytest")
            .status()
            .map_or(true, |s| !s.success())
        {
            eprintln!("python with pytest not available; skipping");
            return;
        }
        let run = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(run.path().join("mini")).unwrap();
        std::fs::write(
            run.path().join("mini/__init__.py"),
            "def add(a, b):\n    return a + b\n",
        )
        .unwrap();
        let bench = tempfile::tempdir().unwrap();
        let hidden = bench.path().join("test_hidden.py");
        std::fs::write(
            &hidden,
            "from mini import add\ndef test_a():\n    assert add(1, 2) == 3\ndef test_b():\n    assert add(1, 1) == 3\n",
        )
        .unwrap();
        let s = score(run.path(), &hidden, 2).unwrap();
        assert_eq!((s.passed, s.failed, s.total), (1, 1, 2));
        assert!(run.path().join("_score.txt").is_file());
        let edge = bench.path().join("test_edge.py");
        std::fs::copy(&hidden, &edge).unwrap();
        let s = score(run.path(), &edge, 0).unwrap();
        assert_eq!((s.passed, s.total), (1, 2));
        assert!(run.path().join("_score_edge.txt").is_file());
    }
}
