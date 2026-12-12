//! The room's Git wall: `/v1/desk/git` reads each desk project's repository.

use kc_server::desk::Desk;
use kc_server::http::{Room, router_with};
use kc_server::tasks::{Factory, Tasks};
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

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

#[tokio::test]
async fn desk_git_shows_branch_changes_and_commits() {
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("repo");
    let plain = d.path().join("plain");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&plain).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "T"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("a.txt"), "1\n").unwrap();
    git(&repo, &["add", "a.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    std::fs::write(repo.join("a.txt"), "2\n").unwrap();

    let room = Room {
        desk: Desk {
            projects: vec![("Repo".into(), repo), ("Plain".into(), plain)],
            kc_home: None,
        },
        kairos_url: None,
        ui_dir: None,
        ..Default::default()
    };
    let f: Factory = Arc::new(|_| Err("no agents in this test".into()));
    let app = router_with(Tasks::new(f, 1, None), None, room);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });

    let v: Value = reqwest::get(format!("http://{addr}/v1/desk/git"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let r = &v["projects"][0];
    assert_eq!(r["name"], "Repo");
    assert_eq!(r["repo"]["branch"], "main");
    assert_eq!(r["repo"]["changes"][0]["path"], "a.txt");
    assert_eq!(r["repo"]["changes"][0]["code"], "M");
    assert_eq!(r["repo"]["commits"][0]["subject"], "first");
    // No origin on GitHub: no pull requests to look for.
    assert!(r["prs"].is_null());
    let p = &v["projects"][1];
    assert_eq!(p["name"], "Plain");
    // A folder outside any repository has none, unless the temp folder itself sits in one.
    if kc_tools::git::repo_root(d.path()).is_none() {
        assert!(p["repo"].is_null());
    }
}
