//! Running another harness (Claude Code, pi, Codex, opencode) as a team's worker: one process per brief,
//! started in the project folder, whose output becomes the report. See `kc_config::harness` for the files
//! that describe them.

use crate::agent::Totals;
use kc_config::harness::{Harness, Output, PromptVia, find_program};
use serde_json::Value;
use std::path::Path;
use std::process::Stdio;
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

/// Longest report kept from a harness's output.
const MAX_REPORT: usize = 8000;

/// What a harness run left: its report, why it stopped, and what it reported spending.
#[derive(Debug, Clone)]
pub struct External {
    pub text: String,
    pub stop: String,
    pub totals: Totals,
}

/// Put before the brief: an external worker can't call `message_orchestrator`, so it decides for itself.
pub const EXTERNAL_NOTE: &str = "You are a worker for an orchestrator agent, not a person, and you can't ask it \
questions: make reasonable choices and say what you chose. Do the task below and nothing else; check your work \
(build, run the tests) before you finish. End with a short report: what you changed (files), what you ran to \
check it and what it showed, and anything left open.";

/// Runs `h` on `brief` in `root`. `scratch` holds the brief file for `{brief_file}`. Cancelling kills the
/// process tree.
pub async fn run(
    h: &Harness,
    root: &Path,
    brief: &str,
    scratch: &Path,
    cancel: &CancellationToken,
) -> External {
    let start = Instant::now();
    let mut out = match run_inner(h, root, brief, scratch, cancel).await {
        Ok(e) => e,
        Err(e) => External {
            text: format!("error: {e}"),
            stop: "error".into(),
            totals: Totals::default(),
        },
    };
    out.totals.wall_s = start.elapsed().as_secs_f64();
    out
}

async fn run_inner(
    h: &Harness,
    root: &Path,
    brief: &str,
    scratch: &Path,
    cancel: &CancellationToken,
) -> Result<External, String> {
    std::fs::create_dir_all(scratch).map_err(|e| format!("{}: {e}", scratch.display()))?;
    let brief_file = scratch.join(format!(
        "brief-{}-{}.md",
        h.name,
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis())
    ));
    std::fs::write(&brief_file, brief).map_err(|e| format!("{}: {e}", brief_file.display()))?;
    let args = h.args(brief, &brief_file);
    let program = find_program(&args[0])
        .ok_or_else(|| format!("{} is not on PATH (harness {})", args[0], h.name))?;
    let batch = program
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    // A .cmd shim (npm installs `claude.cmd`, `pi.cmd`) runs through cmd.exe.
    let mut cmd = if batch {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/D").arg("/C").arg(&program);
        c
    } else {
        tokio::process::Command::new(&program)
    };
    for (k, _) in std::env::vars_os() {
        if h.removes(&k.to_string_lossy()) {
            cmd.env_remove(&k);
        }
    }
    cmd.args(&args[1..])
        .current_dir(root)
        .envs(&h.env)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let via = h.prompt_via();
    cmd.stdin(if via == PromptVia::Stdin {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let text = brief.to_owned();
        tokio::spawn(async move {
            let _ = stdin.write_all(text.as_bytes()).await;
            let _ = stdin.shutdown().await;
        });
    }
    let read = |r: Option<Box<dyn tokio::io::AsyncRead + Send + Unpin>>| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf).await;
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let stdout = read(child.stdout.take().map(|s| Box::new(s) as _));
    let stderr = read(child.stderr.take().map(|s| Box::new(s) as _));
    let pid = child.id();
    let status = tokio::select! {
        s = child.wait() => Some(s.map_err(|e| e.to_string())?),
        () = cancel.cancelled() => {
            if let Some(pid) = pid {
                tokio::task::spawn_blocking(move || kc_tools::kill_tree(pid)).await.ok();
            }
            let _ = child.kill().await;
            None
        }
    };
    let stdout = stdout.await.unwrap_or_default();
    let stderr = stderr.await.unwrap_or_default();
    let _ = std::fs::remove_file(&brief_file);
    Ok(parse(
        h,
        status.map(|s| (s.success(), s.code())),
        &stdout,
        &stderr,
    ))
}

/// The report from a finished run. `status` is (success, exit code), None when it was killed.
pub fn parse(
    h: &Harness,
    status: Option<(bool, Option<i32>)>,
    stdout: &str,
    stderr: &str,
) -> External {
    let mut totals = Totals::default();
    let mut failed = false;
    let mut text = stdout.trim().to_owned();
    if h.output == Output::Json {
        match last_json(stdout) {
            Some(v) => {
                let f = &h.json;
                let num = |p: &Option<String>| {
                    p.as_deref()
                        .and_then(|p| field(&v, p))
                        .and_then(Value::as_f64)
                };
                if let Some(r) = f.result.as_deref().and_then(|p| field(&v, p)) {
                    text = r.as_str().map_or_else(|| r.to_string(), str::to_owned);
                }
                failed = f
                    .error
                    .as_deref()
                    .and_then(|p| field(&v, p))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                totals.cost = num(&f.cost).unwrap_or(0.0);
                totals.prompt_tokens = num(&f.input_tokens).unwrap_or(0.0) as u64;
                totals.completion_tokens = num(&f.output_tokens).unwrap_or(0.0) as u64;
                totals.requests = num(&f.turns).unwrap_or(1.0) as u32;
            }
            None => failed = true,
        }
    } else {
        totals.requests = 1;
    }
    let stop = match status {
        None => "cancelled or out of time".to_owned(),
        Some((true, _)) if !failed => "done".to_owned(),
        Some((_, code)) => {
            format!(
                "error (exit {})",
                code.map_or("?".into(), |c| c.to_string())
            )
        }
    };
    if text.is_empty() || stop != "done" {
        let err = stderr.trim();
        if !err.is_empty() {
            text = if text.is_empty() {
                err.to_owned()
            } else {
                format!("{text}\n\nstderr:\n{err}")
            };
        }
    }
    if text.is_empty() {
        text = "(no report)".into();
    }
    External {
        text: kc_tools::clip(&text, MAX_REPORT),
        stop,
        totals,
    }
}

