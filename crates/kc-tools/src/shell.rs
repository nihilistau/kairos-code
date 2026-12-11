use crate::{Access, Ctx, Tool, ToolResult, arg_str, arg_u64};
use serde_json::{Value, json};
use std::io::Read as _;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    /// `pwsh` if installed, else Windows PowerShell.
    PowerShell,
    Bash,
}

impl ShellKind {
    pub fn default_for_os() -> Self {
        if cfg!(windows) {
            Self::PowerShell
        } else {
            Self::Bash
        }
    }

    pub(crate) fn command(self, line: &str) -> Command {
        match self {
            Self::PowerShell => {
                let exe = if which("pwsh") { "pwsh" } else { "powershell" };
                let mut c = Command::new(exe);
                c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", line]);
                c
            }
            Self::Bash => {
                let mut c = Command::new("bash");
                c.args(["-c", line]);
                c
            }
        }
    }
}

fn which(exe: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let names: Vec<String> = if cfg!(windows) {
        vec![format!("{exe}.exe")]
    } else {
        vec![exe.to_owned()]
    };
    std::env::split_paths(&path).any(|d| names.iter().any(|n| d.join(n).is_file()))
}

/// Kills a process and everything it started.
pub fn kill_tree(pid: u32) {
    if cfg!(windows) {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    } else {
        // The child leads its own process group (see `run`), so the group id is its pid.
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .stderr(Stdio::null())
            .status();
    }
}

/// What a finished (or killed) process printed.
pub struct Captured {
    /// stdout and stderr interleaved as they arrived, with CRLF as LF and escape codes stripped.
    pub output: String,
    /// `None` when it was killed at the timeout.
    pub status: Option<std::process::ExitStatus>,
    pub secs: f64,
}

/// Runs a command with no stdin, capturing stdout and stderr together, and kills its whole process tree at
/// the timeout.
pub fn run_captured(mut cmd: Command, timeout: Duration) -> Result<Captured, String> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut r| {
        let buf = buf.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            while let Ok(n) = r.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                buf.lock()
                    .expect("output lock")
                    .extend_from_slice(&chunk[..n]);
            }
        })
    })
    .collect();
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() >= timeout => {
                kill_tree(child.id());
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                kill_tree(child.id());
                return Err(format!("waiting for the process: {e}"));
            }
        }
    };
    // Readers end when every process holding the pipes is gone; don't wait forever on stragglers.
    let deadline = Instant::now() + Duration::from_secs(2);
    for r in readers {
        while !r.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let out = String::from_utf8_lossy(&buf.lock().expect("output lock")).replace("\r\n", "\n");
    Ok(Captured {
        output: strip_ansi(&out),
        status,
        secs: start.elapsed().as_secs_f64(),
    })
}

/// Where the whole of a cut output goes, relative to the project root.
pub const OUT_DIR: &str = ".kc/out";

/// Long output cut to its head and tail, with the whole of it saved under `.kc/out/` and named in the cut,
/// so the model searches the file instead of running the command again. The file is named by its content:
/// the same output gives the same text, which the agent's repeat check relies on.
fn clip_saved(out: &str, root: &std::path::Path) -> String {
    if out.len() <= MAX_OUTPUT {
        return out.to_owned();
    }
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    out.hash(&mut h);
    let rel = format!("{OUT_DIR}/{:016x}.txt", h.finish());
    let path = root.join(&rel);
    let saved = path.is_file()
        || (std::fs::create_dir_all(root.join(OUT_DIR)).is_ok()
            && std::fs::write(&path, out).is_ok());
    let clipped = crate::clip(out, MAX_OUTPUT);
    if !saved {
        return clipped;
    }
    clipped.replacen(
        " characters cut] ...",
        &format!(" characters cut; the whole output is in {rel}: grep or read that, don't run the command again] ..."),
        1,
    )
}

pub struct Shell;

