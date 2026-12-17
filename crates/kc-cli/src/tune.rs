//! `kc tune`: improve one skill file from scored runs, the SkillOpt way. Run a train task with the skill,
//! show an editor model how the runs went, take one small edit, and keep it only if runs of a held-out task
//! do no worse on score and take less work. Both tasks pass nearly every test on the models kc is used with,
//! so the thing tuned is the work a run takes (tokens generated), with the score as a floor.

use kc_core::agent::DEFAULT_TURNS;
use serde_json::Value;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(clap::Args)]
pub struct TuneArgs {
    /// The skill file to start from (SKILL.md with name and description). It is not changed; the result goes
    /// to --out.
    #[arg(long)]
    skill: PathBuf,
    /// The task the editor sees runs of. Default: the built-in benchmark.
    #[arg(long)]
    train: Option<PathBuf>,
    /// Hidden tests in the train task.
    #[arg(long, default_value_t = 75)]
    train_total: u32,
    /// The held-out task that decides whether an edit is kept. The editor never sees its runs.
    #[arg(long)]
    holdout: PathBuf,
    /// Hidden tests in the held-out task.
    #[arg(long)]
    holdout_total: u32,
    /// Profile that does the tasks.
    #[arg(short = 'P', long, default_value = kc_config::profile::DEFAULT, env = "KC_PROFILE")]
    profile: String,
    /// Profile that proposes edits (default: the same one).
    #[arg(long)]
    editor: Option<String>,
    /// Edits to try.
    #[arg(long, default_value_t = 3)]
    rounds: u32,
    /// Runs of each task per skill version. Single runs differ by tens of percent, so one is not enough.
    #[arg(long, default_value_t = 3)]
    runs: u32,
    /// Runs at the same time (1 for a local model; more for a cloud one).
    #[arg(long, default_value_t = 1)]
    parallel: usize,
    /// An edit is kept when held-out runs generate at least this fraction fewer tokens on average, with no
    /// drop in score on either task.
    #[arg(long, default_value_t = 0.10)]
    min_gain: f64,
    /// Model requests allowed per run.
    #[arg(long, default_value_t = DEFAULT_TURNS)]
    max_turns: u32,
    /// Where runs, the log and the tuned skill go. Running again with the same folder carries on: finished
    /// runs and saved edits are reused.
    #[arg(long, default_value = "eval/tune")]
    out: PathBuf,
}

/// One edit to a skill, as the editor gives it.
#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    /// `add`, `delete` or `replace`.
    pub op: String,
    /// Text of the one line the edit is at: `add` puts the new text after it (empty: at the end).
    pub find: String,
    pub text: String,
    pub why: String,
}

/// The longest text one edit may add, and the longest a skill may grow to.
const MAX_EDIT: usize = 600;
const MAX_SKILL: usize = 6000;

/// The first JSON object in the editor's answer, as an edit.
pub fn parse_edit(answer: &str) -> Result<Edit, String> {
    let start = answer.find('{').ok_or("no JSON object in the answer")?;
    let v: Value = serde_json::Deserializer::from_str(&answer[start..])
        .into_iter::<Value>()
        .next()
        .ok_or("no JSON object in the answer")?
        .map_err(|e| format!("bad JSON: {e}"))?;
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
    let e = Edit {
        op: s("op"),
        find: s("find"),
        text: s("text"),
        why: s("why"),
    };
    if !["add", "delete", "replace"].contains(&e.op.as_str()) {
        return Err(format!("op must be add, delete or replace, not {:?}", e.op));
    }
    Ok(e)
}

