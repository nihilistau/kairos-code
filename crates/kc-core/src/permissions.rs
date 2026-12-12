//! Deciding whether a tool call may run.

use globset::GlobBuilder;
use kc_config::settings::{Mode, Rule, Settings};
use kc_tools::{Access, Tool};
use serde::Serialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Allow,
    Ask,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Decision {
    pub verdict: Verdict,
    pub reason: String,
}

impl Decision {
    pub fn new(verdict: Verdict, reason: impl Into<String>) -> Self {
        Self {
            verdict,
            reason: reason.into(),
        }
    }
}

#[derive(Clone)]
pub struct Policy {
    pub settings: Settings,
    pub root: PathBuf,
    /// `--yolo`: lets mode `bypass` take effect.
    pub bypass_allowed: bool,
}

/// Rule names a tool answers to. `Read` covers every reading tool and `Edit` every writing one.
fn rule_names(tool: &str) -> Vec<String> {
    let fixed: &[&str] = match tool {
        "read" => &["Read"],
        "glob" => &["Read", "Glob"],
        "grep" => &["Read", "Grep"],
        "write" => &["Edit", "Write"],
        "edit" => &["Edit"],
        "shell" => &["Shell"],
        // The git tool's subject is a `git ...` command line, so `Shell(git push:*)` rules cover it too.
        "git" => &["Shell", "Git"],
        "github" => &["GitHub"],
        "fetch" => &["Fetch"],
        "todo" => &["Todo"],
        "job" => &["Job"],
        "skill" => &["Skill"],
        "memory" => &["Memory"],
        "notes" => &["Notes"],
        // `Screen(app)` lets the agent look at an app; `Desktop(app)` lets it act on it, and look too.
        "desktop_windows" | "desktop_tree" | "desktop_look" => &["Screen", "Desktop"],
        "desktop_act" | "desktop_launch" => &["Desktop"],
        // They run the agent's code inside the app, so a bare `Blender` / `Godot` allows them all.
        "blender_run" | "blender_render" => &["Blender"],
        "godot_check" | "godot_run" | "godot_capture" => &["Godot"],
        "image_look" => &["Read"],
        _ => &[],
    };
    let mut names: Vec<String> = fixed.iter().map(|s| (*s).to_owned()).collect();
    // MCP tools are `mcp__<server>__<tool>`: a rule names one tool, or the whole server as `mcp__<server>`.
    if let Some(rest) = tool.strip_prefix("mcp__") {
        names.push(tool.to_owned());
        if let Some((server, _)) = rest.split_once("__") {
            names.push(format!("mcp__{server}"));
        }
    }
    names
}

impl Policy {
    pub fn mode(&self) -> Mode {
        match self.settings.mode {
            Mode::Bypass if !self.bypass_allowed => Mode::Default,
            m => m,
        }
    }

