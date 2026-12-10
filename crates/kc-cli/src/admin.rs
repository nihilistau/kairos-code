//! `kc profiles` and `kc update`: what kc can run with, and whether there's a newer kc.

use kc_config::profile::{self, BackendKind, Origin, Profile, ProfileError};
use serde_json::json;
use std::process::Command;
use std::time::Duration;

/// Where releases are tagged. `KC_UPDATE_REPO` points `kc update` elsewhere (a fork, a mirror).
const REPO: &str = "https://github.com/nihilistau/kairos-code.git";

pub fn profiles(json: bool) -> Result<(), Box<dyn std::error::Error>> {
    let default = std::env::var("KC_PROFILE").unwrap_or_else(|_| profile::DEFAULT.into());
    if json {
        // One array, nothing else on stdout; the key itself is never here.
        println!("{}", serde_json::to_string_pretty(&profile_rows())?);
        return Ok(());
    }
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

/// Every profile as one JSON object, in the order [`profile::list`] gives them. A profile that won't load
/// still gets a row, with its error and nothing guessed about it. The key is reported as found/missing,
/// never as itself.
fn profile_rows() -> Vec<serde_json::Value> {
    rows_of(&profile::list())
}

/// A profile's backend as it is written in a TOML file, so `--json` and the profiles agree.
fn backend_name(b: &BackendKind) -> &'static str {
    match b {
        BackendKind::OpenaiCompat => "openai-compat",
        BackendKind::Anthropic => "anthropic",
        BackendKind::SpDaemon => "sp-daemon",
    }
}

/// Same, over an explicit list, so the shape can be checked without touching real profiles.
fn rows_of(list: &[(String, Origin, Result<Profile, ProfileError>)]) -> Vec<serde_json::Value> {
    let origin_of = |o: &Origin| match o {
        Origin::File(path) => path.display().to_string(),
        Origin::BuiltIn => "built in".to_owned(),
    };
    list.iter()
        .map(|(name, origin, loaded)| match loaded {
            Ok(p) => json!({
                "name": name,
                "origin": origin_of(origin),
                "backend": backend_name(&p.backend),
                "base_url": p.base_url,
                "model": p.model,
                "context": p.context,
                "vision": p.vision,
                "key": match &p.key {
                    None => "not needed",
                    Some(k) if k.resolve().is_ok() => "found",
                    Some(_) => "missing",
                },
            }),
            Err(e) => json!({
                "name": name,
                "origin": origin_of(origin),
                "error": e.to_string(),
            }),
        })
        .collect()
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

/// `kc harnesses`: the other harnesses a team can use as workers, and whether each is installed.
pub fn harnesses() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::current_dir().ok();
    for (name, from, loaded) in kc_config::harness::list(root.as_deref()) {
        let from = from.map_or("built in".into(), |p| p.display().to_string());
        match loaded {
            Ok(h) => {
                let found = kc_config::harness::find_program(&h.command[0])
                    .map_or(format!("{} not on PATH", h.command[0]), |p| {
                        p.display().to_string()
                    });
                println!(
                    "  {name:<14} {found}\n    {}\n    {from}",
                    h.command.join(" ")
                );
            }
            Err(e) => println!("  {name:<14} unreadable: {e}\n    {from}"),
        }
    }
    println!("\nUse one as a team's worker or reviewer: --worker harness:<name>.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    #[test]
    fn newest_tag_compares_numbers() {
        let out = "a1\trefs/tags/v0.0.9\nb2\trefs/tags/v0.0.10\nc3\trefs/tags/nightly\nd4\trefs/tags/v0.0.8\n";
        let (tag, v) = newest_tag(out).unwrap();
        assert_eq!(tag, "v0.0.10");
        assert!(Some(&v) > version("0.0.9").as_ref());
        assert_eq!(newest_tag("x\trefs/tags/latest\n"), None);
    }

    fn profile(text: &str) -> Result<Profile, ProfileError> {
        Profile::from_toml(text, Path::new("x.toml"))
    }

    /// A profile file that can't be read, as `kc profiles` would list it.
    fn unreadable(path: &Path) -> Result<Profile, ProfileError> {
        Profile::load(path)
    }

    /// The shape of `kc profiles --json`, over profiles made here, so no real profile or key is touched.
    #[test]
    fn json_rows_carry_the_fields_and_never_the_key() {
        let rows = rows_of(&[
            (
                "local".to_owned(),
                Origin::File(PathBuf::from(r"D:\profiles\local.toml")),
                profile(
                    "name='local'
backend='openai-compat'
base_url='http://127.0.0.1:8080/v1'
model='qwen4-35b'
context=131072
vision=true",
                ),
            ),
            (
                "cloud".to_owned(),
                Origin::BuiltIn,
                profile(
                    "name='cloud'
backend='anthropic'
base_url='https://api.anthropic.com'
model='claude'
context=200000
[key]
env='KC_TEST_KEY'
file='/no/such/key.txt'",
                ),
            ),
            (
                "broken".to_owned(),
                Origin::File(PathBuf::from("/profiles/broken.toml")),
                unreadable(&PathBuf::from("/profiles/broken.toml")),
            ),
        ]);

        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[0],
            json!({
                "name": "local",
                "origin": r"D:\profiles\local.toml",
                "backend": "openai-compat",
                "base_url": "http://127.0.0.1:8080/v1",
                "model": "qwen4-35b",
                "context": 131072,
                "vision": true,
                "key": "not needed",
            })
        );
        // A key that can't be resolved reads as missing; its value is nowhere in the row.
        assert_eq!(rows[1]["key"], json!("missing"));
        assert_eq!(rows[1]["backend"], json!("anthropic"));
        assert_eq!(rows[1]["origin"], json!("built in"));
        assert_eq!(rows[1]["vision"], json!(false));
        for row in &rows {
            let text = row.to_string();
            assert!(
                !text.contains("KC_TEST_KEY"),
                "the key's home leaked into {text}"
            );
        }
        // An unreadable profile keeps name and origin, and says why.
        assert_eq!(rows[2]["name"], json!("broken"));
        assert_eq!(rows[2]["origin"], json!("/profiles/broken.toml"));
        assert!(rows[2]["error"].is_string());
        assert!(rows[2].get("backend").is_none());
    }

    /// A key that resolves reads as found, without the row holding it. The key is in a file made here, so the
    /// test changes no environment variable (other tests read the environment at the same time).
    #[test]
    fn a_resolvable_key_reads_as_found() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("key.txt");
        let text = |file: &Path| {
            format!(
                "name='k'\nbackend='sp-daemon'\nbase_url='http://127.0.0.1:1'\nmodel='m'\ncontext=1\n\
                 [key]\nfile='{}'",
                file.display()
            )
        };
        let row = |p| rows_of(&[("k".to_owned(), Origin::BuiltIn, Ok(p))])[0].clone();
        assert_eq!(row(profile(&text(&key)).unwrap())["key"], json!("missing"));
        std::fs::write(&key, "sk-not-a-real-key-0123456789\n").unwrap();
        let found = row(profile(&text(&key)).unwrap());
        assert_eq!(found["key"], json!("found"));
        assert_eq!(found["backend"], json!("sp-daemon"));
        assert!(!found.to_string().contains("not-a-real-key"));
    }
}