/// The skill with one edit made. The name line and the front matter fences can't be touched, an edit lands
/// on exactly one line, and the skill stays under `MAX_SKILL`.
pub fn apply(skill: &str, e: &Edit) -> Result<String, String> {
    if e.text.len() > MAX_EDIT {
        return Err(format!(
            "the edit's text is over {MAX_EDIT} characters; make a smaller edit"
        ));
    }
    if e.op != "delete" && e.text.trim().is_empty() {
        return Err("text is empty".into());
    }
    let mut lines: Vec<String> = skill.lines().map(str::to_owned).collect();
    // `find` may quote one line or a few consecutive ones (a step and its continuation): the edit is at
    // that block.
    let want: Vec<&str> = e
        .find
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let at = if want.is_empty() {
        if e.op != "add" {
            return Err("find is empty".into());
        }
        None
    } else {
        let hits: Vec<usize> = (0..(lines.len() + 1).saturating_sub(want.len()))
            .filter(|&i| {
                want.iter()
                    .enumerate()
                    .all(|(k, w)| lines[i + k].contains(w))
            })
            .collect();
        match hits.as_slice() {
            [i] => Some(*i..*i + want.len()),
            [] => {
                return Err(format!(
                    "no line contains {:?}; quote a line of the skill exactly",
                    e.find
                ));
            }
            _ => {
                return Err(format!(
                    "{} places match {:?}; quote more of the line",
                    hits.len(),
                    e.find
                ));
            }
        }
    };
    let protected = |l: &str| l.trim() == "---" || l.trim_start().starts_with("name:");
    let new: Vec<String> = e.text.trim_end().lines().map(str::to_owned).collect();
    if new.iter().any(|l| protected(l)) {
        return Err("an edit can't add a name line or a --- line".into());
    }
    match (e.op.as_str(), at) {
        ("add", None) => lines.extend(new),
        ("add", Some(r)) => {
            if r.end == 1 && lines[0].trim() == "---" {
                return Err("can't add inside the front matter's first line".into());
            }
            lines.splice(r.end..r.end, new);
        }
        ("delete" | "replace", Some(r)) if lines[r.clone()].iter().any(|l| protected(l)) => {
            return Err("the name line and the --- lines can't be changed".into());
        }
        ("delete", Some(r)) => {
            lines.drain(r);
        }
        ("replace", Some(r)) => {
            if lines[r.clone()]
                .iter()
                .any(|l| l.trim_start().starts_with("description:"))
                && !(r.len() == 1
                    && new.len() == 1
                    && new[0].trim_start().starts_with("description:"))
            {
                return Err(
                    "the description line can only be replaced by one description line".into(),
                );
            }
            lines.splice(r, new);
        }
        _ => unreachable!("checked above"),
    }
    let out = lines.join("\n") + "\n";
    if out.len() > MAX_SKILL {
        return Err(format!(
            "the skill would be over {MAX_SKILL} characters; delete or shorten instead"
        ));
    }
    if out == skill {
        return Err("the edit changes nothing".into());
    }
    Ok(out)
}

/// What one run scored and took, from its `results.csv` row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stats {
    pub passed: u32,
    pub total: u32,
    pub wall_s: f64,
    pub requests: u32,
    pub generated: u64,
}

/// The newest row whose run folder ends in `run_dir`, read from a results table.
pub fn row_for(csv: &str, run_dir: &str) -> Option<Stats> {
    let line = csv.lines().rev().find(|l| l.ends_with(run_dir))?;
    let f: Vec<&str> = line.split(',').collect();
    // The arm (column 1) holds no commas; the run folder, last, may.
    Some(Stats {
        passed: f.get(4)?.parse().ok()?,
        total: f.get(5)?.parse().ok()?,
        wall_s: f.get(7)?.parse().ok()?,
        requests: f.get(8)?.parse().ok()?,
        generated: f.get(11)?.parse().ok()?,
    })
}