    pub fn check(&self, tool: &dyn Tool, args: &Value) -> Decision {
        let access = tool.access();
        let mode = self.mode();
        let reads_only = tool.read_only(args);
        if mode == Mode::Plan
            && !reads_only
            && matches!(access, Access::Write | Access::Exec | Access::Operate)
        {
            return Decision::new(Verdict::Deny, "plan mode is read-only");
        }
        let names = rule_names(tool.name());
        let subject = tool.subject(args);
        let parts: Vec<String> = match (access, &subject) {
            (Access::Exec, Some(cmd)) => split_command(cmd),
            _ => Vec::new(),
        };
        let applies = |r: &Rule, all_parts: bool| -> bool {
            if !names.iter().any(|n| n.eq_ignore_ascii_case(&r.tool)) {
                return false;
            }
            let Some(pat) = &r.pattern else { return true };
            match (access, &subject) {
                (Access::Exec, Some(_)) => {
                    if all_parts {
                        !parts.is_empty() && parts.iter().all(|p| command_matches(pat, p))
                    } else {
                        parts.iter().any(|p| command_matches(pat, p))
                    }
                }
                (Access::Read | Access::Write, Some(p)) => self.path_matches(pat, &self.abs(p)),
                (Access::Fetch, Some(host)) => domain_matches(pat, host),
                (Access::Observe | Access::Operate, Some(app)) => app_matches(pat, app),
                // The whole screen (or the window list) shows every app: only `Screen(*)` covers it.
                (Access::Observe, None) => pat == "*",
                _ => false,
            }
        };
        // Browsers and terminals are read-only unless a rule names the app itself: `Desktop(*)` or a
        // bare `Desktop` doesn't hand over a browser that is signed in to everything.
        let read_only = match (access, &subject) {
            (Access::Operate, Some(app)) => read_only_app(app),
            _ => false,
        };
        let names_app = |r: &Rule| -> bool {
            !read_only
                || r.pattern
                    .as_deref()
                    .zip(subject.as_deref())
                    .is_some_and(|(p, a)| p.eq_ignore_ascii_case(a))
        };
        if let Some(r) = self.settings.deny.iter().find(|r| applies(r, false)) {
            return Decision::new(Verdict::Deny, format!("denied by {r} ({})", r.source));
        }
        if let Some(r) = self.settings.ask.iter().find(|r| applies(r, false)) {
            return Decision::new(Verdict::Ask, format!("{r} needs approval ({})", r.source));
        }
        if access == Access::Exec && parts.len() > 1 {
            // Every part of a compound command needs its own allow rule, except a filter that only trims
            // output (`| Select-Object -Last 40`).
            let needed: Vec<&String> = parts.iter().filter(|p| !output_filter(p)).collect();
            let rules: Vec<&Rule> = needed
                .iter()
                .filter_map(|part| {
                    self.settings.allow.iter().find(|r| {
                        names.iter().any(|n| n.eq_ignore_ascii_case(&r.tool))
                            && r.pattern
                                .as_deref()
                                .is_none_or(|pat| command_matches(pat, part))
                    })
                })
                .collect();
            if !needed.is_empty() && rules.len() == needed.len() {
                let list = rules
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                return Decision::new(Verdict::Allow, format!("allowed by {list}"));
            }
        } else if let Some(r) = self
            .settings
            .allow
            .iter()
            .find(|r| applies(r, true) && names_app(r))
        {
            return Decision::new(Verdict::Allow, format!("allowed by {r} ({})", r.source));
        }
        if mode == Mode::Bypass {
            return Decision::new(Verdict::Allow, "bypass mode");
        }
        if reads_only {
            return Decision::new(Verdict::Allow, "only reads");
        }
        let inside = subject
            .as_deref()
            .is_some_and(|p| self.abs(p).starts_with(&self.root));
        match access {
            Access::Internal => Decision::new(Verdict::Allow, "internal tool"),
            Access::Read if inside => Decision::new(Verdict::Allow, "read inside the project"),
            Access::Read => Decision::new(Verdict::Ask, "read outside the project"),
            Access::Write if inside && mode == Mode::AcceptEdits => {
                Decision::new(Verdict::Allow, "accept-edits: edit inside the project")
            }
            Access::Write if inside => {
                Decision::new(Verdict::Ask, "edits need approval in default mode")
            }
            Access::Write => Decision::new(Verdict::Ask, "edit outside the project"),
            Access::Exec => Decision::new(
                Verdict::Ask,
                "commands need approval unless a rule allows them",
            ),
            Access::Fetch if mode == Mode::Plan => {
                Decision::new(Verdict::Allow, "plan mode allows fetches")
            }
            Access::Fetch => Decision::new(
                Verdict::Ask,
                "fetches need approval unless a rule allows them",
            ),
            Access::Mcp => Decision::new(
                Verdict::Ask,
                "MCP tools need approval unless a rule allows them",
            ),
            Access::Observe => Decision::new(
                Verdict::Ask,
                "looking at an app needs approval unless a rule allows it",
            ),
            Access::Operate if read_only => Decision::new(
                Verdict::Deny,
                format!(
                    "browsers and terminals are read-only unless a rule names the app: Desktop({})",
                    subject.as_deref().unwrap_or_default()
                ),
            ),
            Access::Operate => Decision::new(
                Verdict::Ask,
                "acting on an app needs approval unless a rule allows it",
            ),
        }
    }

