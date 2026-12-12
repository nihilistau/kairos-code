//! The room's Git wall: for each desk project, where its repository stands and, when its origin is on
//! GitHub, the open pull requests. Only reads.

use crate::desk::Desk;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// GitHub answers are kept this long per repository, so a room polling every few seconds stays far under the
/// API's rate limit.
const PR_TTL: Duration = Duration::from_secs(60);

static PRS: LazyLock<Mutex<HashMap<String, (Instant, Value)>>> = LazyLock::new(Mutex::default);

/// `{projects: [{name, root, repo, prs}]}`: `repo` is null outside a repository; `prs` is
/// `{items: [...]}`, `{error}` or null when the origin isn't on GitHub.
pub fn repos(desk: &Desk, with_prs: bool) -> Value {
    let projects: Vec<Value> = desk
        .projects
        .iter()
        .map(|(name, root)| {
            let repo = kc_tools::git::summary(root, 8);
            let prs = match repo.as_ref().and_then(|r| r["github"].as_str()) {
                Some(slug) if with_prs => Some(open_prs(slug)),
                _ => None,
            };
            json!({"name": name, "root": root, "repo": repo, "prs": prs})
        })
        .collect();
    json!({ "projects": projects })
}

fn open_prs(slug: &str) -> Value {
    if let Some((at, v)) = PRS.lock().expect("pr cache").get(slug)
        && at.elapsed() < PR_TTL
    {
        return v.clone();
    }
    let (owner, repo) = slug.split_once('/').unwrap_or((slug, ""));
    let v = match kc_tools::github::Client::new(
        owner.to_owned(),
        repo.to_owned(),
        kc_tools::github::token(),
    )
    .and_then(|c| c.open_prs(20))
    {
        Ok(items) => json!({ "items": items }),
        Err(e) => json!({ "error": e }),
    };
    PRS.lock()
        .expect("pr cache")
        .insert(slug.to_owned(), (Instant::now(), v.clone()));
    v
}
