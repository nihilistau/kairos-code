//! Git: the `git` tool, and the small reads the room and the TUI show (branch, changes, recent commits).
//!
//! git runs directly, never through a shell, so a commit message or a path is one argument whatever it holds.
//! Nothing waits on a person: no pager, no editor, no credential prompt.

use crate::{Access, Ctx, Tool, ToolResult, arg_str};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const MAX_OUTPUT: usize = 30_000;

/// The folder holding `.git` (a folder, or a file in a worktree) at or above `dir`, found without running git.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    let mut d = Some(dir);
    while let Some(p) = d {
        if p.join(".git").exists() {
            return Some(p.to_path_buf());
        }
        d = p.parent();
    }
    None
}

/// A `git` command in `dir` that can't stop to ask anyone anything.
pub fn command(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir)
        .arg("--no-pager")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_EDITOR", ":")
        .env("GIT_SEQUENCE_EDITOR", ":")
        .env("GCM_INTERACTIVE", "never");
    c
}

/// Runs git with `args` in `dir`; the output, or the output as an error when git fails.
pub fn run(dir: &Path, args: &[&str], timeout: Duration) -> Result<String, String> {
    let mut c = command(dir);
    // Reads from the room shouldn't take the index lock from an agent that is committing.
    c.env("GIT_OPTIONAL_LOCKS", "0").args(args);
    let out = crate::run_captured(c, timeout).map_err(|e| format!("could not run git: {e}"))?;
    match out.status {
        Some(s) if s.success() => Ok(out.output),
        Some(_) => Err(out.output.trim().to_owned()),
        None => Err(format!("git {} timed out", args.join(" "))),
    }
}

/// Splits a git argument line into words: whitespace separates them, and single or double quotes keep a
/// word together (`commit -m "two words"`). A backslash escapes the next character inside double quotes.
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, c) if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, '"' | '\'') => {
                quote = Some(c);
                has = true;
            }
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') => match chars.next() {
                Some(n @ ('"' | '\\')) => cur.push(n),
                Some(n) => {
                    cur.push('\\');
                    cur.push(n);
                }
                None => cur.push('\\'),
            },
            (_, c) => {
                cur.push(c);
                has = true;
            }
        }
    }
    if quote.is_some() {
        return Err(format!("unclosed quote in: {line}"));
    }
    if has {
        out.push(cur);
    }
    Ok(out)
}

/// Whether git `args` (starting with the subcommand) only read the repository, so they can run without
/// asking. Anything not on the list, and any option that writes a file or starts another program, counts as
/// a change.
pub fn read_only(args: &[String]) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    let has = |opts: &[&str]| rest.iter().any(|a| opts.iter().any(|o| a == o));
    let positional = rest.iter().filter(|a| !a.starts_with('-')).count();
    // Options that write a file or run a program, whatever the subcommand.
    let dangerous = rest.iter().any(|a| {
        let a = a.as_str();
        a.starts_with("--output")
            || a == "-o"
            || a == "--ext-diff"
            || a == "-O"
            || a.starts_with("--open-files-in-pager")
            || a.starts_with("--exec")
            || a.starts_with("--upload-pack")
            || a.starts_with("--receive-pack")
    });
    if dangerous {
        return false;
    }
    match sub.as_str() {
        "status" | "diff" | "log" | "show" | "blame" | "shortlog" | "rev-parse" | "ls-files"
        | "grep" | "describe" | "rev-list" | "cat-file" | "ls-tree" | "merge-base"
        | "whatchanged" | "reflog" => sub != "reflog" || rest.first().is_none_or(|a| a == "show"),
        // `branch` lists unless it is given a name or told to change something.
        "branch" => {
            positional == 0
                && !has(&[
                    "-d",
                    "-D",
                    "--delete",
                    "-m",
                    "-M",
                    "--move",
                    "-c",
                    "-C",
                    "--copy",
                    "-u",
                    "--set-upstream-to",
                    "--unset-upstream",
                    "--edit-description",
                    "-f",
                    "--force",
                ])
        }
        "tag" => positional == 0 || has(&["-l", "--list"]) && !has(&["-d", "--delete", "-f"]),
        "remote" => {
            rest.is_empty()
                || rest.iter().all(|a| a == "-v" || a == "--verbose")
                || matches!(rest.first().map(String::as_str), Some("get-url" | "show"))
                    && !has(&["--push"])
        }
        "stash" => matches!(rest.first().map(String::as_str), Some("list" | "show")),
        "config" => has(&["--get", "--get-all", "-l", "--list", "--get-regexp"]),
        _ => false,
    }
}

