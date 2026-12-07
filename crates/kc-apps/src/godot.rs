//! Godot through its command line: `--check-only` for scripts, `--headless --quit-after` for runs, and the
//! movie maker (`--write-movie`) for a frame to look at.
//!
//! Godot exits 0 even when scripts fail, so the tools read its log: each `ERROR:` / `SCRIPT ERROR:` /
//! `WARNING:` with the indented lines under it is one issue, and an issue that repeats every frame is shown
//! once with a count. A project is imported (`--import`) before a run when anything in it is newer than the
//! last import; without that, `class_name`s and new resources don't resolve.

use crate::look::{NO_VISION, ask};
use crate::{MAX_OUTPUT, ending, resolve};
use kc_desktop::Vision;
use kc_tools::{Access, Captured, Ctx, Tool, ToolResult};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub(crate) fn tools(exe: PathBuf, vision: Option<Arc<Vision>>) -> Vec<Arc<dyn Tool>> {
    let exe = Arc::new(exe);
    vec![
        Arc::new(Check { exe: exe.clone() }),
        Arc::new(Run { exe: exe.clone() }),
        Arc::new(Capture { exe, vision }),
    ]
}

/// Written into `.godot/` after an import; files newer than it mean the next run imports again.
const MARKER: &str = "kc-imported";
const MAX_SCRIPTS: usize = 200;

fn project_dir(root: &Path, args: &Value) -> Result<PathBuf, String> {
    let mut dir = resolve(root, args["project"].as_str().unwrap_or("."));
    if dir.file_name().is_some_and(|n| n == "project.godot") {
        dir.pop();
    }
    if !dir.join("project.godot").is_file() {
        return Err(format!(
            "no project.godot in {}: a Godot project needs one (config_version=5, \
             [application] run/main_scene=\"res://main.tscn\")",
            dir.display()
        ));
    }
    Ok(dir)
}

/// `res://…` for a path given as `res://…`, or relative to the project, or relative to the working folder.
fn res_path(root: &Path, project: &Path, p: &str) -> Result<String, String> {
    if p.starts_with("res://") {
        return Ok(p.to_owned());
    }
    let in_project = resolve(project, p);
    let full = if in_project.exists() {
        in_project
    } else {
        resolve(root, p)
    };
    let rel = full.strip_prefix(project).map_err(|_| {
        format!(
            "{} is outside the project {}",
            full.display(),
            project.display()
        )
    })?;
    Ok(format!(
        "res://{}",
        rel.to_string_lossy().replace('\\', "/")
    ))
}

/// The project's files, without `.godot/` and other hidden folders.
fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if p.is_dir() {
            files(&p, out);
        } else if out.len() < 20_000 {
            out.push(p);
        }
    }
}

fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn godot(exe: &Path, project: &Path, args: &[String], timeout_s: u64) -> Result<Captured, String> {
    let mut cmd = Command::new(exe);
    cmd.current_dir(project)
        .arg("--path")
        .arg(project)
        .args(args);
    kc_tools::run_captured(cmd, Duration::from_secs(timeout_s))
        .map_err(|e| format!("could not start Godot ({}): {e}", exe.display()))
}

/// Imports the project if anything changed since the last import; returns the import's issues, if any.
fn import(exe: &Path, project: &Path) -> Result<String, String> {
    let marker = project.join(".godot").join(MARKER);
    let mut all = Vec::new();
    files(project, &mut all);
    let stale = match modified(&marker) {
        None => true,
        Some(at) => all.iter().any(|f| modified(f).is_some_and(|m| m > at)),
    };
    if !stale {
        return Ok(String::new());
    }
    let done = godot(exe, project, &["--headless".into(), "--import".into()], 300)?;
    if done.status.is_none() {
        return Err("Godot's import took over 300s and was stopped".into());
    }
    let _ = std::fs::create_dir_all(project.join(".godot"));
    let _ = std::fs::write(&marker, "");
    let log = Log::parse(&done.output);
    Ok(if log.issues() == 0 {
        String::new()
    } else {
        format!("Import:\n{}\n", log.render(false))
    })
}

