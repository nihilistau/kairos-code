//! The `github` tool against a stand-in for the GitHub API (`KC_GITHUB_API`), in a repository whose origin is
//! on GitHub. One test in this file: it sets process-wide environment variables.

use kc_tools::{Ctx, Tool};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<(String, String, Option<String>, String)>>>;

/// Answers each request from `route(method, path)`; records (method, path, authorization, body).
fn serve(route: fn(&str, &str) -> (u16, Value)) -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let s = seen.clone();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let mut len = 0;
            let mut auth = None;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                let (k, v) = h.split_once(": ").unwrap_or((h, ""));
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.parse().unwrap();
                }
                if k.eq_ignore_ascii_case("authorization") {
                    auth = Some(v.to_owned());
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let mut parts = first.split_whitespace();
            let (m, p) = (
                parts.next().unwrap().to_owned(),
                parts.next().unwrap().to_owned(),
            );
            let (code, v) = route(&m, &p);
            s.lock()
                .unwrap()
                .push((m, p, auth, String::from_utf8_lossy(&body).into_owned()));
            let text = v.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (addr, seen)
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

fn route(m: &str, p: &str) -> (u16, Value) {
    let pr = json!({"number": 7, "title": "Add x", "draft": true, "state": "open",
        "head": {"ref": "fix-x", "sha": "abc123"}, "base": {"ref": "main"},
        "user": {"login": "me"}, "html_url": "https://github.com/o/r/pull/7", "body": "Why: y",
        "additions": 3, "deletions": 1, "changed_files": 1, "mergeable_state": "clean"});
    match (m, p) {
        ("GET", "/repos/o/r") => (200, json!({"default_branch": "main"})),
        ("POST", "/repos/o/r/pulls") => (201, pr),
        ("GET", "/repos/o/r/pulls?state=open&per_page=30") => (200, json!([pr])),
        ("GET", "/repos/o/r/pulls/7") => (200, pr),
        ("GET", "/repos/o/r/commits/abc123/check-runs?per_page=100") => (
            200,
            json!({"check_runs": [{"name": "test", "status": "completed", "conclusion": "failure"}]}),
        ),
        ("GET", "/repos/o/r/issues/7/comments?per_page=100") => (
            200,
            json!([{"user": {"login": "rev"}, "body": "please add a test"}]),
        ),
        ("GET", "/repos/o/r/pulls/8") => (404, json!({"message": "Not Found"})),
        (_, p) if p.contains("/commits/") || p.contains("/pulls/7/") => (200, json!([])),
        _ => (404, json!({"message": "Not Found"})),
    }
}

#[test]
fn github_tool_against_a_stand_in_api() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let (addr, seen) = serve(route);
    // SAFETY: the only test in this binary, before any thread reads the environment.
    unsafe {
        std::env::set_var("KC_GITHUB_API", &addr);
        std::env::set_var("GH_TOKEN", "test-token");
    }
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "fix-x"]);
    git(
        d.path(),
        &["remote", "add", "origin", "git@github.com:o/r.git"],
    );
    let names: Vec<String> = kc_tools::builtin_for(d.path())
        .iter()
        .map(|t| t.name().to_owned())
        .collect();
    assert!(
        names.ends_with(&["git".into(), "github".into()]),
        "{names:?}"
    );
    let ctx = Ctx::new(d.path());
    let gh = kc_tools::github::GitHub;

    let out = gh
        .run(
            &json!({"op": "pr_create", "title": "Add x", "body": "Why: y"}),
            &ctx,
        )
        .unwrap();
    assert!(out.contains("#7 (draft) Add x [fix-x -> main]"), "{out}");
    let posted = seen
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.0 == "POST")
        .cloned()
        .unwrap();
    assert_eq!(posted.2.as_deref(), Some("Bearer test-token"));
    let body: Value = serde_json::from_str(&posted.3).unwrap();
    assert_eq!(
        body,
        json!({"title": "Add x", "body": "Why: y", "head": "fix-x", "base": "main", "draft": true})
    );

    let out = gh.run(&json!({"op": "pr_list"}), &ctx).unwrap();
    assert_eq!(out, "#7 (draft) Add x [fix-x -> main] by me");
    let out = gh
        .run(&json!({"op": "pr_view", "number": 7}), &ctx)
        .unwrap();
    assert!(out.contains("- test: failure"), "{out}");
    assert!(out.contains("- rev: please add a test"), "{out}");
    let err = gh
        .run(&json!({"op": "pr_view", "number": 8}), &ctx)
        .unwrap_err();
    assert_eq!(err, "GitHub 404 Not Found: Not Found");
    assert!(gh.run(&json!({"op": "pr_view"}), &ctx).is_err());

    // Not a GitHub remote: no github tool.
    let other = tempfile::tempdir().unwrap();
    git(other.path(), &["init", "-q"]);
    let names: Vec<String> = kc_tools::builtin_for(other.path())
        .iter()
        .map(|t| t.name().to_owned())
        .collect();
    assert!(names.contains(&"git".into()) && !names.contains(&"github".into()));
}