fn mean(xs: impl Iterator<Item = f64>) -> f64 {
    let v: Vec<f64> = xs.collect();
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

pub fn mean_pass(s: &[Stats]) -> f64 {
    mean(
        s.iter()
            .map(|r| f64::from(r.passed) / f64::from(r.total.max(1))),
    )
}

pub fn mean_generated(s: &[Stats]) -> f64 {
    mean(s.iter().map(|r| r.generated as f64))
}

/// Whether a candidate is kept: on the held-out task no lower score and at least `min_gain` fewer tokens
/// generated; on the train task no lower score.
pub fn keep(
    base_train: &[Stats],
    base_hold: &[Stats],
    cand_train: &[Stats],
    cand_hold: &[Stats],
    min_gain: f64,
) -> bool {
    mean_pass(cand_hold) >= mean_pass(base_hold)
        && mean_pass(cand_train) >= mean_pass(base_train)
        && mean_generated(cand_hold) <= mean_generated(base_hold) * (1.0 - min_gain)
}

/// How a run went, from its log, in a few lines for the editor: calls per tool, when it first ran tests,
/// whether it loaded the skill, what the harness had to point out.
pub fn digest(log: &str) -> String {
    let mut tools: Vec<(String, u32)> = Vec::new();
    let (mut n, mut first_test, mut skill_at, mut writes_before_test) = (0u32, None, None, 0u32);
    let (mut repeats, mut errors, mut timeouts, mut spec_reads) = (0u32, 0u32, 0u32, 0u32);
    for line in log.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v.get("type").and_then(Value::as_str) {
            Some("tool") => {
                n += 1;
                let name = v
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("?")
                    .to_owned();
                let summary = v.get("summary").and_then(Value::as_str).unwrap_or("");
                match tools.iter_mut().find(|(t, _)| *t == name) {
                    Some(t) => t.1 += 1,
                    None => tools.push((name.clone(), 1)),
                }
                if name == "read" && summary.contains("SPEC.md") {
                    spec_reads += 1;
                }
                if name == "skill" && skill_at.is_none() {
                    skill_at = Some(n);
                }
                if name == "shell" && summary.contains("pytest") && first_test.is_none() {
                    first_test = Some(n);
                }
                if (name == "write" || name == "edit") && first_test.is_none() {
                    writes_before_test += 1;
                }
                if v.get("ok").and_then(Value::as_bool) == Some(false) {
                    errors += 1;
                }
                if v.get("output")
                    .and_then(Value::as_str)
                    .is_some_and(|o| o.contains("[killed after "))
                {
                    timeouts += 1;
                }
            }
            Some("repeat" | "cycle" | "timeout_repeat") => repeats += 1,
            _ => {}
        }
    }
    tools.sort_by_key(|t| std::cmp::Reverse(t.1));
    let calls: Vec<String> = tools.iter().map(|(t, c)| format!("{t} {c}")).collect();
    format!(
        "{n} tool calls ({}); skill loaded: {}; first test run: {} (after {writes_before_test} writes or edits); \
         reads of SPEC.md: {spec_reads}; repeated calls pointed out: {repeats}; tool errors: {errors}; commands \
         killed at a timeout: {timeouts}",
        calls.join(", "),
        skill_at.map_or("never".into(), |i| format!("call {i}")),
        first_test.map_or("never".into(), |i| format!("call {i}")),
    )
}

/// What the editor is asked. `history` is the edits tried so far and whether each was kept.
pub fn editor_prompt(skill: &str, runs: &[(Stats, String)], history: &[(Edit, bool)]) -> String {
    let mut p = String::from(
        "You are tuning a skill file that a coding agent loads before building a project from a spec. The \
         agent already passes almost every hidden test; the goal now is less work per run (fewer tokens \
         generated, fewer requests) without losing score.\n\nThe skill:\n```\n",
    );
    p.push_str(skill.trim_end());
    p.push_str("\n```\n\nRuns of a training task with this skill:\n");
    for (i, (s, d)) in runs.iter().enumerate() {
        p.push_str(&format!(
            "- run {}: {}/{} tests, {} requests, {} tokens generated, {:.0} s. {d}\n",
            i + 1,
            s.passed,
            s.total,
            s.requests,
            s.generated,
            s.wall_s
        ));
    }
    if !history.is_empty() {
        p.push_str("\nEdits tried so far:\n");
        for (e, kept) in history {
            p.push_str(&format!(
                "- {} {:?} -> {:?} ({}): {}\n",
                e.op,
                e.find,
                kc_tools::clip(&e.text, 160),
                e.why,
                if *kept {
                    "kept"
                } else {
                    "rejected: no gain on the held-out task"
                }
            ));
        }
    }
    p.push_str(
        "\nPropose ONE small edit. What makes a skill useful: a concrete failure or waste seen in runs with \
         its fix, a specific action, or an action to avoid. Remove a step that costs work and prevents \
         nothing. Base the edit only on the numbers given above; don't cite counts that aren't there. If the skill was never loaded, the description line is what to fix. Don't mention this \
         training task's details: the skill must help on other projects.\n\nAnswer with one JSON object and \
         nothing else:\n{\"op\": \"add\" | \"delete\" | \"replace\", \"find\": \"the line the edit is at, copied \
         exactly from the skill (a step that runs over two lines: both lines; add: the new text goes after \
         it; empty to append)\", \"text\": \"the new line or lines \
         (empty for delete)\", \"why\": \"one sentence\"}\n",
    );
    p
}

fn exe() -> std::io::Result<PathBuf> {
    std::env::current_exe()
}