enum Entry {
    Print(String),
    Issue {
        text: String,
        error: bool,
        count: usize,
    },
}

/// Godot's output as prints and issues, repeated issues folded.
#[derive(Default)]
struct Log {
    entries: Vec<Entry>,
}

const ISSUE_PREFIXES: &[&str] = &[
    "SCRIPT ERROR:",
    "USER SCRIPT ERROR:",
    "ERROR:",
    "USER ERROR:",
    "SCRIPT WARNING:",
    "USER SCRIPT WARNING:",
    "WARNING:",
    "USER WARNING:",
];

impl Log {
    fn parse(out: &str) -> Self {
        let mut log = Self::default();
        log.add(out);
        log
    }

    fn add(&mut self, out: &str) {
        let mut current: Option<(String, bool)> = None;
        let flush = |log: &mut Self, cur: &mut Option<(String, bool)>| {
            if let Some((text, error)) = cur.take() {
                log.issue(text, error);
            }
        };
        for line in out.lines() {
            let t = line.trim_end();
            if let Some(p) = ISSUE_PREFIXES.iter().find(|p| t.starts_with(**p)) {
                flush(self, &mut current);
                current = Some((t.to_owned(), p.contains("ERROR")));
            } else if let Some((text, _)) = current
                .as_mut()
                .filter(|_| t.starts_with(char::is_whitespace) && !t.trim().is_empty())
            {
                text.push('\n');
                text.push_str(t);
            } else {
                flush(self, &mut current);
                if noise(t) {
                    continue;
                }
                self.entries.push(Entry::Print(t.to_owned()));
            }
        }
        flush(self, &mut current);
    }

    fn issue(&mut self, text: String, error: bool) {
        for e in &mut self.entries {
            if let Entry::Issue { text: t, count, .. } = e
                && *t == text
            {
                *count += 1;
                return;
            }
        }
        self.entries.push(Entry::Issue {
            text,
            error,
            count: 1,
        });
    }

    fn counts(&self, errors: bool) -> (usize, usize) {
        self.entries
            .iter()
            .filter_map(|e| match e {
                Entry::Issue { error, count, .. } if *error == errors => Some(*count),
                _ => None,
            })
            .fold((0, 0), |(n, d), c| (n + c, d + 1))
    }

    fn issues(&self) -> usize {
        self.counts(true).1 + self.counts(false).1
    }

    /// The log as text; `prints` keeps the game's own output too.
    fn render(&self, prints: bool) -> String {
        let mut out = Vec::new();
        for e in &self.entries {
            match e {
                Entry::Print(p) if prints => out.push(p.clone()),
                Entry::Print(_) => {}
                Entry::Issue { text, count, .. } if *count > 1 => {
                    out.push(format!("{text}\n   (repeated {count} times)"));
                }
                Entry::Issue { text, .. } => out.push(text.clone()),
            }
        }
        kc_tools::clip(&out.join("\n"), MAX_OUTPUT)
    }

    fn summary(&self) -> String {
        let part = |(n, d): (usize, usize), what: &str| match (n, d) {
            (0, _) => format!("no {what}s"),
            (1, _) => format!("1 {what}"),
            (n, d) if n == d => format!("{n} {what}s"),
            (n, d) => format!("{n} {what}s ({d} distinct)"),
        };
        format!(
            "{}, {}",
            part(self.counts(true), "error"),
            part(self.counts(false), "warning")
        )
    }
}

/// Godot's banner, the import's progress lines and the movie maker's report.
fn noise(line: &str) -> bool {
    let t = line.trim();
    t.is_empty()
        || t.starts_with("Godot Engine v")
        || (t.starts_with('[') && (t.contains("% ]") || t.contains("DONE ]")))
        || t.starts_with("Movie Maker mode enabled")
        || t.starts_with("Done recording movie")
        || t.contains(" frames at ") && t.contains("FPS")
        || t.starts_with("CPU render time")
        || t.starts_with("GPU render time")
        || t.starts_with("Encoding time")
        || t.chars().all(|c| c == '-')
}

fn timeout(args: &Value, default: u64) -> u64 {
    args["timeout_s"].as_u64().unwrap_or(default).clamp(5, 1800)
}