    fn abs(&self, p: &str) -> PathBuf {
        let p = expand_home(p);
        kc_tools::normalize(&self.root.join(p))
    }

    fn path_matches(&self, pattern: &str, path: &Path) -> bool {
        let pat = expand_home(pattern);
        let full = if Path::new(&pat).is_absolute() {
            pat
        } else {
            slash(&kc_tools::normalize(&self.root.join(&pat)))
        };
        GlobBuilder::new(&full)
            .literal_separator(true)
            .case_insensitive(cfg!(windows))
            .build()
            .is_ok_and(|g| g.compile_matcher().is_match(slash(path)))
    }
}

fn slash(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn expand_home(p: &str) -> String {
    match p.strip_prefix("~/") {
        Some(rest) => match std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            Some(h) => format!("{}/{rest}", Path::new(&h).display()).replace('\\', "/"),
            None => p.to_owned(),
        },
        None => p.to_owned(),
    }
}

/// `prefix:*` matches the prefix as whole words; anything else must match exactly (whitespace collapsed).
fn command_matches(pattern: &str, command: &str) -> bool {
    let words = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let cmd = words(command);
    // `cargo:*` is the documented form; `cargo *` is what people (and models) write, so it means the same.
    match pattern
        .strip_suffix(":*")
        .or_else(|| pattern.strip_suffix(" *"))
    {
        Some(prefix) => {
            let prefix = words(prefix);
            cmd == prefix || cmd.starts_with(&format!("{prefix} "))
        }
        None => cmd == words(pattern),
    }
}

/// A pipeline stage that can only shorten what flows through it, so it needs no rule of its own:
/// `Select-Object -First/-Last/-Skip N`, `Out-String`, `head`/`tail` with a count, `wc`. Anything with a
/// script block, a redirection or other arguments is not one (PowerShell runs script blocks given to
/// `Sort-Object` or a calculated property, and `sort -o` writes a file).
fn output_filter(part: &str) -> bool {
    if part.contains(['{', '}', '>', '<', '$', '(', '`']) {
        return false;
    }
    let words: Vec<String> = part.split_whitespace().map(str::to_lowercase).collect();
    let Some((cmd, args)) = words.split_first() else {
        return false;
    };
    let number = |s: &String| s.trim_start_matches('-').parse::<u64>().is_ok();
    match cmd.as_str() {
        "select-object" | "select" => {
            !args.is_empty()
                && args.chunks(2).all(|c| {
                    c.len() == 2
                        && matches!(c[0].as_str(), "-first" | "-last" | "-skip")
                        && number(&c[1])
                })
        }
        "out-string" => args.is_empty(),
        "head" | "tail" => match args {
            [] => true,
            [n] => number(n),
            [flag, n] => flag == "-n" && number(n),
            _ => false,
        },
        "wc" => args
            .iter()
            .all(|a| matches!(a.as_str(), "-l" | "-w" | "-c")),
        _ => false,
    }
}

/// Domain matching for fetch rules: `Fetch(docs.rs)` matches docs.rs and its subdomains.
fn domain_matches(pattern: &str, host: &str) -> bool {
    let pat = pattern.to_lowercase();
    let host = host.to_lowercase();
    host == pat || host.ends_with(&format!(".{pat}"))
}

/// App rules are globs over the app's name (its program's file name without `.exe`), any case.
fn app_matches(pattern: &str, app: &str) -> bool {
    GlobBuilder::new(pattern)
        .case_insensitive(true)
        .build()
        .is_ok_and(|g| g.compile_matcher().is_match(app))
}

