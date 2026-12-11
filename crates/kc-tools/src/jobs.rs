//! Commands that outlive one tool call: `shell` with `background` starts one with its output going to a log
//! under `.kc/jobs/`, and `job` reports on it, waits for it or stops it. A model that waits on a long command
//! inside one call either sets a timeout too short and loses the work, or sits through the whole timeout;
//! with a job it can do something else and look at the log.

use crate::shell::{ShellKind, kill_tree};
use crate::{Access, Ctx, Tool, ToolResult, arg_u64};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Child, ExitStatus, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where job logs go, relative to the project root.
pub const JOB_DIR: &str = ".kc/jobs";
/// How much of a log's end `job` shows.
const TAIL: usize = 4000;
/// The longest one `job` call waits.
const MAX_WAIT_S: u64 = 600;

struct Job {
    id: u32,
    command: String,
    child: Child,
    /// Relative to the root, with forward slashes.
    log: String,
    path: PathBuf,
    started: Instant,
    /// Set once it has ended: its status (none if it was stopped) and how long it ran.
    ended: Option<(Option<ExitStatus>, f64)>,
}

impl Job {
    fn poll(&mut self) {
        if self.ended.is_none()
            && let Ok(Some(s)) = self.child.try_wait()
        {
            self.ended = Some((Some(s), self.started.elapsed().as_secs_f64()));
        }
    }

    fn stop(&mut self) {
        self.poll();
        if self.ended.is_none() {
            kill_tree(self.child.id());
            let _ = self.child.wait();
            self.ended = Some((None, self.started.elapsed().as_secs_f64()));
        }
    }

    fn state(&self) -> String {
        match &self.ended {
            None => format!(
                "running, {:.0}s so far",
                self.started.elapsed().as_secs_f64()
            ),
            Some((None, secs)) => format!("stopped after {secs:.1}s"),
            Some((Some(s), secs)) => format!(
                "exit {}, {secs:.1}s",
                s.code().map_or("signal".into(), |c| c.to_string())
            ),
        }
    }
}

/// The jobs one agent started. Whatever still runs when the agent goes away is stopped, so a run leaves no
/// processes behind.
#[derive(Default)]
pub struct Jobs(Mutex<Vec<Job>>);