/// The scene (or `--script`) arguments for a run.
fn target(root: &Path, project: &Path, args: &Value) -> Result<Vec<String>, String> {
    match (args["scene"].as_str(), args["script"].as_str()) {
        (Some(_), Some(_)) => Err("give `scene` or `script`, not both".into()),
        (Some(s), None) => Ok(vec![res_path(root, project, s)?]),
        (None, Some(s)) => Ok(vec!["--script".into(), res_path(root, project, s)?]),
        (None, None) => Ok(Vec::new()),
    }
}

fn user_args(args: &Value) -> Vec<String> {
    let extra: Vec<String> = args["args"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    if extra.is_empty() {
        extra
    } else {
        std::iter::once("--".to_owned()).chain(extra).collect()
    }
}

struct Check {
    exe: Arc<PathBuf>,
}

impl Tool for Check {
    fn name(&self) -> &str {
        "godot_check"
    }
    fn description(&self) -> &str {
        "Parse a Godot project's GDScript files without running them (imports the project first if it \
         changed). Reports each parse error with its file and line. Fast; use it after every script edit."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "project": {"type": "string", "description": "Folder with project.godot (default: the working folder)."},
            "scripts": {"type": "array", "items": {"type": "string"}, "description": "Only these .gd files (default: all)."}
        }})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let project = project_dir(&ctx.root, args)?;
        let scripts: Vec<String> = match args["scripts"].as_array() {
            Some(list) => list
                .iter()
                .filter_map(Value::as_str)
                .map(|s| res_path(&ctx.root, &project, s))
                .collect::<Result<_, _>>()?,
            None => {
                let mut all = Vec::new();
                files(&project, &mut all);
                all.into_iter()
                    .filter(|p| p.extension().is_some_and(|e| e == "gd"))
                    .map(|p| res_path(&ctx.root, &project, &p.to_string_lossy()))
                    .collect::<Result<_, _>>()?
            }
        };
        if scripts.is_empty() {
            return Ok("No .gd scripts in the project.".into());
        }
        let skipped = scripts.len().saturating_sub(MAX_SCRIPTS);
        let mut text = import(&self.exe, &project)?;
        // Checking one script compiles what it uses, so an error can show up under several scripts: the log
        // folds the repeats.
        let mut log = Log::default();
        let mut failed = Vec::new();
        let results: Vec<(String, Result<Captured, String>)> = std::thread::scope(|s| {
            scripts
                .iter()
                .take(MAX_SCRIPTS)
                .collect::<Vec<_>>()
                .chunks(4)
                .flat_map(|chunk| {
                    let handles: Vec<_> = chunk
                        .iter()
                        .map(|script| {
                            let a = vec![
                                "--headless".into(),
                                "--check-only".into(),
                                "--script".into(),
                                (*script).clone(),
                            ];
                            let (exe, project) = (&self.exe, &project);
                            s.spawn(move || godot(exe, project, &a, 60))
                        })
                        .collect();
                    chunk
                        .iter()
                        .zip(handles)
                        .map(|(script, h)| {
                            let r = h.join().unwrap_or_else(|_| Err("check panicked".into()));
                            ((*script).clone(), r)
                        })
                        .collect::<Vec<_>>()
                })
                .collect()
        });
        for (script, r) in results {
            let done = r?;
            let ok = done.status.is_some_and(|s| s.success());
            if !ok {
                failed.push(script);
            }
            log.add(&done.output);
        }
        let checked = scripts.len() - skipped;
        if failed.is_empty() && log.counts(true).1 == 0 {
            text.push_str(&format!("All {checked} scripts parse."));
        } else {
            text.push_str(&format!(
                "{} of {checked} scripts failed: {}\n{}",
                failed.len(),
                failed.join(", "),
                log.render(false)
            ));
        }
        if skipped > 0 {
            text.push_str(&format!(
                "\n({skipped} more not checked; name them in `scripts`)"
            ));
        }
        Ok(text)
    }
}

struct Run {
    exe: Arc<PathBuf>,
}