/// Apps the agent may look at but not drive unless a rule names them: browsers and terminals.
pub fn read_only_app(app: &str) -> bool {
    const APPS: &[&str] = &[
        "chrome",
        "msedge",
        "firefox",
        "brave",
        "opera",
        "vivaldi",
        "arc",
        "iexplore",
        "windowsterminal",
        "wt",
        "openconsole",
        "conhost",
        "cmd",
        "powershell",
        "pwsh",
        "mintty",
        "alacritty",
        "wezterm-gui",
        "putty",
        "bash",
        "wsl",
    ];
    APPS.iter().any(|a| a.eq_ignore_ascii_case(app))
}

/// Splits a command line on `&&`, `||`, `;`, `|` and newlines outside quotes, so an allow rule for
/// `cargo test:*` doesn't also allow `cargo test && rm -rf ~`.
pub fn split_command(line: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
                cur.push(c);
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                cur.push(c);
            }
            // `2>&1`, `>&2`: a redirection, not a new command.
            None if c == '&' && i > 0 && chars[i - 1] == '>' => cur.push(c),
            None if c == ';' || c == '\n' || c == '|' || c == '&' => {
                if (c == '|' || c == '&') && chars.get(i + 1) == Some(&c) {
                    i += 1;
                } else if c == '&' {
                    // A lone & (background in bash, call operator in PowerShell) still starts a new command.
                }
                parts.push(std::mem::take(&mut cur));
            }
            None => cur.push(c),
        }
        i += 1;
    }
    parts.push(cur);
    parts
        .into_iter()
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect()
}

