//! GitHub: the `github` tool over the REST API, for the repository the project's `origin` points at.
//!
//! The token comes from `GH_TOKEN`, `GITHUB_TOKEN`, `~/.kairos-code/keys/github.txt` or `gh auth token`, in
//! that order, and is only ever sent to the API. `KC_GITHUB_API` replaces `https://api.github.com` (tests,
//! GitHub Enterprise).

use crate::{Access, Ctx, Tool, ToolResult, arg_str, arg_u64};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const MAX_OUTPUT: usize = 30_000;
const MAX_BODY: usize = 6_000;

/// `owner/repo` from a GitHub remote URL: `https://github.com/o/r(.git)`, `git@github.com:o/r.git` or
/// `ssh://git@github.com/o/r`.
pub fn parse_remote(url: &str) -> Option<(String, String)> {
    let u = url.trim();
    let rest = if let Some(r) = u.strip_prefix("git@github.com:") {
        r
    } else {
        let (_, after) = u.split_once("://")?;
        let after = after.split_once('@').map_or(after, |(_, h)| h);
        let (host, path) = after.split_once('/')?;
        if !host.eq_ignore_ascii_case("github.com") && !host.starts_with("github.com:") {
            return None;
        }
        path
    };
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let (owner, repo) = rest.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some((owner.to_owned(), repo.to_owned()))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|_| cfg!(windows))
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// A GitHub token, from the first place that has one.
pub fn token() -> Option<String> {
    for var in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(t) = std::env::var(var)
            && !t.trim().is_empty()
        {
            return Some(t.trim().to_owned());
        }
    }
    if let Some(h) = home()
        && let Ok(t) = std::fs::read_to_string(h.join(".kairos-code/keys/github.txt"))
        && !t.trim().is_empty()
    {
        return Some(t.trim().to_owned());
    }
    let mut c = Command::new("gh");
    c.args(["auth", "token"]);
    let out = crate::run_captured(c, Duration::from_secs(5)).ok()?;
    let t = out.output.trim();
    (out.status.is_some_and(|s| s.success()) && !t.is_empty() && !t.contains(char::is_whitespace))
        .then(|| t.to_owned())
}

fn api_base() -> String {
    std::env::var("KC_GITHUB_API")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://api.github.com".into())
        .trim_end_matches('/')
        .to_owned()
}

/// A REST client for one repository.
pub struct Client {
    pub owner: String,
    pub repo: String,
    token: Option<String>,
    base: String,
    http: reqwest::blocking::Client,
}

impl Client {
    /// For the repository `origin` points at in `dir`.
    pub fn for_dir(dir: &Path) -> Result<Self, String> {
        let url = crate::git::run(
            dir,
            &["remote", "get-url", "origin"],
            Duration::from_secs(10),
        )
        .map_err(|e| format!("no origin remote: {e}"))?;
        let (owner, repo) = parse_remote(&url)
            .ok_or_else(|| format!("origin is not a GitHub repository: {}", url.trim()))?;
        Self::new(owner, repo, token())
    }

    pub fn new(owner: String, repo: String, token: Option<String>) -> Result<Self, String> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("kairos-code")
            .build()
            .map_err(|e| format!("could not build HTTP client: {e}"))?;
        Ok(Self {
            owner,
            repo,
            token,
            base: api_base(),
            http,
        })
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    fn url(&self, path: &str) -> String {
        format!("{}/repos/{}/{}{path}", self.base, self.owner, self.repo)
    }

    fn send(&self, req: reqwest::blocking::RequestBuilder) -> Result<Value, String> {
        let mut req = req
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let resp = req.send().map_err(|e| format!("GitHub: {e}"))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(v);
        }
        let msg = v["message"].as_str().unwrap_or(text.trim());
        let detail = v["errors"]
            .as_array()
            .map(|es| {
                es.iter()
                    .filter_map(|e| e["message"].as_str().or(e["code"].as_str()))
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|d| !d.is_empty())
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        let hint = match (status.as_u16(), self.token.is_some()) {
            (401 | 403 | 404, false) => {
                ". No GitHub token: set GH_TOKEN, put one in ~/.kairos-code/keys/github.txt, or run gh auth login"
            }
            _ => "",
        };
        Err(format!("GitHub {status}: {msg}{detail}{hint}"))
    }

    pub fn get(&self, path: &str) -> Result<Value, String> {
        self.send(self.http.get(self.url(path)))
    }