impl Tool for Run {
    fn name(&self) -> &str {
        "godot_run"
    }
    fn description(&self) -> &str {
        "Run a Godot project headless (no window, no rendering) and report what it printed and every error \
         and warning, repeated ones folded. Runs the main scene for `frames` frames, or `scene`, or `script` \
         (a script extending SceneTree, e.g. a test that instantiates a scene, drives it with \
         Input.action_press, prints results and quits by returning true from _process; it runs until it \
         quits). Each frame is 1/60 s of game time with one physics step, so runs are repeatable and fast; \
         after moving a body by hand, await physics_frame twice before expecting Area2D overlap signals. \
         Exit code is 0 unless the game calls quit(code)."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "project": {"type": "string", "description": "Folder with project.godot (default: the working folder)."},
            "scene": {"type": "string", "description": "A .tscn to run instead of the main scene."},
            "script": {"type": "string", "description": "A SceneTree script to run instead of a scene."},
            "frames": {"type": "integer", "description": "Quit after this many frames (default 300 for a scene, none for a script)."},
            "args": {"type": "array", "items": {"type": "string"}, "description": "For OS.get_cmdline_user_args()."},
            "timeout_s": {"type": "integer", "description": "default 120"}
        }})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let project = project_dir(&ctx.root, args)?;
        // Without a fixed rate a headless frame takes no time and physics falls behind the frames.
        let mut a = vec!["--headless".to_owned(), "--fixed-fps".into(), "60".into()];
        a.extend(target(&ctx.root, &project, args)?);
        // A script decides when it's done; a scene runs for a number of frames.
        let frames = match args["frames"].as_u64() {
            Some(n) => Some(n.clamp(1, 1_000_000)),
            None if args["script"].is_string() => None,
            None => Some(300),
        };
        if let Some(n) = frames {
            a.extend(["--quit-after".into(), n.to_string()]);
        }
        a.extend(user_args(args));
        let mut text = import(&self.exe, &project)?;
        let t = timeout(args, 120);
        let done = godot(&self.exe, &project, &a, t)?;
        let log = Log::parse(&done.output);
        let body = log.render(true);
        if !body.is_empty() {
            text.push_str(&body);
            text.push('\n');
        }
        let span = frames.map_or("until it quit".into(), |n| format!("up to {n} frames"));
        text.push_str(&format!(
            "[{}; {span}; {}]",
            ending(&done, t),
            log.summary()
        ));
        Ok(text)
    }
}

struct Capture {
    exe: Arc<PathBuf>,
    vision: Option<Arc<Vision>>,
}