pub struct Git;

fn tool_args(args: &Value) -> Result<Vec<String>, String> {
    let line = arg_str(args, "args")?;
    let mut words = split_args(line.trim())?;
    if words.first().is_some_and(|w| w == "git") {
        words.remove(0);
    }
    match words.first() {
        None => Err("args is empty: give a git subcommand, e.g. \"status\"".into()),
        // Options before the subcommand (`-c`, `-C`, `--git-dir`) could point git anywhere or run anything.
        Some(w) if w.starts_with('-') => Err(format!(
            "args must start with a subcommand, not an option ({w})"
        )),
        Some(_) => Ok(words),
    }
}

impl Tool for Git {
    fn name(&self) -> &str {
        "git"
    }
    fn description(&self) -> &str {
        "Run git in the project, e.g. args \"status\", \"diff --stat\", \"log --oneline -10\", \"add src/a.rs\", \
         \"switch -c fix-x\", or \"commit\" with message. Reading commands run without asking."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "args": {"type": "string", "description": "git arguments, starting with the subcommand"},
            "message": {"type": "string", "description": "commit or tag message (added as -m)"}
        }, "required": ["args"]})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn subject(&self, args: &Value) -> Option<String> {
        let words = tool_args(args).ok()?;
        Some(format!("git {}", words.join(" ")))
    }
    fn read_only(&self, args: &Value) -> bool {
        args.get("message").is_none() && tool_args(args).is_ok_and(|w| read_only(&w))
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let mut words = tool_args(args)?;
        if let Some(m) = args.get("message").and_then(Value::as_str) {
            words.push("-m".into());
            words.push(m.to_owned());
        }
        let mut c = command(&ctx.root);
        c.args(&words);
        let out = crate::run_captured(c, ctx.default_timeout)
            .map_err(|e| format!("could not run git: {e}"))?;
        let text = crate::clip(out.output.trim_end(), MAX_OUTPUT);
        match out.status {
            Some(s) if s.success() && text.is_empty() => Ok("(done, no output)".into()),
            Some(s) if s.success() => Ok(text),
            Some(s) => Err(format!(
                "git exited with {}\n{text}",
                s.code().map_or("a signal".into(), |c| c.to_string())
            )),
            None => Err(format!(
                "git timed out after {}s\n{text}",
                ctx.default_timeout.as_secs()
            )),
        }
    }
}

/// Where a repository stands: branch, its upstream and how far apart they are, changed files and the newest
/// commits. `None` outside a repository.
pub fn summary(dir: &Path, commits: usize) -> Option<Value> {
    let t = Duration::from_secs(10);
    let status = run(dir, &["status", "--porcelain=v1", "--branch", "-z"], t).ok()?;
    let mut entries = status.split('\0').filter(|s| !s.is_empty());
    let head = entries.next().unwrap_or("");
    let (branch, upstream, ahead, behind) = parse_branch_line(head);
    let mut changes = Vec::new();
    let mut rest = entries.peekable();
    while let Some(e) = rest.next() {
        if e.len() < 4 {
            continue;
        }
        let code = &e[..2];
        let path = &e[3..];
        // A rename is followed by its old path.
        if code.starts_with('R') || code.starts_with('C') {
            rest.next();
        }
        changes.push(json!({"code": code.trim(), "path": path}));
    }
    let log = run(
        dir,
        &[
            "log",
            &format!("-n{commits}"),
            "--format=%h%x1f%s%x1f%an%x1f%ct",
        ],
        t,
    )
    .unwrap_or_default();
    let commits: Vec<Value> = log
        .lines()
        .filter_map(|l| {
            let mut f = l.split('\u{1f}');
            Some(json!({
                "hash": f.next()?, "subject": f.next()?, "author": f.next()?,
                "time": f.next()?.parse::<u64>().ok()?,
            }))
        })
        .collect();
    let remote = run(dir, &["remote", "get-url", "origin"], t)
        .ok()
        .map(|s| s.trim().to_owned());
    let github = remote
        .as_deref()
        .and_then(crate::github::parse_remote)
        .map(|(o, r)| format!("{o}/{r}"));
    Some(json!({
        "branch": branch, "upstream": upstream, "ahead": ahead, "behind": behind,
        "changes": changes, "commits": commits, "remote": remote, "github": github,
    }))
}

