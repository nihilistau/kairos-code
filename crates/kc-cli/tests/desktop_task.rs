//! M6's scripted desktop task, against the real desktop and a real model, so `--ignored`:
//!
//! ```text
//! cargo test -p kc-cli --test desktop_task -- --ignored --nocapture
//! ```
//!
//! Each round puts Calculator's theme back to "Use system setting" and closes it, has `kc run --desktop`
//! open Calculator and set the theme to Dark, then reads the theme from the UI Automation tree itself.
//! `KC_DESKTOP_RUNS` (default 3) and `KC_DESKTOP_PROFILE` (default openrouter-qwen4-35b-a3b) change it.
//! Calculator is left as it was found: theme "Use system setting", closed.
#![cfg(windows)]

use serde_json::{Value, json};
use std::process::Command;
use std::time::Instant;

fn run(name: &str, args: Value) -> Result<String, String> {
    let tool = kc_desktop::tools(None)
        .into_iter()
        .find(|t| t.name() == name)
        .unwrap();
    tool.run(&args, &kc_tools::Ctx::new(std::env::temp_dir()))
}

fn tree() -> Result<String, String> {
    run("desktop_tree", json!({"window": "calculatorapp"}))
}

/// The id on the first tree line holding every needle.
fn id_of(tree: &str, needles: &[&str]) -> Option<u64> {
    let line = tree
        .lines()
        .find(|l| needles.iter().all(|n| l.contains(n)))?;
    let l = line.trim_start().strip_prefix('[')?;
    l[..l.find(']')?].parse().ok()
}

fn act(action: &str, id: u64) {
    run("desktop_act", json!({"action": action, "id": id})).unwrap();
}

/// Opens Calculator's settings with the theme choices showing; returns the tree.
fn theme_page() -> String {
    let mut t = match tree() {
        Ok(t) => t,
        Err(_) => {
            run("desktop_launch", json!({"app": "calc"})).unwrap();
            tree().unwrap()
        }
    };
    if let Some(nav) = id_of(&t, &["Button \"Open Navigation\""]) {
        act("invoke", nav);
        t = tree().unwrap();
    }
    if let Some(s) = id_of(&t, &["ListItem \"Settings\""]) {
        act("select", s);
        t = tree().unwrap();
    }
    if let Some(g) = id_of(&t, &["Group \"App theme\" [collapsed]"]) {
        act("expand", g);
        t = tree().unwrap();
    }
    t
}

fn selected_theme(t: &str) -> Option<String> {
    let line = t
        .lines()
        .find(|l| l.contains("RadioButton") && l.contains("[selected]"))?;
    Some(line.split('"').nth(1)?.to_owned())
}

fn set_theme(name: &str) {
    let t = theme_page();
    let id = id_of(&t, &[&format!("RadioButton \"{name}\"")]).expect("theme choices");
    act("select", id);
}

fn close_calc() {
    let _ = run(
        "desktop_act",
        json!({"action": "close", "window": "calculatorapp"}),
    );
}

#[test]
#[ignore]
fn kc_sets_calculators_theme() {
    let runs: u32 = std::env::var("KC_DESKTOP_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let profile =
        std::env::var("KC_DESKTOP_PROFILE").unwrap_or_else(|_| "openrouter-qwen4-35b-a3b".into());
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut passed = 0;
    for round in 1..=runs {
        set_theme("Use system setting");
        close_calc();
        let dir = tempfile::tempdir().unwrap();
        let t0 = Instant::now();
        let out = Command::new(env!("CARGO_BIN_EXE_kc"))
            .current_dir(&repo)
            .env("KC_HOME", dir.path().join("home"))
            .args(["run", "-P", &profile, "--desktop", "--no-mcp", "--max-turns", "25"])
            .args(["--allow", "Desktop(calc*)"])
            .arg("--cwd")
            .arg(dir.path())
            .args([
                "-p",
                "Open the Windows Calculator app and, in Calculator's own Settings page, set its App theme to \
                 Dark (not the Windows theme). Check in the app that the change took, then say what you did.",
            ])
            .output()
            .unwrap();
        let secs = t0.elapsed().as_secs_f64();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let theme = selected_theme(&theme_page());
        let ok = theme.as_deref() == Some("Dark");
        passed += u32::from(ok);
        let tools: Vec<&str> = stderr.lines().filter(|l| l.contains("desktop_")).collect();
        println!(
            "round {round}: {} in {secs:.0} s, theme now {theme:?}, {} desktop calls",
            if ok { "PASS" } else { "FAIL" },
            tools.len()
        );
        for l in stderr
            .lines()
            .filter(|l| l.starts_with('>') || l.starts_with("stop:"))
        {
            println!("    {}", l.chars().take(300).collect::<String>());
        }
        if !ok {
            println!(
                "--- stderr ---\n{stderr}\n--- stdout ---\n{}",
                String::from_utf8_lossy(&out.stdout)
            );
        }
    }
    set_theme("Use system setting");
    close_calc();
    println!("{passed}/{runs} passed");
    assert_eq!(passed, runs);
}