    pub fn post(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.send(
            self.http
                .post(self.url(path))
                .header("Content-Type", "application/json")
                .body(body.to_string()),
        )
    }

    pub fn put(&self, path: &str, body: &Value) -> Result<Value, String> {
        self.send(
            self.http
                .put(self.url(path))
                .header("Content-Type", "application/json")
                .body(body.to_string()),
        )
    }

    /// Open pull requests, newest first, as the room shows them.
    pub fn open_prs(&self, limit: usize) -> Result<Vec<Value>, String> {
        let v = self.get(&format!(
            "/pulls?state=open&per_page={}",
            limit.clamp(1, 100)
        ))?;
        Ok(v.as_array()
            .map(|a| a.iter().map(pr_brief).collect())
            .unwrap_or_default())
    }
}

/// What the room and lists need of a pull request.
pub fn pr_brief(p: &Value) -> Value {
    json!({
        "number": p["number"], "title": p["title"], "state": p["state"],
        "draft": p["draft"], "head": p["head"]["ref"], "base": p["base"]["ref"],
        "author": p["user"]["login"], "url": p["html_url"], "updated": p["updated_at"],
    })
}

fn line_pr(p: &Value) -> String {
    format!(
        "#{} {}{} [{} -> {}] by {}",
        p["number"],
        if p["draft"].as_bool() == Some(true) {
            "(draft) "
        } else {
            ""
        },
        p["title"].as_str().unwrap_or(""),
        p["head"]["ref"].as_str().unwrap_or("?"),
        p["base"]["ref"].as_str().unwrap_or("?"),
        p["user"]["login"].as_str().unwrap_or("?"),
    )
}

fn clip_body(s: Option<&str>) -> String {
    crate::clip(s.unwrap_or("").trim(), MAX_BODY)
}

fn comments_text(cs: &Value, title: &str) -> String {
    let Some(a) = cs.as_array().filter(|a| !a.is_empty()) else {
        return String::new();
    };
    let mut s = format!("\n\n{title} ({}):", a.len());
    // The newest twenty; older ones are on the page.
    for c in a.iter().skip(a.len().saturating_sub(20)) {
        let at = c["path"]
            .as_str()
            .map(|p| format!(" on {p}:{}", c["line"].as_u64().unwrap_or(0)))
            .unwrap_or_default();
        s.push_str(&format!(
            "\n- {}{at}: {}",
            c["user"]["login"].as_str().unwrap_or("?"),
            crate::clip(c["body"].as_str().unwrap_or("").trim(), 1500)
        ));
    }
    s
}

fn checks_text(c: &Client, sha: &str) -> String {
    let mut s = String::new();
    if let Ok(v) = c.get(&format!("/commits/{sha}/check-runs?per_page=100"))
        && let Some(runs) = v["check_runs"].as_array()
    {
        for r in runs {
            let result = r["conclusion"]
                .as_str()
                .or(r["status"].as_str())
                .unwrap_or("?");
            s.push_str(&format!(
                "\n- {}: {result}",
                r["name"].as_str().unwrap_or("?")
            ));
        }
    }
    if let Ok(v) = c.get(&format!("/commits/{sha}/status"))
        && let Some(st) = v["statuses"].as_array()
    {
        for r in st {
            s.push_str(&format!(
                "\n- {}: {}",
                r["context"].as_str().unwrap_or("?"),
                r["state"].as_str().unwrap_or("?")
            ));
        }
    }
    if s.is_empty() {
        format!("No checks on {}.", &sha[..sha.len().min(10)])
    } else {
        format!("Checks on {}:{s}", &sha[..sha.len().min(10)])
    }
}

/// What the tool can do. The reading ones run without asking.
const READS: &[&str] = &["pr_list", "pr_view", "issue_list", "issue_view", "checks"];
const WRITES: &[&str] = &[
    "pr_create",
    "pr_comment",
    "pr_merge",
    "issue_create",
    "issue_comment",
];

pub struct GitHub;