/// `## main...origin/main [ahead 1, behind 2]` → (branch, upstream, ahead, behind).
fn parse_branch_line(line: &str) -> (Option<String>, Option<String>, u64, u64) {
    let l = line.strip_prefix("## ").unwrap_or(line);
    let (names, counts) = match l.split_once(" [") {
        Some((n, c)) => (n, c.trim_end_matches(']')),
        None => (l, ""),
    };
    let (branch, upstream) = match names.split_once("...") {
        Some((b, u)) => (b.to_owned(), Some(u.to_owned())),
        None => (names.to_owned(), None),
    };
    let branch = branch
        .strip_prefix("No commits yet on ")
        .map(str::to_owned)
        .unwrap_or(branch);
    let branch = (!branch.starts_with("HEAD (no branch)")).then_some(branch);
    let count = |k: &str| {
        counts
            .split(", ")
            .find_map(|p| p.strip_prefix(k)?.trim().parse().ok())
            .unwrap_or(0)
    };
    (branch, upstream, count("ahead "), count("behind "))
}

/// A summary as a few lines for a person: branch, changes, last commits.
pub fn summary_text(v: &Value) -> String {
    let mut s = String::new();
    let branch = v["branch"].as_str().unwrap_or("(detached)");
    s.push_str(&format!("On {branch}"));
    if let Some(u) = v["upstream"].as_str() {
        let (a, b) = (
            v["ahead"].as_u64().unwrap_or(0),
            v["behind"].as_u64().unwrap_or(0),
        );
        s.push_str(&match (a, b) {
            (0, 0) => format!(", up to date with {u}"),
            (a, 0) => format!(", {a} ahead of {u}"),
            (0, b) => format!(", {b} behind {u}"),
            (a, b) => format!(", {a} ahead and {b} behind {u}"),
        });
    }
    if let Some(g) = v["github"].as_str() {
        s.push_str(&format!(" (github.com/{g})"));
    }
    let changes = v["changes"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if changes.is_empty() {
        s.push_str("\nNo changes.");
    } else {
        s.push_str(&format!("\n{} changed:", changes.len()));
        for c in changes.iter().take(30) {
            s.push_str(&format!(
                "\n  {:>2} {}",
                c["code"].as_str().unwrap_or(""),
                c["path"].as_str().unwrap_or("")
            ));
        }
        if changes.len() > 30 {
            s.push_str(&format!("\n  ... and {} more", changes.len() - 30));
        }
    }
    let commits = v["commits"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    if !commits.is_empty() {
        s.push_str("\nRecent commits:");
        for c in commits {
            s.push_str(&format!(
                "\n  {} {}",
                c["hash"].as_str().unwrap_or(""),
                c["subject"].as_str().unwrap_or("")
            ));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<String> {
        split_args(s).unwrap()
    }

    #[test]
    fn splits_quoted_words() {
        assert_eq!(
            w(r#"commit -m "two words" -m 'it''s'"#),
            ["commit", "-m", "two words", "-m", "its"]
        );
        assert_eq!(
            w(r#"log "--format=%h \"x\"""#),
            ["log", "--format=%h \"x\""]
        );
        assert_eq!(w("  status   -s "), ["status", "-s"]);
        assert_eq!(w(r#"commit -m """#), ["commit", "-m", ""]);
        assert!(split_args("commit -m \"open").is_err());
    }

    #[test]
    fn read_only_commands() {
        for ok in [
            "status",
            "diff --stat",
            "log --oneline -10",
            "show HEAD~1:src/a.rs",
            "branch -a",
            "branch --show-current",
            "remote -v",
            "remote get-url origin",
            "stash list",
            "tag",
            "tag -l v*",
            "config --get user.name",
            "blame src/lib.rs",
        ] {
            assert!(read_only(&w(ok)), "{ok}");
        }
        for no in [
            "commit -m x",
            "add .",
            "push",
            "branch new-thing",
            "branch -D old",
            "tag v1",
            "remote add x y",
            "stash",
            "stash pop",
            "config user.name x",
            "diff --output=x.txt",
            "grep -O vim foo",
            "reflog expire --all",
            "checkout main",
            "reset --hard",
            "",
        ] {
            assert!(!read_only(&w(no)), "{no}");
        }
    }

    #[test]
    fn subject_and_read_only_from_tool_args() {
        let g = Git;
        let a = json!({"args": "git status -s"});
        assert_eq!(g.subject(&a).as_deref(), Some("git status -s"));
        assert!(g.read_only(&a));
        assert!(!g.read_only(&json!({"args": "commit", "message": "x"})));
        assert!(!g.read_only(&json!({"args": "-c core.pager=evil log"})));
        assert!(g.subject(&json!({"args": "-C /etc log"})).is_none());
    }

    #[test]
    fn branch_line() {
        assert_eq!(
            parse_branch_line("## main...origin/main [ahead 1, behind 2]"),
            (Some("main".into()), Some("origin/main".into()), 1, 2)
        );
        assert_eq!(
            parse_branch_line("## No commits yet on main"),
            (Some("main".into()), None, 0, 0)
        );
        assert_eq!(parse_branch_line("## HEAD (no branch)").0, None);
    }

    fn have_git() -> bool {
        Command::new("git").arg("--version").output().is_ok()
    }

    fn init(dir: &Path) {
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "T"],
            &["config", "user.email", "t@example.com"],
            &["config", "commit.gpgsign", "false"],
        ] {
            run(dir, a, Duration::from_secs(10)).unwrap();
        }
    }

    #[test]
    fn commits_and_summarises() {
        if !have_git() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        init(d.path());
        std::fs::write(d.path().join("a.txt"), "one\n").unwrap();
        let ctx = Ctx::new(d.path());
        let g = Git;
        g.run(&json!({"args": "add a.txt"}), &ctx).unwrap();
        let out = g
            .run(
                &json!({"args": "commit", "message": "first \"quoted\" commit"}),
                &ctx,
            )
            .unwrap();
        assert!(out.contains("first \"quoted\" commit"), "{out}");
        std::fs::write(d.path().join("a.txt"), "two\n").unwrap();
        std::fs::write(d.path().join("b.txt"), "new\n").unwrap();
        let v = summary(d.path(), 5).unwrap();
        assert_eq!(v["branch"], "main");
        assert_eq!(v["commits"][0]["subject"], "first \"quoted\" commit");
        let codes: Vec<_> = v["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                format!(
                    "{} {}",
                    c["code"].as_str().unwrap(),
                    c["path"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(codes, ["M a.txt", "?? b.txt"]);
        let text = summary_text(&v);
        assert!(text.starts_with("On main\n2 changed:"), "{text}");
        let err = g.run(&json!({"args": "checkout nope"}), &ctx).unwrap_err();
        assert!(err.starts_with("git exited with"), "{err}");
        assert_eq!(
            repo_root(&d.path().join("sub/dir")).as_deref(),
            Some(d.path())
        );
        assert!(summary(&std::env::temp_dir().join("kc-surely-not-a-repo-xyz"), 3).is_none());
    }
}