/// Asks the editor profile through `kc ask`, so thinking and sampling follow the profile.
fn ask(profile: &str, prompt: &str) -> Result<String, String> {
    let mut child = Command::new(exe().map_err(|e| e.to_string())?)
        .args(["ask", "-P", profile, "--hide-reasoning", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("starting kc ask: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("no stdin")?
        .write_all(prompt.as_bytes())
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("kc ask ended with {}", out.status));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

struct Task<'a> {
    bench: Option<&'a Path>,
    total: u32,
}

/// `count` runs of a task with a skill, `parallel` at a time. Returns each run's stats and log digest.
fn runs(
    a: &TuneArgs,
    task: &Task,
    skill: &Path,
    label: &str,
    count: u32,
) -> Result<Vec<(Stats, String)>, Box<dyn std::error::Error>> {
    let results = a.out.join("results.csv");
    let dirs: Vec<PathBuf> = (1..=count)
        .map(|i| a.out.join(format!("{label}-{i}")))
        .collect();
    // A run that already has its row is not run again, so a tuning run that was killed (a reboot, an app
    // update) carries on where it stopped. A folder without a row is a run that died: start it clean.
    let done = std::fs::read_to_string(&results).unwrap_or_default();
    let key = |dir: &Path| {
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let todo: Vec<&PathBuf> = dirs
        .iter()
        .filter(|d| row_for(&done, &key(d)).is_none())
        .collect();
    for dir in &todo {
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
    }
    for batch in todo.chunks(a.parallel.max(1)) {
        let mut children = Vec::new();
        for dir in batch {
            let dir = *dir;
            let mut c = Command::new(exe()?);
            c.args(["eval", "--arm", "single", "-P", &a.profile])
                .arg("--skill")
                .arg(skill)
                .arg("--out")
                .arg(dir)
                .arg("--results")
                .arg(&results)
                .args(["--hidden-total", &task.total.to_string()])
                .args(["--max-turns", &a.max_turns.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(b) = task.bench {
                c.arg("--bench").arg(b);
            }
            eprintln!("  run {}", dir.display());
            children.push((dir, c.spawn()?));
        }
        for (dir, mut child) in children {
            let status = child.wait()?;
            if !status.success() {
                return Err(format!("kc eval for {} ended with {status}", dir.display()).into());
            }
        }
    }
    let csv = std::fs::read_to_string(&results)?;
    dirs.iter()
        .map(|dir| {
            // The row holds the folder's full path; its last part is enough, and the newest row wins.
            let key = key(dir);
            let stats = row_for(&csv, &key).ok_or_else(|| format!("no results row for {key}"))?;
            let log = std::fs::read_to_string(dir.join("_kc_log.jsonl")).unwrap_or_default();
            Ok((stats, digest(&log)))
        })
        .collect()
}

fn line(label: &str, s: &[Stats]) -> String {
    format!(
        "{label}: score {:.1}%, {:.0} tokens generated, {:.1} requests, {:.0} s (mean of {})",
        mean_pass(s) * 100.0,
        mean_generated(s),
        mean(s.iter().map(|r| f64::from(r.requests))),
        mean(s.iter().map(|r| r.wall_s)),
        s.len()
    )
}

pub fn tune(a: TuneArgs) -> Result<(), Box<dyn std::error::Error>> {
    std::fs::create_dir_all(&a.out)?;
    let mut skill = std::fs::read_to_string(&a.skill)?;
    let editor = a.editor.clone().unwrap_or_else(|| a.profile.clone());
    let train = Task {
        bench: a.train.as_deref(),
        total: a.train_total,
    };
    let hold = Task {
        bench: Some(&a.holdout),
        total: a.holdout_total,
    };
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(a.out.join("tune.jsonl"))?;
    let current = a.out.join("skill-0.md");
    std::fs::write(&current, &skill)?;
    eprintln!(
        "kc tune | {} | editor {editor} | {} runs a side",
        a.profile, a.runs
    );
    let mut base_train = runs(&a, &train, &current, "r0-train", a.runs)?;
    let mut base_hold = runs(&a, &hold, &current, "r0-hold", a.runs)?;
    let stats = |v: &[(Stats, String)]| v.iter().map(|(s, _)| *s).collect::<Vec<_>>();
    eprintln!("{}", line("start, train", &stats(&base_train)));
    eprintln!("{}", line("start, held out", &stats(&base_hold)));
    let mut history: Vec<(Edit, bool)> = Vec::new();
    let mut kept = 0;
    for round in 1..=a.rounds {
        let file = a.out.join(format!("skill-{round}.md"));
        let edit_file = a.out.join(format!("edit-{round}.json"));
        let prompt = editor_prompt(&skill, &base_train, &history);
        // One retry with the reason, for an edit that can't be applied.
        let mut problem = None;
        // An edit saved by an earlier, interrupted run of this round is used again, not asked for again.
        let mut found = std::fs::read_to_string(&edit_file)
            .ok()
            .and_then(|t| parse_edit(&t).ok())
            .and_then(|e| apply(&skill, &e).ok().map(|s| (e, s)));
        for _ in 0..2 {
            if found.is_some() {
                break;
            }
            let q = match &problem {
                Some(p) => {
                    format!("{prompt}\nYour last answer could not be used: {p}. Answer again.\n")
                }
                None => prompt.clone(),
            };
            match parse_edit(&ask(&editor, &q)?).and_then(|e| apply(&skill, &e).map(|s| (e, s))) {
                Ok(x) => {
                    found = Some(x);
                    break;
                }
                Err(e) => problem = Some(e),
            }
        }
        let Some((edit, candidate)) = found else {
            let problem = problem.unwrap_or_default();
            eprintln!("round {round}: no usable edit ({problem})");
            writeln!(
                log,
                "{}",
                serde_json::json!({"round": round, "kept": false, "unusable": problem})
            )?;
            continue;
        };
        eprintln!("round {round}: {} {:?} ({})", edit.op, edit.find, edit.why);
        std::fs::write(
            &edit_file,
            serde_json::json!({"op": edit.op, "find": edit.find, "text": edit.text, "why": edit.why})
                .to_string(),
        )?;
        std::fs::write(&file, &candidate)?;
        let cand_train = runs(&a, &train, &file, &format!("r{round}-train"), a.runs)?;
        let cand_hold = runs(&a, &hold, &file, &format!("r{round}-hold"), a.runs)?;
        let ok = keep(
            &stats(&base_train),
            &stats(&base_hold),
            &stats(&cand_train),
            &stats(&cand_hold),
            a.min_gain,
        );
        eprintln!("{}", line("  train", &stats(&cand_train)));
        eprintln!("{}", line("  held out", &stats(&cand_hold)));
        eprintln!("  {}", if ok { "kept" } else { "rejected" });
        writeln!(
            log,
            "{}",
            serde_json::json!({
                "round": round, "op": edit.op, "find": edit.find, "text": edit.text, "why": edit.why,
                "kept": ok,
                "train": {"pass": mean_pass(&stats(&cand_train)), "generated": mean_generated(&stats(&cand_train))},
                "holdout": {"pass": mean_pass(&stats(&cand_hold)), "generated": mean_generated(&stats(&cand_hold))},
                "base_holdout": {"pass": mean_pass(&stats(&base_hold)), "generated": mean_generated(&stats(&base_hold))},
            })
        )?;
        history.push((edit, ok));
        if ok {
            kept += 1;
            skill = candidate;
            base_train = cand_train;
            base_hold = cand_hold;
        }
    }
    let tuned = a.out.join("SKILL.tuned.md");
    std::fs::write(&tuned, &skill)?;
    eprintln!(
        "{kept} of {} edits kept. Tuned skill: {}. {}",
        a.rounds,
        tuned.display(),
        line("held out", &stats(&base_hold))
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKILL: &str = "---\nname: s\ndescription: Building things\n---\n# S\n1. Write tests first.\n2. Read the spec again.\n";

    fn edit(op: &str, find: &str, text: &str) -> Edit {
        Edit {
            op: op.into(),
            find: find.into(),
            text: text.into(),
            why: String::new(),
        }
    }

    #[test]
    fn edits_parse_from_an_answer_with_text_around() {
        let e = parse_edit("Here:\n{\"op\": \"add\", \"find\": \"\", \"text\": \"3. Stop.\", \"why\": \"x\"}\nDone {")
            .unwrap();
        assert_eq!(
            (e.op.as_str(), e.text.as_str(), e.why.as_str()),
            ("add", "3. Stop.", "x")
        );
        assert!(parse_edit("no json").is_err());
        assert!(parse_edit("{\"op\": \"rewrite\"}").is_err());
    }

    #[test]
    fn edits_apply_to_one_line_and_leave_the_name() {
        let s = apply(SKILL, &edit("add", "", "3. Stop when the tests pass.")).unwrap();
        assert!(s.ends_with("2. Read the spec again.\n3. Stop when the tests pass.\n"));
        let s = apply(
            SKILL,
            &edit("add", "Write tests first", "   Run them after each file."),
        )
        .unwrap();
        assert!(s.contains("1. Write tests first.\n   Run them after each file.\n2."));
        // A find that quotes two consecutive lines is one place.
        let two = edit(
            "replace",
            "1. Write tests first.\n   2. Read the spec again.",
            "1. Test, then read.",
        );
        let s = apply(SKILL, &two).unwrap();
        assert!(s.ends_with("# S\n1. Test, then read.\n"), "{s}");
        let s = apply(SKILL, &edit("delete", "Read the spec again", "")).unwrap();
        assert!(!s.contains("Read the spec"));
        let s = apply(
            SKILL,
            &edit(
                "replace",
                "description:",
                "description: Building a package from a spec",
            ),
        )
        .unwrap();
        assert!(s.contains("\ndescription: Building a package from a spec\n"));
        for bad in [
            edit("replace", "name: s", "name: t"),
            edit("delete", "name: s", ""),
            edit("add", "", "---"),
            edit("replace", "description:", "Something else"),
            edit("replace", "no such line", "x"),
            edit("delete", "e", ""),
            edit("replace", "", "x"),
            edit("add", "", "  "),
            edit("delete", "description:\n# S", ""),
            edit("replace", "Write tests first.\nNo such second line", "x"),
            edit("replace", "Write tests first", "1. Write tests first."),
            edit("add", "", &"x".repeat(MAX_EDIT + 1)),
        ] {
            assert!(apply(SKILL, &bad).is_err(), "{bad:?}");
        }
    }

    fn st(passed: u32, generated: u64) -> Stats {
        Stats {
            passed,
            total: 10,
            wall_s: 1.0,
            requests: 5,
            generated,
        }
    }

    #[test]
    fn an_edit_is_kept_only_for_less_work_at_no_lower_score() {
        let base = [st(10, 1000), st(9, 1200)];
        assert!(keep(&base, &base, &base, &[st(10, 900), st(9, 1000)], 0.10));
        // not enough gain
        assert!(!keep(
            &base,
            &base,
            &base,
            &[st(10, 1000), st(9, 1100)],
            0.10
        ));
        // less work but a lower held-out score
        assert!(!keep(&base, &base, &base, &[st(9, 500), st(9, 500)], 0.10));
        // less work, but the train score fell
        assert!(!keep(
            &base,
            &base,
            &[st(8, 500), st(8, 500)],
            &[st(10, 500), st(10, 500)],
            0.10
        ));
    }

    #[test]
    fn rows_and_digests_are_read() {
        let csv = "when,arm\n20261212-0923,kc-single+skill[s],p,m,84,84,100.0,1948,60,1837607,1793584,31196,0,231,1667,60,0,0,0,0,0,0.0000,MaxTurns,,,eval/tune/r0-hold-1\n";
        let s = row_for(csv, "eval/tune/r0-hold-1").unwrap();
        assert_eq!(
            (s.passed, s.total, s.requests, s.generated),
            (84, 84, 60, 31196)
        );
        assert!(row_for(csv, "eval/tune/r0-hold-2").is_none());
        let log = [
            r#"{"type":"tool","tool":"read","summary":"SPEC.md","ok":true,"output":"x"}"#,
            r#"{"type":"tool","tool":"skill","summary":"s","ok":true,"output":"x"}"#,
            r#"{"type":"tool","tool":"write","summary":"a.py","ok":true,"output":"x"}"#,
            r#"{"type":"tool","tool":"shell","summary":"python -m pytest -q","ok":true,"output":"1 passed\n[killed after 120s timeout]"}"#,
            r#"{"type":"repeat","tool":"read"}"#,
            r#"{"type":"tool","tool":"write","summary":"b.py","ok":false,"output":"error"}"#,
        ]
        .join("\n");
        let d = digest(&log);
        assert!(d.starts_with("5 tool calls (write 2, "), "{d}");
        assert!(
            d.contains("skill loaded: call 2; first test run: call 4 (after 1 writes or edits)"),
            "{d}"
        );
        assert!(
            d.contains("reads of SPEC.md: 1; repeated calls pointed out: 1; tool errors: 1; commands killed at a timeout: 1"),
            "{d}"
        );
    }

    #[test]
    fn the_editor_is_told_the_runs_and_what_was_tried() {
        let p = editor_prompt(
            SKILL,
            &[(st(10, 1000), "5 tool calls".into())],
            &[(edit("add", "", "x"), false)],
        );
        assert!(
            p.contains("1. Write tests first.")
                && p.contains("run 1: 10/10 tests, 5 requests, 1000 tokens")
        );
        assert!(p.contains("rejected: no gain"));
    }
}
