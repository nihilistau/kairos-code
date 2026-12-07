//! `kc profiles` and `kc update`: what kc can run with, and whether there's a newer kc.

use kc_config::profile::{self, Origin};
use std::process::Command;
use std::time::Duration;

/// Where releases are tagged. `KC_UPDATE_REPO` points `kc update` elsewhere (a fork, a mirror).
const REPO: &str = "https://github.com/nihilistau/kairos-code.git";

pub fn profiles() -> Result<(), Box<dyn std::error::Error>> {
    let default = std::env::var("KC_PROFILE").unwrap_or_else(|_| "qwen4-35b-local".into());
    for (name, origin, loaded) in profile::list() {
        let mark = if name == default { "*" } else { " " };
        let from = match &origin {
            Origin::File(p) => p.display().to_string(),
            Origin::BuiltIn => "built in".into(),
        };
        match loaded {
            Ok(p) => {
                let key = match &p.key {
                    None => "no key needed".to_owned(),
                    Some(k) => match k.resolve() {
                        Ok(_) => "key found".to_owned(),
                        Err(_) => format!(
                            "no key: set {}{}",
                            k.env.as_deref().unwrap_or("the env var"),
                            k.file
                                .as_ref()
                                .map_or(String::new(), |f| format!(" or fill {}", f.display()))
                        ),
                    },
                };
                println!(
                    "{mark} {name:<31} {} {} ({}k context{}; {key})",
                    p.base_url,
                    p.model,
                    p.context / 1024,
                    if p.vision { ", reads images" } else { "" },
                );
                println!("    {from}");
            }
            Err(e) => println!("{mark} {name:<31} unreadable: {e}\n    {from}"),
        }
    }
    println!(
        "\n* is the default ({default}; set KC_PROFILE or pass -P). Your own profiles go in {}.",
        kc_config::settings::Settings::user_dir().map_or("~/.kairos-code/profiles".into(), |d| d
            .join("profiles")
            .display()
            .to_string())
    );
    Ok(())
}

/// `1.2.3` or `v1.2.3` as numbers, for comparing.
fn version(s: &str) -> Option<Vec<u64>> {
    let v: Option<Vec<u64>> = s
        .trim_start_matches('v')
        .split('.')
        .map(|p| p.parse().ok())
        .collect();
    v.filter(|v| v.len() == 3)
}

/// The newest `vX.Y.Z` tag in `git ls-remote --tags` output.
fn newest_tag(ls_remote: &str) -> Option<(String, Vec<u64>)> {
    ls_remote
        .lines()
        .filter_map(|l| l.split_whitespace().nth(1)?.strip_prefix("refs/tags/"))
        .filter_map(|t| Some((t.to_owned(), version(t)?)))
        .max_by(|a, b| a.1.cmp(&b.1))
}

pub fn update() -> Result<(), Box<dyn std::error::Error>> {
    let repo = std::env::var("KC_UPDATE_REPO").unwrap_or_else(|_| REPO.into());
    let mine = env!("CARGO_PKG_VERSION");
    let mut cmd = Command::new("git");
    // git's own credentials reach a private repository; never prompt for them here.
    cmd.args(["ls-remote", "--tags", "--refs", &repo])
        .env("GIT_TERMINAL_PROMPT", "0");
    let done = kc_tools::run_captured(cmd, Duration::from_secs(30))
        .map_err(|e| format!("kc update needs git: {e}"))?;
    if !done.status.is_some_and(|s| s.success()) {
        return Err(format!("couldn't read the tags of {repo}:\n{}", done.output.trim()).into());
    }
    let Some((tag, latest)) = newest_tag(&done.output) else {
        println!("kc {mine}; {repo} has no release tags yet.");
        return Ok(());
    };
    if Some(&latest) > version(mine).as_ref() {
        println!(
            "kc {tag} is out; this is {mine}. To update, in your checkout of {repo}:\n  \
             git pull\n  then run install.ps1 (Windows) or install.sh again."
        );
    } else {
        println!("kc {mine} is up to date (newest tag: {tag}).");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_tag_compares_numbers() {
        let out = "a1\trefs/tags/v0.0.9\nb2\trefs/tags/v0.0.10\nc3\trefs/tags/nightly\nd4\trefs/tags/v0.0.8\n";
        let (tag, v) = newest_tag(out).unwrap();
        assert_eq!(tag, "v0.0.10");
        assert!(Some(&v) > version("0.0.9").as_ref());
        assert_eq!(newest_tag("x\trefs/tags/latest\n"), None);
    }
}