impl Tool for Capture {
    fn name(&self) -> &str {
        "godot_capture"
    }
    fn description(&self) -> &str {
        "Run a Godot project with rendering for a number of frames and save the last frame as a PNG (Godot's \
         movie maker; a window opens off-screen for a few seconds). With `question`, a vision model checks \
         the frame. Also reports errors like godot_run."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "project": {"type": "string", "description": "Folder with project.godot (default: the working folder)."},
            "scene": {"type": "string", "description": "A .tscn to run instead of the main scene."},
            "frames": {"type": "integer", "description": "Frames to run at 30 fps before the capture (default 30)."},
            "output": {"type": "string", "description": "PNG to write (default: .godot/kc-capture.png in the project)."},
            "question": {"type": "string", "description": "What to ask the vision model about the frame."},
            "timeout_s": {"type": "integer", "description": "default 120"}
        }})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let project = project_dir(&ctx.root, args)?;
        if args["script"].is_string() {
            return Err("godot_capture runs a scene, not a script".into());
        }
        let frames = args["frames"].as_u64().unwrap_or(30).clamp(1, 10_000);
        let output = match args["output"].as_str() {
            Some(o) => resolve(&ctx.root, o),
            None => project.join(".godot").join("kc-capture.png"),
        };
        let mut text = import(&self.exe, &project)?;
        let tmp = std::env::temp_dir().join(format!(
            "kc-godot-movie-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&tmp).map_err(|e| format!("creating {}: {e}", tmp.display()))?;
        let mut a = target(&ctx.root, &project, args)?;
        a.extend([
            "--position".into(),
            "-10000,-10000".into(),
            "--fixed-fps".into(),
            "30".into(),
            "--write-movie".into(),
            tmp.join("frame.png").to_string_lossy().into_owned(),
            "--quit-after".into(),
            frames.to_string(),
        ]);
        let t = timeout(args, 120);
        let done = godot(&self.exe, &project, &a, t);
        let last = std::fs::read_dir(&tmp).ok().and_then(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|e| e == "png"))
                .max()
        });
        let saved = last.map(|f| {
            if let Some(dir) = output.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            std::fs::copy(&f, &output)
        });
        let _ = std::fs::remove_dir_all(&tmp);
        let done = done?;
        let log = Log::parse(&done.output);
        let body = log.render(true);
        if !body.is_empty() {
            text.push_str(&body);
            text.push('\n');
        }
        let end = format!("[{}; {}]", ending(&done, t), log.summary());
        match saved {
            Some(Ok(_)) => text.push_str(&format!("Saved frame to {} {end}", output.display())),
            Some(Err(e)) => return Err(format!("{text}saving {}: {e} {end}", output.display())),
            None => return Err(format!("{text}no frame was written {end}")),
        }
        if let Some(q) = args["question"].as_str() {
            let vision = self.vision.as_deref().ok_or(NO_VISION)?;
            let what = format!("a frame of the Godot project {}", project.display());
            text.push_str("\n\n");
            text.push_str(&ask(vision, &output, &what, q, ctx)?);
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "Godot Engine v4.7.2.stable.official.ed1daf0bf - https://godotengine.org\n\nready\n\
SCRIPT ERROR: Invalid call. Nonexistent function 'foo' in base 'Nil'.\n   at: _process (res://main.gd:10)\n   GDScript backtrace (most recent call first):\n       [0] _process (res://main.gd:10)\n\
SCRIPT ERROR: Invalid call. Nonexistent function 'foo' in base 'Nil'.\n   at: _process (res://main.gd:10)\n   GDScript backtrace (most recent call first):\n       [0] _process (res://main.gd:10)\n\
score 3\nWARNING: ObjectDB instances leaked at exit (run with --verbose for details).\n     at: cleanup (core/object/object.cpp:2600)\n";

    #[test]
    fn repeated_errors_fold_and_prints_stay() {
        let log = Log::parse(RUN);
        assert_eq!(log.counts(true), (2, 1));
        assert_eq!(log.counts(false), (1, 1));
        assert_eq!(log.summary(), "2 errors (1 distinct), 1 warning");
        let text = log.render(true);
        assert!(
            text.starts_with("ready\nSCRIPT ERROR: Invalid call."),
            "{text}"
        );
        assert!(
            text.contains("(repeated 2 times)\nscore 3\nWARNING:"),
            "{text}"
        );
        assert!(!text.contains("Godot Engine"), "{text}");
        assert!(!log.render(false).contains("score 3"));
    }

    #[test]
    fn import_progress_is_noise() {
        let out = "[   0% ] loading_editor_layout | Started Loading editor (5 steps)\n[ DONE ] loading_editor_layout\n";
        assert_eq!(Log::parse(out).render(true), "");
    }

    #[test]
    fn paths_become_res_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = kc_tools::normalize(dir.path());
        let project = root.join("game");
        std::fs::create_dir_all(project.join("scenes")).unwrap();
        std::fs::write(project.join("project.godot"), "config_version=5\n").unwrap();
        std::fs::write(project.join("scenes").join("main.tscn"), "").unwrap();
        assert_eq!(
            project_dir(&root, &json!({"project": "game/project.godot"})).unwrap(),
            project
        );
        assert!(project_dir(&root, &json!({})).is_err());
        let res = |p: &str| res_path(&root, &project, p);
        assert_eq!(res("scenes/main.tscn").unwrap(), "res://scenes/main.tscn");
        assert_eq!(
            res("game/scenes/main.tscn").unwrap(),
            "res://scenes/main.tscn"
        );
        assert_eq!(res("res://x.gd").unwrap(), "res://x.gd");
        assert!(res("../elsewhere.gd").is_err());
    }
}
