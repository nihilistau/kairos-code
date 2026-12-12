//! The agent's tools: read, write, edit, glob, grep, shell, fetch, a todo list, and git and GitHub in a
//! repository.
//!
//! Tools are synchronous (the agent loop runs them on a blocking thread) and return text for the model.
//! Errors are text too: a failed tool call is information for the model, not a crash.

mod fetch;
mod fs;
pub mod git;
pub mod github;
pub mod jobs;
mod search;
mod shell;
mod todo;

pub use shell::{Captured, ShellKind, kill_tree, run_captured};

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a tool does, for the permission policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Reads files (subject: a path).
    Read,
    /// Writes files (subject: a path).
    Write,
    /// Runs a command (subject: the command line).
    Exec,
    /// Fetches a URL (subject: the URL's host).
    Fetch,
    /// Touches only the agent's own state.
    Internal,
    /// A tool from an MCP server: anything the server does, so it asks unless a rule allows it.
    Mcp,
    /// Looks at an app on the desktop (subject: the app, e.g. `notepad`; none for the whole screen).
    Observe,
    /// Acts on an app on the desktop: clicks, keys, launching (subject: the app).
    Operate,
}

pub struct Ctx {
    /// The project root; relative paths resolve against it and commands run in it.
    pub root: PathBuf,
    pub shell: ShellKind,
    pub default_timeout: Duration,
    pub todos: Arc<Mutex<Vec<todo::Item>>>,
    /// What a tool asked another model for (`image_look`, `desktop_look`, a render's `question`).
    pub side: Arc<SideUsage>,
    /// Background commands this agent started (`shell` with `background`), stopped when it goes away.
    pub jobs: Arc<jobs::Jobs>,
}

/// Requests a tool made to a model of its own, which the agent's own request accounting never sees:
/// the vision model behind `desktop_look`, `blender_render` / `godot_capture`'s `question` and
/// `image_look`. A tool reports what its request cost; the agent folds it into the run's totals.
#[derive(Debug, Default)]
pub struct SideUsage(Mutex<SideSpend>);

/// What side requests used since the agent last took the count.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct SideSpend {
    pub requests: u32,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// Dollars, where the backend reports a price.
    pub cost: f64,
}

impl SideUsage {
    /// One request of `prompt` and `completion` tokens, costing `cost` dollars (0 when the backend
    /// doesn't report a price).
    pub fn record(&self, prompt: u64, completion: u64, cost: f64) {
        let mut s = self.0.lock().expect("side usage lock");
        s.requests += 1;
        s.prompt_tokens += prompt;
        s.completion_tokens += completion;
        s.cost += cost;
    }

    /// What was recorded since the last `take`, leaving the count at zero, so each request is counted once.
    pub fn take(&self) -> SideSpend {
        std::mem::take(&mut *self.0.lock().expect("side usage lock"))
    }
}

impl Ctx {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            shell: ShellKind::default_for_os(),
            default_timeout: Duration::from_secs(120),
            todos: Arc::default(),
            side: Arc::default(),
            jobs: Arc::default(),
        }
    }

    /// `p` resolved against the root, with `.` and `..` folded (no filesystem access).
    pub fn resolve(&self, p: &str) -> PathBuf {
        normalize(&self.root.join(p))
    }
}

/// Folds `.` and `..` without touching the disk.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

pub type ToolResult = Result<String, String>;

pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    /// JSON schema of the arguments.
    fn schema(&self) -> Value;
    fn access(&self) -> Access;
    /// The path, command or host the permission policy checks, if any.
    fn subject(&self, args: &Value) -> Option<String> {
        match self.access() {
            Access::Read | Access::Write => {
                args.get("path").and_then(Value::as_str).map(str::to_owned)
            }
            Access::Exec => args
                .get("command")
                .and_then(Value::as_str)
                .map(str::to_owned),
            Access::Fetch => {
                let url = args.get("url").and_then(Value::as_str)?;
                fetch::url_host(url)
            }
            Access::Internal | Access::Mcp | Access::Observe | Access::Operate => None,
        }
    }
    /// Whether this call only reads, so it runs without asking even though the tool can change things
    /// (`git status` against `git commit`).
    fn read_only(&self, _args: &Value) -> bool {
        false
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult;
}

/// All built-in tools.
pub fn builtin() -> Vec<Box<dyn Tool>> {
    vec![
        Box::new(fs::Read),
        Box::new(fs::Write),
        Box::new(fs::Edit),
        Box::new(search::Glob),
        Box::new(search::Grep),
        Box::new(shell::Shell),
        Box::new(jobs::JobTool),
        Box::new(fetch::Fetch),
        Box::new(todo::Todo),
    ]
}

/// The built-in tools for a project in `root`: [`builtin`], plus `git` when `root` is in a git repository
/// and `github` when its `origin` is on GitHub. Outside a repository the tool list (and so the prompt
/// prefix) is what it was before.
pub fn builtin_for(root: &Path) -> Vec<Box<dyn Tool>> {
    let mut tools = builtin();
    if git::repo_root(root).is_some() {
        tools.push(Box::new(git::Git));
        let origin = git::run(
            root,
            &["remote", "get-url", "origin"],
            Duration::from_secs(10),
        );
        if origin.is_ok_and(|u| github::parse_remote(&u).is_some()) {
            tools.push(Box::new(github::GitHub));
        }
    }
    tools
}

pub(crate) fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string argument {key:?}"))
}

pub(crate) fn arg_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key)
        .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
}

/// Keeps the head and tail of long output so the model sees how it started and ended.
pub fn clip(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let head = floor(s, max * 2 / 3);
    let tail_start = ceil(s, s.len() - (max - head.len()));
    format!(
        "{head}\n... [{} characters cut] ...\n{}",
        tail_start - head.len(),
        &s[tail_start..]
    )
}

fn floor(s: &str, i: usize) -> &str {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    &s[..i]
}

fn ceil(s: &str, i: usize) -> usize {
    let mut i = i.min(s.len());
    while !s.is_char_boundary(i) {
        i += 1;
    }
    i
}