impl Tool for GitHub {
    fn name(&self) -> &str {
        "github"
    }
    fn description(&self) -> &str {
        "GitHub for this repository (origin). op: pr_list, pr_view, pr_create (title, body; head is the current \
         branch, push it first; draft unless draft=false), pr_comment, pr_merge, issue_list, issue_view, \
         issue_create, issue_comment, checks (CI on a ref, default HEAD)."
    }
    fn schema(&self) -> Value {
        let ops: Vec<&str> = READS.iter().chain(WRITES).copied().collect();
        json!({"type": "object", "properties": {
            "op": {"type": "string", "enum": ops},
            "number": {"type": "integer"},
            "title": {"type": "string"},
            "body": {"type": "string"},
            "base": {"type": "string"},
            "head": {"type": "string"},
            "draft": {"type": "boolean"},
            "state": {"type": "string", "enum": ["open", "closed", "all"]},
            "ref": {"type": "string"},
            "method": {"type": "string", "enum": ["merge", "squash", "rebase"]}
        }, "required": ["op"]})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn subject(&self, args: &Value) -> Option<String> {
        let op = args.get("op").and_then(Value::as_str)?;
        Some(match arg_u64(args, "number") {
            Some(n) => format!("{op} {n}"),
            None => op.to_owned(),
        })
    }
    fn read_only(&self, args: &Value) -> bool {
        args.get("op")
            .and_then(Value::as_str)
            .is_some_and(|op| READS.contains(&op))
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let op = arg_str(args, "op")?;
        let c = Client::for_dir(&ctx.root)?;
        let s = |k: &str| args.get(k).and_then(Value::as_str);
        let num = || arg_u64(args, "number").ok_or_else(|| format!("{op} needs number"));
        let out = match op {
            "pr_list" | "issue_list" => {
                let state = s("state").unwrap_or("open");
                let kind = if op == "pr_list" { "pulls" } else { "issues" };
                let v = c.get(&format!("/{kind}?state={state}&per_page=30"))?;
                let items = v.as_array().cloned().unwrap_or_default();
                let lines: Vec<String> = items
                    .iter()
                    // The issues list includes pull requests.
                    .filter(|i| op == "pr_list" || i.get("pull_request").is_none())
                    .map(|i| {
                        if op == "pr_list" {
                            line_pr(i)
                        } else {
                            format!(
                                "#{} {} by {}",
                                i["number"],
                                i["title"].as_str().unwrap_or(""),
                                i["user"]["login"].as_str().unwrap_or("?")
                            )
                        }
                    })
                    .collect();
                if lines.is_empty() {
                    format!(
                        "No {state} {}.",
                        if op == "pr_list" {
                            "pull requests"
                        } else {
                            "issues"
                        }
                    )
                } else {
                    lines.join("\n")
                }
            }
            "pr_view" => {
                let n = num()?;
                let p = c.get(&format!("/pulls/{n}"))?;
                let mut out = format!(
                    "{}\nstate: {}{}, mergeable: {}, +{} -{} in {} files\n{}\n\n{}",
                    line_pr(&p),
                    p["state"].as_str().unwrap_or("?"),
                    if p["merged"].as_bool() == Some(true) {
                        " (merged)"
                    } else {
                        ""
                    },
                    p["mergeable_state"].as_str().unwrap_or("unknown"),
                    p["additions"],
                    p["deletions"],
                    p["changed_files"],
                    p["html_url"].as_str().unwrap_or(""),
                    clip_body(p["body"].as_str()),
                );
                if let Some(sha) = p["head"]["sha"].as_str() {
                    out.push_str("\n\n");
                    out.push_str(&checks_text(&c, sha));
                }
                if let Ok(rs) = c.get(&format!("/pulls/{n}/reviews?per_page=100")) {
                    let reviews: Vec<String> = rs
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|r| r["state"] != "COMMENTED" || r["body"] != "")
                        .map(|r| {
                            format!(
                                "- {} {}: {}",
                                r["user"]["login"].as_str().unwrap_or("?"),
                                r["state"].as_str().unwrap_or("?"),
                                crate::clip(r["body"].as_str().unwrap_or("").trim(), 1500)
                            )
                        })
                        .collect();
                    if !reviews.is_empty() {
                        out.push_str(&format!("\n\nReviews:\n{}", reviews.join("\n")));
                    }
                }
                if let Ok(cs) = c.get(&format!("/pulls/{n}/comments?per_page=100")) {
                    out.push_str(&comments_text(&cs, "Review comments"));
                }
                if let Ok(cs) = c.get(&format!("/issues/{n}/comments?per_page=100")) {
                    out.push_str(&comments_text(&cs, "Comments"));
                }
                out
            }
            "issue_view" => {
                let n = num()?;
                let i = c.get(&format!("/issues/{n}"))?;
                let mut out = format!(
                    "#{n} {} ({}) by {}\n{}\n\n{}",
                    i["title"].as_str().unwrap_or(""),
                    i["state"].as_str().unwrap_or("?"),
                    i["user"]["login"].as_str().unwrap_or("?"),
                    i["html_url"].as_str().unwrap_or(""),
                    clip_body(i["body"].as_str()),
                );
                if let Ok(cs) = c.get(&format!("/issues/{n}/comments?per_page=100")) {
                    out.push_str(&comments_text(&cs, "Comments"));
                }
                out
            }
            "checks" => {
                let r = s("ref").unwrap_or("HEAD");
                let sha = crate::git::run(&ctx.root, &["rev-parse", r], Duration::from_secs(10))
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_else(|_| r.to_owned());
                checks_text(&c, &sha)
            }
            "pr_create" => {
                let title = s("title").ok_or("pr_create needs title")?;
                let head = match s("head") {
                    Some(h) => h.to_owned(),
                    None => crate::git::run(
                        &ctx.root,
                        &["branch", "--show-current"],
                        Duration::from_secs(10),
                    )?
                    .trim()
                    .to_owned(),
                };
                if head.is_empty() {
                    return Err("not on a branch: give head".into());
                }
                let base = match s("base") {
                    Some(b) => b.to_owned(),
                    None => c.get("")?["default_branch"]
                        .as_str()
                        .unwrap_or("main")
                        .to_owned(),
                };
                let draft = args.get("draft").and_then(Value::as_bool).unwrap_or(true);
                let p = c.post(
                    "/pulls",
                    &json!({"title": title, "body": s("body").unwrap_or(""), "head": head,
                            "base": base, "draft": draft}),
                )?;
                format!(
                    "Opened {}\n{}",
                    line_pr(&p),
                    p["html_url"].as_str().unwrap_or("")
                )
            }
            "pr_comment" | "issue_comment" => {
                let n = num()?;
                let body = s("body").ok_or_else(|| format!("{op} needs body"))?;
                let v = c.post(&format!("/issues/{n}/comments"), &json!({"body": body}))?;
                format!("Commented: {}", v["html_url"].as_str().unwrap_or(""))
            }
            "issue_create" => {
                let title = s("title").ok_or("issue_create needs title")?;
                let v = c.post(
                    "/issues",
                    &json!({"title": title, "body": s("body").unwrap_or("")}),
                )?;
                format!(
                    "Opened #{} {}",
                    v["number"],
                    v["html_url"].as_str().unwrap_or("")
                )
            }
            "pr_merge" => {
                let n = num()?;
                let method = s("method").unwrap_or("squash");
                let v = c.put(
                    &format!("/pulls/{n}/merge"),
                    &json!({"merge_method": method}),
                )?;
                format!(
                    "Merged #{n} ({method}): {}",
                    v["message"].as_str().unwrap_or("")
                )
            }
            other => {
                return Err(format!(
                    "unknown op {other:?}; one of {}",
                    READS
                        .iter()
                        .chain(WRITES)
                        .copied()
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        };
        Ok(crate::clip(&out, MAX_OUTPUT))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes() {
        let want = Some(("nihilistau".to_owned(), "kairos-code".to_owned()));
        for u in [
            "https://github.com/nihilistau/kairos-code",
            "https://github.com/nihilistau/kairos-code.git",
            "https://user@github.com/nihilistau/kairos-code.git/",
            "git@github.com:nihilistau/kairos-code.git",
            "ssh://git@github.com/nihilistau/kairos-code",
            "ssh://git@github.com:22/nihilistau/kairos-code.git\n",
        ] {
            assert_eq!(parse_remote(u), want, "{u}");
        }
        for u in [
            "https://gitlab.com/a/b",
            "/home/me/repo",
            "https://github.com/onlyowner",
            "https://github.com/a/b/tree/main",
        ] {
            assert_eq!(parse_remote(u), None, "{u}");
        }
    }

    #[test]
    fn reads_run_without_asking_and_subjects_name_the_op() {
        let g = GitHub;
        assert!(g.read_only(&json!({"op": "pr_view", "number": 3})));
        assert!(!g.read_only(&json!({"op": "pr_create"})));
        assert!(!g.read_only(&json!({"op": "pr_merge", "number": 3})));
        assert_eq!(
            g.subject(&json!({"op": "pr_merge", "number": 3}))
                .as_deref(),
            Some("pr_merge 3")
        );
        assert_eq!(
            g.subject(&json!({"op": "pr_list"})).as_deref(),
            Some("pr_list")
        );
    }
}