/// The last line of `s` that is a JSON object, or `s` itself if it is one.
fn last_json(s: &str) -> Option<Value> {
    s.lines()
        .rev()
        .filter(|l| l.trim_start().starts_with('{'))
        .find_map(|l| {
            serde_json::from_str::<Value>(l)
                .ok()
                .filter(Value::is_object)
        })
        .or_else(|| {
            serde_json::from_str::<Value>(s.trim())
                .ok()
                .filter(Value::is_object)
        })
}

/// `a.b.c` in `v`.
fn field<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    path.split('.').try_fold(v, |v, k| v.get(k))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude() -> Harness {
        kc_config::harness::named("claude-code", None)
            .unwrap()
            .unwrap()
    }

    #[test]
    fn json_report_and_numbers() {
        let out = r#"{"type":"result","subtype":"success","is_error":false,"result":"Changed a.rs; tests pass.","total_cost_usd":0.0421,"num_turns":7,"usage":{"input_tokens":1200,"output_tokens":340}}"#;
        let e = parse(
            &claude(),
            Some((true, Some(0))),
            &format!("noise\n{out}\n"),
            "",
        );
        assert_eq!(e.text, "Changed a.rs; tests pass.");
        assert_eq!(e.stop, "done");
        assert_eq!(e.totals.cost, 0.0421);
        assert_eq!(
            (
                e.totals.requests,
                e.totals.prompt_tokens,
                e.totals.completion_tokens
            ),
            (7, 1200, 340)
        );
    }

    #[test]
    fn failures_carry_stderr() {
        let e = parse(
            &claude(),
            Some((true, Some(0))),
            r#"{"is_error":true,"result":"Not logged in"}"#,
            "",
        );
        assert!(e.stop.starts_with("error"), "{}", e.stop);
        assert_eq!(e.text, "Not logged in");
        let e = parse(&claude(), Some((false, Some(2))), "", "unknown flag --x");
        assert_eq!(e.stop, "error (exit 2)");
        assert_eq!(e.text, "unknown flag --x");
        let pi = kc_config::harness::named("pi", None).unwrap().unwrap();
        let e = parse(&pi, None, "half a report", "");
        assert_eq!(
            (e.text.as_str(), e.stop.as_str()),
            ("half a report", "cancelled or out of time")
        );
    }

    /// A stand-in harness: a shell script that reads the brief from stdin or a file and reports.
    #[cfg(unix)]
    #[tokio::test]
    async fn runs_a_process_in_the_project_with_the_brief() {
        let d = tempfile::tempdir().unwrap();
        let stdin = Harness::from_toml(
            "echo",
            r#"command = ["sh", "-c", "read -r line; echo \"did: $line in $(basename $PWD)\""]"#,
        )
        .unwrap();
        let root = d.path().join("proj");
        std::fs::create_dir_all(&root).unwrap();
        let cancel = CancellationToken::new();
        let e = run(&stdin, &root, "fix it\nmore", &d.path().join("s"), &cancel).await;
        assert_eq!(
            (e.text.as_str(), e.stop.as_str()),
            ("did: fix it in proj", "done")
        );

        let file = Harness::from_toml("cat", r#"command = ["cat", "{brief_file}"]"#).unwrap();
        let e = run(&file, &root, "the brief", &d.path().join("s"), &cancel).await;
        assert_eq!(e.text, "the brief");
        assert_eq!(
            std::fs::read_dir(d.path().join("s")).unwrap().count(),
            0,
            "brief file removed"
        );

        // cargo sets CARGO_PKG_NAME for the test; env_remove keeps it from the harness.
        let env = Harness::from_toml(
            "env",
            r#"command = ["sh", "-c", "echo \"[$CARGO_PKG_NAME][$CARGO_MANIFEST_DIR]\""]
env_remove = ["CARGO_PKG_*"]"#,
        )
        .unwrap();
        let e = run(&env, &root, "", &d.path().join("s"), &cancel).await;
        assert!(e.text.starts_with("[][/"), "{}", e.text);

        let missing = Harness::from_toml("m", r#"command = ["no-such-harness-kc"]"#).unwrap();
        let e = run(&missing, &root, "x", &d.path().join("s"), &cancel).await;
        assert!(e.text.contains("is not on PATH"), "{}", e.text);

        let slow = Harness::from_toml("s", r#"command = ["sleep", "30"]"#).unwrap();
        let c = CancellationToken::new();
        let c2 = c.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            c2.cancel();
        });
        let t = Instant::now();
        let e = run(&slow, &root, "x", &d.path().join("s"), &c).await;
        assert_eq!(e.stop, "cancelled or out of time");
        assert!(t.elapsed().as_secs() < 10);
    }
}
