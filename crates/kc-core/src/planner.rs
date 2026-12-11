//! The planner: an agent that turns a goal into plan files, before any code is written.
//!
//! The plan has the shape that has worked for this project and its neighbours: a `PLAN.md` with the goal,
//! the constraints and a table of milestones, and one file per milestone with its scope and "done when"
//! checks. It says what and how to check, and stays loose on how to build. The planner knows which models
//! and harnesses are available and says which should do each milestone.
//!
//! It reads the project but writes only its plan folder (`Config::writes_under`), so `kc plan` is safe to
//! run anywhere, and a team's orchestrator can be handed a plan made by a stronger model than the one that
//! does the work.

use kc_config::harness::Harness;
use kc_config::profile::Profile;
use std::path::{Path, PathBuf};

/// Where plans go, under the project root.
pub const PLAN_DIR: &str = ".kc/plan";

/// The planner's role, for the system prompt. `dir` is the plan folder, relative to the project.
pub fn note(dir: &str, resources: &str) -> String {
    format!(
        "You are the planner. You don't write code: you read what you need (the spec, the project) and write a \
         plan that other agents will carry out, into {dir}/. You write only there.\n\
         Write {dir}/PLAN.md: the goal in a few lines; constraints that hold throughout; then a table of \
         milestones (| # | Goal | Done when | Who |), in the order they are built.\n\
         Write one file per milestone, {dir}/milestones/M<n>-<short-name>.md, with: Scope (what exists when it \
         is done, and the files it owns); Done when (commands to run and what they must show: tests, not \
         reading output by eye); Notes (decisions already made, traps).\n\
         Rules for a plan that works:\n\
         - Each milestone is one agent's job, small enough for about 60 steps, and leaves the project working. \
         Later milestones build on earlier ones; none needs two agents in the same file at once.\n\
         - The milestone that first builds something also writes its tests. Every later milestone runs them.\n\
         - Say what and how to check. Leave how to build to the agent, except where the spec forces a choice.\n\
         - Where a design choice is forced, choose the simplest one that meets the spec, and say so. Don't ask \
         for cleverness the spec doesn't need: a plan that demands a hard design costs every agent after it.\n\
         - In Who, name the profile or harness that should do the milestone, from the list below: the local \
         model for ordinary work (it is free and slow), a stronger one only where the milestone is hard to \
         get right.\n\
         Finish by replying with a short summary of the plan. Don't ask questions; note assumptions in \
         PLAN.md.\n\n{resources}"
    )
}

/// What the planner can assign work to: profiles (with whether each can be used now) and installed harnesses.
pub fn resources(profiles: &[(Profile, bool)], harnesses: &[(Harness, bool)]) -> String {
    let mut s = String::from("Available to do the work:\n");
    for (p, usable) in profiles {
        let local = is_local(&p.base_url);
        s.push_str(&format!(
            "- profile {}: {} ({}, {}k context{}){}\n",
            p.name,
            p.model,
            if local { "local, free" } else { "cloud, paid" },
            p.context / 1024,
            if p.vision { ", reads images" } else { "" },
            if *usable { "" } else { " [no key: not usable]" }
        ));
    }
    for (h, installed) in harnesses {
        if *installed {
            s.push_str(&format!(
                "- harness {}: another coding agent, paid, strong; one self-contained job at a time\n",
                h.name
            ));
        }
    }
    s
}

fn is_local(url: &str) -> bool {
    let u = url.to_ascii_lowercase();
    u.contains("127.0.0.1") || u.contains("localhost")
}

/// What a plan folder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub dir: PathBuf,
    /// Milestone files, in order of their number.
    pub milestones: Vec<PathBuf>,
}

/// The plan in `dir`, if `PLAN.md` is there. Milestones are `milestones/M<n>*.md`, sorted by `n`.
pub fn read(dir: &Path) -> Option<Plan> {
    if !dir.join("PLAN.md").is_file() {
        return None;
    }
    let mut ms: Vec<(u32, PathBuf)> = std::fs::read_dir(dir.join("milestones"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_string_lossy().into_owned();
            let rest = name.strip_prefix('M').or_else(|| name.strip_prefix('m'))?;
            if !name.ends_with(".md") {
                return None;
            }
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            Some((digits.parse().ok()?, p))
        })
        .collect();
    ms.sort();
    Some(Plan {
        dir: dir.to_path_buf(),
        milestones: ms.into_iter().map(|(_, p)| p).collect(),
    })
}

/// Put before a task when a plan was made for it: the orchestrator (or a solo agent) follows the plan
/// instead of making its own.
pub fn follow_note(plan: &Plan, root: &Path) -> String {
    let rel = |p: &Path| {
        p.strip_prefix(root)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/")
    };
    let list: Vec<String> = plan.milestones.iter().map(|m| rel(m)).collect();
    format!(
        "A plan for this task has been written: {}/PLAN.md, with milestones {}. Read PLAN.md first and follow \
         it instead of planning again: do the milestones in order, one at a time, and run each one's \"Done \
         when\" commands before moving on. Delegate one milestone to one agent: don't give an agent several, and \
         don't send the next until this one's commands pass. Each brief names the milestone file's path so \
         the agent reads it, and adds what the agent needs to know about the project so far. If a milestone turns out wrong, fix \
         the plan file first, briefly, then carry on.",
        rel(&plan.dir),
        if list.is_empty() {
            "(none; the table in PLAN.md is the plan)".to_owned()
        } else {
            list.join(", ")
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(name: &str, url: &str) -> Profile {
        Profile::from_toml(
            &format!(
                "name = \"{name}\"\nbackend = \"openai-compat\"\nbase_url = \"{url}\"\nmodel = \"m-{name}\"\n\
                 context = 131072\n"
            ),
            Path::new("t.toml"),
        )
        .unwrap()
    }

    #[test]
    fn resources_say_what_is_local_paid_and_usable() {
        let h = |n: &str| Harness::from_toml(n, "command = [\"x\"]").unwrap();
        let r = resources(
            &[
                (profile("local", "http://127.0.0.1:8090"), true),
                (profile("cloud", "https://openrouter.ai/api/v1"), false),
            ],
            &[(h("claude-code"), true), (h("pi"), false)],
        );
        assert!(
            r.contains("- profile local: m-local (local, free, 128k context)\n"),
            "{r}"
        );
        assert!(
            r.contains("- profile cloud: m-cloud (cloud, paid, 128k context) [no key: not usable]")
        );
        assert!(r.contains("- harness claude-code:"));
        assert!(!r.contains("harness pi"));
        let n = note(".kc/plan", &r);
        assert!(n.contains(".kc/plan/milestones/M<n>-<short-name>.md") && n.ends_with(&r));
    }

    #[test]
    fn reads_a_plan_folder_in_milestone_order() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join(".kc/plan");
        assert_eq!(read(&dir), None);
        std::fs::create_dir_all(dir.join("milestones")).unwrap();
        std::fs::write(dir.join("PLAN.md"), "# Plan").unwrap();
        for f in [
            "M10-polish.md",
            "M2-eval.md",
            "M1-parse.md",
            "notes.txt",
            "Mx.md",
        ] {
            std::fs::write(dir.join("milestones").join(f), "x").unwrap();
        }
        let plan = read(&dir).unwrap();
        let names: Vec<String> = plan
            .milestones
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["M1-parse.md", "M2-eval.md", "M10-polish.md"]);
        let f = follow_note(&plan, d.path());
        assert!(f.contains(".kc/plan/PLAN.md"), "{f}");
        assert!(f.contains(".kc/plan/milestones/M1-parse.md, .kc/plan/milestones/M2-eval.md"));
    }
}