impl Jobs {
    /// Starts `line` with stdout and stderr going to a new log file, and returns what to tell the model.
    pub fn start(&self, root: &Path, kind: ShellKind, line: &str) -> Result<String, String> {
        let dir = root.join(JOB_DIR);
        std::fs::create_dir_all(&dir).map_err(|e| format!("creating {JOB_DIR}: {e}"))?;
        // Agents of one team share the folder, so the number is the first one no file has.
        let (id, path, file) = (1u32..)
            .find_map(|n| {
                let p = dir.join(format!("job-{n}.log"));
                std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&p)
                    .ok()
                    .map(|f| (n, p, f))
            })
            .ok_or("no free job number")?;
        let err = file.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = kind.command(line);
        cmd.current_dir(root)
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .stdout(file)
            .stderr(err);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("could not start {kind:?}: {e}"))?;
        let log = format!("{JOB_DIR}/job-{id}.log");
        self.0.lock().expect("jobs lock").push(Job {
            id,
            command: line.to_owned(),
            child,
            log: log.clone(),
            path,
            started: Instant::now(),
            ended: None,
        });
        Ok(format!(
            "[started job {id}; its output goes to {log}. Carry on with other work, then call job with id \
             {id} to see whether it has ended (wait_s waits for it), or grep the log.]"
        ))
    }

    fn list(&self) -> String {
        let mut jobs = self.0.lock().expect("jobs lock");
        if jobs.is_empty() {
            return "no jobs started (shell with background: true starts one)".into();
        }
        jobs.iter_mut()
            .map(|j| {
                j.poll();
                format!("job {}: {} [{}] log {}", j.id, j.command, j.state(), j.log)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn report(&self, id: u32, wait: Duration, stop: bool) -> Result<String, String> {
        let deadline = Instant::now() + wait;
        loop {
            {
                let mut jobs = self.0.lock().expect("jobs lock");
                let j = jobs.iter_mut().find(|j| j.id == id).ok_or_else(|| {
                    format!("no job {id} was started by you; call job with no id to list yours")
                })?;
                if stop {
                    j.stop();
                } else {
                    j.poll();
                }
                if j.ended.is_some() || Instant::now() >= deadline {
                    let text = std::fs::read(&j.path)
                        .map(|b| String::from_utf8_lossy(&b).replace("\r\n", "\n"))
                        .unwrap_or_default();
                    let text = crate::shell::strip_ansi(text.trim_end());
                    let shown = if text.len() > TAIL {
                        let from = (text.len() - TAIL..text.len())
                            .find(|&i| text.is_char_boundary(i))
                            .unwrap_or(text.len());
                        format!(
                            "... [the first {from} characters are in {}] ...\n{}",
                            j.log,
                            &text[from..]
                        )
                    } else if text.is_empty() {
                        "(no output yet)".to_owned()
                    } else {
                        text
                    };
                    return Ok(format!("{shown}\n[job {id}: {}; log {}]", j.state(), j.log));
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        if let Ok(jobs) = self.0.get_mut() {
            for j in jobs {
                j.stop();
            }
        }
    }
}

pub struct JobTool;

impl Tool for JobTool {
    fn name(&self) -> &str {
        "job"
    }
    fn description(&self) -> &str {
        "Check a command you started with shell background: true. With an id: the end of its log and whether it is running or its exit code; wait_s waits up to that long for it to end; stop: true kills it. With no id: your jobs."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "id": {"type": "integer"},
            "wait_s": {"type": "integer", "description": "default 0, max 600"},
            "stop": {"type": "boolean"}
        }})
    }
    fn access(&self) -> Access {
        Access::Internal
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let Some(id) = arg_u64(args, "id") else {
            return Ok(ctx.jobs.list());
        };
        let wait = Duration::from_secs(arg_u64(args, "wait_s").unwrap_or(0).min(MAX_WAIT_S));
        let stop = args.get("stop").and_then(Value::as_bool).unwrap_or(false);
        ctx.jobs.report(id as u32, wait, stop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Shell;

    fn cmds() -> (&'static str, &'static str) {
        if cfg!(windows) {
            (
                "Write-Output begin; Start-Sleep 1; Write-Output end",
                "Start-Sleep 60",
            )
        } else {
            ("echo begin; sleep 1; echo end", "sleep 60")
        }
    }

    #[test]
    fn a_job_runs_in_the_background_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        let (quick, slow) = cmds();
        let t0 = Instant::now();
        let r = Shell
            .run(&json!({"command": quick, "background": true}), &ctx)
            .unwrap();
        assert!(
            r.contains("started job 1") && r.contains(".kc/jobs/job-1.log"),
            "{r}"
        );
        let r = JobTool.run(&json!({"id": 1, "wait_s": 30}), &ctx).unwrap();
        assert!(
            r.contains("begin\nend") && r.contains("job 1: exit 0"),
            "{r}"
        );
        // A second one gets the next number; stopping it doesn't wait for it.
        Shell
            .run(&json!({"command": slow, "background": true}), &ctx)
            .unwrap();
        assert!(
            JobTool
                .run(&json!({"id": 2}), &ctx)
                .unwrap()
                .contains("running")
        );
        let r = JobTool.run(&json!({"id": 2, "stop": true}), &ctx).unwrap();
        assert!(r.contains("job 2: stopped"), "{r}");
        assert!(JobTool.run(&json!({}), &ctx).unwrap().lines().count() == 2);
        assert!(JobTool.run(&json!({"id": 9}), &ctx).is_err());
        assert!(t0.elapsed() < Duration::from_secs(40));
    }

    #[test]
    fn jobs_end_with_their_agent() {
        let dir = tempfile::tempdir().unwrap();
        let (_, slow) = cmds();
        let ctx = Ctx::new(dir.path());
        Shell
            .run(&json!({"command": slow, "background": true}), &ctx)
            .unwrap();
        let t0 = Instant::now();
        drop(ctx);
        // The log can be removed once nothing holds it open (Windows refuses while the process lives).
        assert!(t0.elapsed() < Duration::from_secs(20));
        std::fs::remove_file(dir.path().join(JOB_DIR).join("job-1.log")).unwrap();
    }
}