/// A rule that would allow this call, to suggest when a headless run refuses.
pub fn suggest_rule(tool: &dyn Tool, args: &Value) -> Option<String> {
    let name = rule_names(tool.name()).into_iter().next()?;
    match tool.access() {
        Access::Exec => {
            // A tool that runs code without a command line (Blender, Godot) has one rule for all of it.
            let Some(cmd) = tool.subject(args) else {
                return Some(name);
            };
            let first = split_command(&cmd).into_iter().next()?;
            let mut w = first.split_whitespace();
            let prefix = match (w.next(), w.next()) {
                (Some(a), Some(b)) => format!("{a} {b}"),
                (Some(a), None) => a.to_owned(),
                _ => return None,
            };
            Some(format!("{name}({prefix}:*)"))
        }
        Access::Read | Access::Write => Some(format!("{name}({})", tool.subject(args)?)),
        Access::Fetch => Some(format!("{name}({})", tool.subject(args)?)),
        Access::Mcp => Some(name),
        Access::Observe => Some(match tool.subject(args) {
            Some(app) => format!("Screen({app})"),
            None => "Screen(*)".into(),
        }),
        Access::Operate => Some(format!("Desktop({})", tool.subject(args)?)),
        Access::Internal => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kc_config::settings::Source;
    use serde_json::json;

    fn tool(name: &str) -> Box<dyn Tool> {
        let repo: [Box<dyn Tool>; 2] = [
            Box::new(kc_tools::git::Git),
            Box::new(kc_tools::github::GitHub),
        ];
        kc_tools::builtin()
            .into_iter()
            .chain(repo)
            .find(|t| t.name() == name)
            .unwrap()
    }

    fn policy(mode: Mode, allow: &[&str], ask: &[&str], deny: &[&str]) -> Policy {
        let mut s = Settings::default();
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        s.add_flags(Some(mode), &v(allow), &v(ask), &v(deny))
            .unwrap();
        let root = if cfg!(windows) {
            PathBuf::from("C:\\proj")
        } else {
            PathBuf::from("/proj")
        };
        Policy {
            settings: s,
            root,
            bypass_allowed: false,
        }
    }

    fn v(p: &Policy, t: &str, args: Value) -> Verdict {
        p.check(tool(t).as_ref(), &args).verdict
    }

    struct FakeMcp(&'static str);

    impl Tool for FakeMcp {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            ""
        }
        fn schema(&self) -> Value {
            json!({"type": "object"})
        }
        fn access(&self) -> Access {
            Access::Mcp
        }
        fn run(&self, _: &Value, _: &kc_tools::Ctx) -> kc_tools::ToolResult {
            Ok(String::new())
        }
    }

    #[test]
    fn mcp_tools_ask_unless_a_rule_names_the_tool_or_server() {
        let get = FakeMcp("mcp__blender__get_scene");
        let run = FakeMcp("mcp__blender__run_code");
        let other = FakeMcp("mcp__godot__run");
        let check = |p: &Policy, t: &FakeMcp| p.check(t, &json!({})).verdict;
        let p = policy(Mode::AcceptEdits, &[], &[], &[]);
        assert_eq!(check(&p, &get), Verdict::Ask);
        let p = policy(
            Mode::Default,
            &["mcp__blender"],
            &[],
            &["mcp__blender__run_code"],
        );
        assert_eq!(check(&p, &get), Verdict::Allow);
        assert_eq!(check(&p, &run), Verdict::Deny);
        assert_eq!(check(&p, &other), Verdict::Ask);
        let p = policy(Mode::Default, &["mcp__godot__run"], &[], &[]);
        assert_eq!(check(&p, &other), Verdict::Allow);
        assert_eq!(check(&p, &get), Verdict::Ask);
        assert_eq!(
            suggest_rule(&get, &json!({})).as_deref(),
            Some("mcp__blender__get_scene")
        );
    }

    /// A desktop tool whose subject is the `app` argument.
    struct FakeDesktop(&'static str, Access);
    impl Tool for FakeDesktop {
        fn name(&self) -> &str {
            self.0
        }
        fn description(&self) -> &str {
            ""
        }
        fn schema(&self) -> Value {
            json!({})
        }
        fn access(&self) -> Access {
            self.1
        }
        fn subject(&self, args: &Value) -> Option<String> {
            args["app"].as_str().map(str::to_owned)
        }
        fn run(&self, _: &Value, _: &kc_tools::Ctx) -> kc_tools::ToolResult {
            Ok(String::new())
        }
    }

    #[test]
    fn desktop_rules_are_per_app_and_browsers_stay_read_only() {
        let tree = FakeDesktop("desktop_tree", Access::Observe);
        let act = FakeDesktop("desktop_act", Access::Operate);
        let check = |p: &Policy, t: &FakeDesktop, app: Option<&str>| {
            let args = app.map_or(json!({}), |a| json!({"app": a}));
            p.check(t, &args).verdict
        };
        let p = policy(Mode::AcceptEdits, &[], &[], &[]);
        assert_eq!(check(&p, &tree, Some("notepad")), Verdict::Ask);
        assert_eq!(check(&p, &act, Some("notepad")), Verdict::Ask);
        assert_eq!(check(&p, &act, Some("chrome")), Verdict::Deny);

        let p = policy(
            Mode::Default,
            &["Desktop(Notepad)", "Screen(calc*)"],
            &[],
            &[],
        );
        assert_eq!(check(&p, &act, Some("notepad")), Verdict::Allow);
        assert_eq!(
            check(&p, &tree, Some("notepad")),
            Verdict::Allow,
            "Desktop covers looking"
        );
        assert_eq!(check(&p, &tree, Some("calculatorapp")), Verdict::Allow);
        assert_eq!(
            check(&p, &act, Some("calculatorapp")),
            Verdict::Ask,
            "Screen doesn't cover acting"
        );
        assert_eq!(
            check(&p, &tree, None),
            Verdict::Ask,
            "the whole screen needs Screen(*)"
        );

        // A blanket rule doesn't reach a browser or a terminal; naming it does.
        let p = policy(Mode::Default, &["Desktop", "Screen(*)"], &[], &[]);
        assert_eq!(check(&p, &act, Some("paint")), Verdict::Allow);
        assert_eq!(check(&p, &act, Some("pwsh")), Verdict::Deny);
        assert_eq!(check(&p, &tree, Some("pwsh")), Verdict::Allow);
        assert_eq!(check(&p, &tree, None), Verdict::Allow);
        let p = policy(Mode::Default, &["Desktop(msedge)"], &[], &[]);
        assert_eq!(check(&p, &act, Some("msedge")), Verdict::Allow);

        let p = policy(Mode::Plan, &["Desktop"], &[], &[]);
        assert_eq!(check(&p, &act, Some("paint")), Verdict::Deny);
        assert_eq!(
            suggest_rule(&act, &json!({"app": "paint"})).as_deref(),
            Some("Desktop(paint)")
        );
        assert_eq!(
            suggest_rule(&tree, &json!({})).as_deref(),
            Some("Screen(*)")
        );
    }

    #[test]
    fn app_runs_ask_until_a_bare_rule_allows_them() {
        let render = FakeDesktop("blender_render", Access::Exec);
        let run = FakeDesktop("godot_run", Access::Exec);
        let args = json!({});
        let p = policy(Mode::AcceptEdits, &[], &[], &[]);
        assert_eq!(p.check(&render, &args).verdict, Verdict::Ask);
        assert_eq!(suggest_rule(&render, &args).as_deref(), Some("Blender"));
        assert_eq!(suggest_rule(&run, &args).as_deref(), Some("Godot"));
        let p = policy(Mode::Default, &["Blender", "Shell"], &[], &[]);
        assert_eq!(p.check(&render, &args).verdict, Verdict::Allow);
        assert_eq!(p.check(&run, &args).verdict, Verdict::Ask);
        let p = policy(Mode::Default, &["Godot"], &[], &["Godot"]);
        assert_eq!(p.check(&run, &args).verdict, Verdict::Deny);
        let p = policy(Mode::Plan, &["Godot"], &[], &[]);
        assert_eq!(p.check(&run, &args).verdict, Verdict::Deny);
    }

    #[test]
    fn mode_defaults() {
        let p = policy(Mode::Default, &[], &[], &[]);
        assert_eq!(v(&p, "read", json!({"path": "src/a.rs"})), Verdict::Allow);
        assert_eq!(
            v(&p, "read", json!({"path": "../other/a.rs"})),
            Verdict::Ask
        );
        assert_eq!(v(&p, "edit", json!({"path": "src/a.rs"})), Verdict::Ask);
        assert_eq!(v(&p, "shell", json!({"command": "ls"})), Verdict::Ask);
        assert_eq!(v(&p, "todo", json!({"todos": []})), Verdict::Allow);

        let p = policy(Mode::AcceptEdits, &[], &[], &[]);
        assert_eq!(v(&p, "write", json!({"path": "src/a.rs"})), Verdict::Allow);
        assert_eq!(v(&p, "write", json!({"path": "../x"})), Verdict::Ask);

        let p = policy(Mode::Plan, &["Edit", "Shell"], &[], &[]);
        assert_eq!(v(&p, "edit", json!({"path": "a"})), Verdict::Deny);
        assert_eq!(v(&p, "shell", json!({"command": "ls"})), Verdict::Deny);
        assert_eq!(v(&p, "glob", json!({"pattern": "*"})), Verdict::Allow);
    }

    #[test]
    fn git_and_github_reads_run_without_asking() {
        let p = policy(Mode::Default, &[], &[], &["Shell(git push:*)"]);
        let git = |a: &str| v(&p, "git", json!({"args": a}));
        assert_eq!(git("status"), Verdict::Allow);
        assert_eq!(git("log --oneline -5"), Verdict::Allow);
        assert_eq!(git("commit -m x"), Verdict::Ask);
        assert_eq!(git("push origin main"), Verdict::Deny);
        assert_eq!(git("-c core.pager=x log"), Verdict::Ask);
        let allowed = policy(Mode::Default, &["Git(git commit:*)"], &[], &[]);
        assert_eq!(
            v(&allowed, "git", json!({"args": "commit", "message": "x"})),
            Verdict::Allow
        );
        let gh = |a: Value| v(&p, "github", a);
        assert_eq!(gh(json!({"op": "pr_view", "number": 1})), Verdict::Allow);
        assert_eq!(gh(json!({"op": "pr_create", "title": "x"})), Verdict::Ask);
        let merge = policy(
            Mode::Default,
            &["GitHub(pr_create)"],
            &[],
            &["GitHub(pr_merge:*)"],
        );
        assert_eq!(
            v(&merge, "github", json!({"op": "pr_create", "title": "x"})),
            Verdict::Allow
        );
        assert_eq!(
            v(&merge, "github", json!({"op": "pr_merge", "number": 2})),
            Verdict::Deny
        );
        // Plan mode reads the repository but changes nothing.
        let plan = policy(Mode::Plan, &[], &[], &[]);
        assert_eq!(v(&plan, "git", json!({"args": "diff"})), Verdict::Allow);
        assert_eq!(v(&plan, "git", json!({"args": "add ."})), Verdict::Deny);
        assert_eq!(v(&plan, "github", json!({"op": "pr_list"})), Verdict::Allow);
        assert_eq!(
            v(&plan, "github", json!({"op": "pr_comment", "number": 1})),
            Verdict::Deny
        );
    }

    #[test]
    fn bypass_needs_yolo() {
        let mut p = policy(Mode::Bypass, &[], &[], &[]);
        assert_eq!(v(&p, "shell", json!({"command": "ls"})), Verdict::Ask);
        p.bypass_allowed = true;
        assert_eq!(v(&p, "shell", json!({"command": "ls"})), Verdict::Allow);
    }

    #[test]
    fn command_rules_cover_every_part() {
        let p = policy(
            Mode::Default,
            &["Shell(cargo test:*)", "Shell(git status)"],
            &[],
            &["Shell(git push:*)"],
        );
        assert_eq!(
            v(&p, "shell", json!({"command": "cargo test -q"})),
            Verdict::Allow
        );
        assert_eq!(
            v(&p, "shell", json!({"command": "cargo testx"})),
            Verdict::Ask
        );
        // Trimming the output needs no rule of its own; running code in the pipeline does.
        let ok = |cmd: &str| v(&p, "shell", json!({"command": cmd}));
        assert_eq!(
            ok("cargo test -q 2>&1 | Select-Object -Last 40"),
            Verdict::Allow
        );
        assert_eq!(ok("cargo test | tail -n 30 | wc -l"), Verdict::Allow);
        assert_eq!(
            ok("cargo test | Select-Object @{n='x';e={Remove-Item a}}"),
            Verdict::Ask
        );
        assert_eq!(
            ok("cargo test | Sort-Object { Remove-Item a }"),
            Verdict::Ask
        );
        assert_eq!(ok("cargo test | tail -n 5 > out.txt"), Verdict::Ask);
        assert_eq!(ok("Select-Object -First 1"), Verdict::Ask);
        // `cargo *` is read as `cargo:*`.
        let star = policy(Mode::Default, &["Shell(cargo *)"], &[], &[]);
        assert_eq!(
            v(
                &star,
                "shell",
                json!({"command": "cargo clippy -- -D warnings"})
            ),
            Verdict::Allow
        );
        assert_eq!(
            v(&star, "shell", json!({"command": "cargo"})),
            Verdict::Allow
        );
        assert_eq!(
            v(&star, "shell", json!({"command": "cargox build"})),
            Verdict::Ask
        );
        assert_eq!(
            v(&p, "shell", json!({"command": "git  status"})),
            Verdict::Allow
        );
        assert_eq!(
            v(&p, "shell", json!({"command": "cargo test && rm -rf ~"})),
            Verdict::Ask
        );
        assert_eq!(
            v(&p, "shell", json!({"command": "cargo test; git status"})),
            Verdict::Allow
        );
        assert_eq!(
            v(
                &p,
                "shell",
                json!({"command": "git status && git push origin"})
            ),
            Verdict::Deny
        );
        assert_eq!(
            v(&p, "shell", json!({"command": "echo 'a && git push'"})),
            Verdict::Ask
        );
    }

    #[test]
    fn path_rules_and_precedence() {
        let p = policy(
            Mode::AcceptEdits,
            &["Read(../shared/**)"],
            &["Edit(Cargo.toml)"],
            &["Read(**/.env)", "Edit(secrets/**)"],
        );
        assert_eq!(
            v(&p, "read", json!({"path": "../shared/x/y.md"})),
            Verdict::Allow
        );
        assert_eq!(v(&p, "read", json!({"path": "app/.env"})), Verdict::Deny);
        assert_eq!(v(&p, "edit", json!({"path": "Cargo.toml"})), Verdict::Ask);
        assert_eq!(v(&p, "write", json!({"path": "secrets/k"})), Verdict::Deny);
        assert_eq!(
            v(&p, "grep", json!({"pattern": "x", "path": "../shared"})),
            Verdict::Ask
        );
        let d = p.check(tool("read").as_ref(), &json!({"path": "a/.env"}));
        assert!(
            d.reason.contains("Read(**/.env)") && d.reason.contains("command line"),
            "{}",
            d.reason
        );
        assert_eq!(p.settings.deny[0].source, Source::Flag);
    }

    #[test]
    fn splitting_and_suggestions() {
        assert_eq!(
            split_command("a && b || c; d | e\nf"),
            vec!["a", "b", "c", "d", "e", "f"]
        );
        assert_eq!(
            split_command("echo \"x;y\" && z"),
            vec!["echo \"x;y\"", "z"]
        );
        assert_eq!(
            split_command("cargo test 2>&1 | Select-Object -Last 5 & b"),
            vec!["cargo test 2>&1", "Select-Object -Last 5", "b"]
        );
        let s = suggest_rule(
            tool("shell").as_ref(),
            &json!({"command": "python -m pytest -q && echo ok"}),
        );
        assert_eq!(s.as_deref(), Some("Shell(python -m:*)"));
        let s = suggest_rule(
            tool("shell").as_ref(),
            &json!({"command": "cargo test --all"}),
        );
        assert_eq!(s.as_deref(), Some("Shell(cargo test:*)"));
    }

    #[test]
    fn fetch_permissions() {
        // Default mode: unmatched fetch asks.
        let p = policy(Mode::Default, &[], &[], &[]);
        assert_eq!(
            v(&p, "fetch", json!({"url": "https://docs.rs/std"})),
            Verdict::Ask
        );

        // Accept-edits mode: unmatched fetch still asks.
        let p = policy(Mode::AcceptEdits, &[], &[], &[]);
        assert_eq!(
            v(&p, "fetch", json!({"url": "https://docs.rs/std"})),
            Verdict::Ask
        );

        // Plan mode: fetches are allowed (read-only).
        let p = policy(Mode::Plan, &[], &[], &[]);
        assert_eq!(
            v(&p, "fetch", json!({"url": "https://docs.rs/std"})),
            Verdict::Allow
        );

        // Domain rules.
        let p = policy(
            Mode::Default,
            &["Fetch(docs.rs)"],
            &[],
            &["Fetch(localhost)"],
        );
        assert_eq!(
            v(&p, "fetch", json!({"url": "https://docs.rs/std"})),
            Verdict::Allow
        );
        assert_eq!(
            v(&p, "fetch", json!({"url": "https://sub.docs.rs/x"})),
            Verdict::Allow
        );
        assert_eq!(
            v(&p, "fetch", json!({"url": "https://docs.rs.evil.com"})),
            Verdict::Ask
        );
        assert_eq!(
            v(&p, "fetch", json!({"url": "http://localhost:8080"})),
            Verdict::Deny
        );
        assert_eq!(
            v(&p, "fetch", json!({"url": "https://example.com"})),
            Verdict::Ask
        );
    }

    #[test]
    fn fetch_suggest_rule() {
        let s = suggest_rule(
            tool("fetch").as_ref(),
            &json!({"url": "https://docs.rs/std"}),
        );
        assert_eq!(s.as_deref(), Some("Fetch(docs.rs)"));
        let s = suggest_rule(
            tool("fetch").as_ref(),
            &json!({"url": "http://example.com:8080/path"}),
        );
        assert_eq!(s.as_deref(), Some("Fetch(example.com)"));
    }
}