impl Tool for Shell {
    fn name(&self) -> &str {
        "shell"
    }
    fn description(&self) -> &str {
        "Run a command in the project folder (PowerShell on Windows, bash elsewhere; set shell to choose). Output is stdout+stderr; long output is cut and the whole of it saved to a file you can grep. Runs are killed at the timeout: for anything that may take minutes (a build, a long test run, a server) pass background: true and check it with job."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "command": {"type": "string"},
            "timeout_s": {"type": "integer", "description": "default 120, max 1800"},
            "background": {"type": "boolean", "description": "start it and return at once; output goes to a log"},
            "shell": {"type": "string", "enum": ["powershell", "bash"]}
        }, "required": ["command"]})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let line = arg_str(args, "command")?;
        let kind = match args.get("shell").and_then(Value::as_str) {
            Some("bash") => ShellKind::Bash,
            Some("powershell") => ShellKind::PowerShell,
            _ => ctx.shell,
        };
        if args.get("background").and_then(Value::as_bool) == Some(true) {
            return ctx.jobs.start(&ctx.root, kind, line);
        }
        let timeout = arg_u64(args, "timeout_s").map_or(ctx.default_timeout, |s| {
            Duration::from_secs(s.clamp(1, 1800))
        });
        let mut cmd = kind.command(line);
        cmd.current_dir(&ctx.root).env("NO_COLOR", "1");
        let done =
            run_captured(cmd, timeout).map_err(|e| format!("could not start {kind:?}: {e}"))?;
        let (out, status, secs) = (done.output, done.status, done.secs);
        let out = clip_saved(out.trim_end(), &ctx.root);
        Ok(match status {
            None => format!(
                "{out}\n[killed after {}s timeout; if it needs longer, run it with background: true and check it with job]",
                timeout.as_secs()
            ),
            Some(s) if s.success() => {
                if out.is_empty() {
                    format!("[exit 0, {secs:.1}s, no output]")
                } else {
                    format!("{out}\n[exit 0, {secs:.1}s]")
                }
            }
            Some(s) => format!(
                "{out}\n[exit {}, {secs:.1}s]",
                s.code().map_or("signal".into(), |c| c.to_string())
            ),
        })
    }
}

/// Removes terminal escape sequences (colours, highlighting): to a model they are noise.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.next() {
            // CSI: parameters and intermediates, then one final byte in @..~
            Some('[') => {
                for n in chars.by_ref() {
                    if ('@'..='~').contains(&n) {
                        break;
                    }
                }
            }
            // OSC: up to BEL or ESC \
            Some(']') => {
                while let Some(n) = chars.next() {
                    if n == '\u{7}' {
                        break;
                    }
                    if n == '\u{1b}' {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_codes_are_stripped() {
        assert_eq!(
            strip_ansi("> a.rs:1:\u{1b}[7mpub fn x\u{1b}[0m() {\u{1b}[0m\n\u{1b}]0;title\u{7}ok"),
            "> a.rs:1:pub fn x() {\nok"
        );
    }

    fn ctx() -> Ctx {
        Ctx::new(std::env::temp_dir())
    }

    #[test]
    fn long_output_is_cut_and_saved_whole() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        let cmd = if cfg!(windows) {
            "1..9000 | ForEach-Object { \"line $_\" }"
        } else {
            "seq 1 9000 | sed 's/^/line /'"
        };
        let r = Shell.run(&json!({"command": cmd}), &ctx).unwrap();
        assert!(
            r.len() < MAX_OUTPUT + 400 && r.contains("line 9000"),
            "{}",
            r.len()
        );
        let rel = r
            .split("the whole output is in ")
            .nth(1)
            .and_then(|t| t.split(':').next())
            .expect("the cut names a file");
        let whole = std::fs::read_to_string(dir.path().join(rel)).unwrap();
        assert!(whole.contains("line 4500\n") && !r.contains("line 4500\n"));
        // The same output again names the same file, so a repeated call still reads as a repeat.
        let again = Shell.run(&json!({"command": cmd}), &ctx).unwrap();
        assert!(again.contains(rel));
        assert_eq!(
            std::fs::read_dir(dir.path().join(OUT_DIR)).unwrap().count(),
            1
        );
    }

    #[test]
    fn runs_and_reports_exit_code() {
        let r = Shell
            .run(&json!({"command": "echo hello; exit 3"}), &ctx())
            .unwrap();
        assert!(r.contains("hello") && r.contains("[exit 3"), "{r}");
    }

    #[test]
    fn timeout_kills_the_tree() {
        // A child that spawns a grandchild sleeper; both must die at the timeout.
        let cmd = if cfg!(windows) {
            "Start-Process -NoNewWindow powershell -ArgumentList '-Command','Start-Sleep 30'; Start-Sleep 30"
        } else {
            "sleep 30 & sleep 30"
        };
        let t = Instant::now();
        let r = Shell
            .run(&json!({"command": cmd, "timeout_s": 2}), &ctx())
            .unwrap();
        assert!(r.contains("killed after 2s"), "{r}");
        assert!(
            t.elapsed() < Duration::from_secs(10),
            "took {:?}",
            t.elapsed()
        );
    }
}
