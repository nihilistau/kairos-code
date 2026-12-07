//! MCP server configuration, in the `.mcp.json` format Claude Code uses:
//!
//! ```json
//! {"mcpServers": {
//!   "blender": {"command": "uvx", "args": ["blender-mcp"], "env": {"KEY": "${BLENDER_KEY}"}},
//!   "docs": {"type": "http", "url": "https://example.com/mcp", "headers": {"Authorization": "Bearer ${TOKEN}"}}
//! }}
//! ```
//!
//! Files are read in order (user, project, then any given on the command line); a later entry with the same
//! name replaces an earlier one. `${VAR}` and `${VAR:-default}` expand from the environment, so keys stay out
//! of the files.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct ServerConfig {
    pub name: String,
    pub transport: Transport,
    /// Per request.
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Transport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
struct File {
    #[serde(rename = "mcpServers", default)]
    mcp_servers: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "type")]
    kind: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    cwd: Option<String>,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    /// Seconds per request.
    timeout: Option<u64>,
    #[serde(default)]
    disabled: bool,
}

/// What the config files hold: the servers to start, in name order, and anything that was skipped.
#[derive(Debug, Default)]
pub struct Loaded {
    pub servers: Vec<ServerConfig>,
    pub warnings: Vec<String>,
}

/// Reads `<user_dir>/mcp.json`, `<root>/.mcp.json` and `extra`, in that order. Missing files are fine.
pub fn load(root: &Path, user_dir: Option<&Path>, extra: &[PathBuf]) -> Loaded {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(u) = user_dir {
        files.push(u.join("mcp.json"));
    }
    files.push(root.join(".mcp.json"));
    files.extend(extra.iter().cloned());
    let mut entries: BTreeMap<String, (Entry, PathBuf)> = BTreeMap::new();
    let mut out = Loaded::default();
    for f in files {
        let text = match std::fs::read_to_string(&f) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                out.warnings.push(format!("{}: {e}", f.display()));
                continue;
            }
        };
        match serde_json::from_str::<File>(&text) {
            Ok(file) => {
                let dir = f.parent().unwrap_or(root).to_path_buf();
                for (name, e) in file.mcp_servers {
                    entries.insert(name, (e, dir.clone()));
                }
            }
            Err(e) => out.warnings.push(format!("{}: {e}", f.display())),
        }
    }
    for (name, (e, dir)) in entries {
        if e.disabled {
            continue;
        }
        match to_config(&name, e, &dir) {
            Ok(c) => out.servers.push(c),
            Err(err) => out.warnings.push(format!("MCP server {name}: {err}")),
        }
    }
    out
}

/// Parses one file's text (for tests and `--mcp-config` checks); `dir` resolves a relative `cwd`.
pub fn parse(text: &str, dir: &Path) -> Result<Vec<ServerConfig>, String> {
    let file: File = serde_json::from_str(text).map_err(|e| e.to_string())?;
    file.mcp_servers
        .into_iter()
        .filter(|(_, e)| !e.disabled)
        .map(|(name, e)| to_config(&name, e, dir))
        .collect()
}

fn to_config(name: &str, e: Entry, dir: &Path) -> Result<ServerConfig, String> {
    let timeout = e.timeout.map_or(DEFAULT_TIMEOUT, Duration::from_secs);
    let pairs = |m: BTreeMap<String, String>| -> Result<Vec<(String, String)>, String> {
        m.into_iter().map(|(k, v)| Ok((k, expand(&v)?))).collect()
    };
    let kind = e
        .kind
        .as_deref()
        .unwrap_or(if e.url.is_some() { "http" } else { "stdio" });
    let transport = match kind {
        "stdio" => Transport::Stdio {
            command: expand(e.command.as_deref().ok_or("no command")?)?,
            args: e.args.iter().map(|a| expand(a)).collect::<Result<_, _>>()?,
            env: pairs(e.env)?,
            cwd: e.cwd.map(|c| dir.join(c)),
        },
        // "sse" is the older HTTP transport; servers that speak it mostly accept streamable HTTP POSTs too.
        "http" | "streamable-http" | "sse" => Transport::Http {
            url: expand(e.url.as_deref().ok_or("no url")?)?,
            headers: pairs(e.headers)?,
        },
        other => return Err(format!("unknown type {other:?}")),
    };
    Ok(ServerConfig {
        name: name.to_owned(),
        transport,
        timeout,
    })
}

/// Expands `${VAR}` and `${VAR:-default}` from the environment.
pub fn expand(s: &str) -> Result<String, String> {
    expand_with(s, |k| std::env::var(k).ok())
}

fn expand_with(s: &str, get: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let after = &rest[i + 2..];
        let end = after
            .find('}')
            .ok_or_else(|| format!("unclosed ${{ in {s:?}"))?;
        let inner = &after[..end];
        let (var, default) = match inner.split_once(":-") {
            Some((v, d)) => (v, Some(d)),
            None => (inner, None),
        };
        match (get(var), default) {
            (Some(v), _) => out.push_str(&v),
            (None, Some(d)) => out.push_str(d),
            (None, None) => return Err(format!("environment variable {var} is not set")),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_transports() {
        let c = parse(
            r#"{"mcpServers": {
                "b": {"type": "http", "url": "http://localhost:9/mcp", "headers": {"X": "y"}, "timeout": 5},
                "a": {"command": "uvx", "args": ["thing", "--flag"], "cwd": "sub", "env": {"K": "v"}},
                "off": {"command": "x", "disabled": true}
            }}"#,
            Path::new("/base"),
        )
        .unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "a");
        assert_eq!(
            c[0].transport,
            Transport::Stdio {
                command: "uvx".into(),
                args: vec!["thing".into(), "--flag".into()],
                env: vec![("K".into(), "v".into())],
                cwd: Some(Path::new("/base").join("sub")),
            }
        );
        assert_eq!(c[0].timeout, DEFAULT_TIMEOUT);
        assert_eq!(
            c[1].transport,
            Transport::Http {
                url: "http://localhost:9/mcp".into(),
                headers: vec![("X".into(), "y".into())],
            }
        );
        assert_eq!(c[1].timeout, Duration::from_secs(5));
    }

    #[test]
    fn expands_variables() {
        let get = |k: &str| (k == "SET").then(|| "val".to_owned());
        assert_eq!(expand_with("a${SET}b", get).unwrap(), "avalb");
        assert_eq!(expand_with("${NOPE:-dflt}", get).unwrap(), "dflt");
        assert_eq!(expand_with("${SET:-dflt}", get).unwrap(), "val");
        assert!(expand_with("${NOPE}", get).is_err());
        assert!(expand_with("${SET", get).is_err());
        assert_eq!(expand_with("plain", get).unwrap(), "plain");
    }

    #[test]
    fn later_files_replace_earlier_entries() {
        let user = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            user.path().join("mcp.json"),
            r#"{"mcpServers": {"x": {"command": "one"}, "y": {"command": "keep"}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.path().join(".mcp.json"),
            r#"{"mcpServers": {"x": {"command": "two"}, "z": {"url": "${KC_TEST_UNSET_VAR}"}}}"#,
        )
        .unwrap();
        let l = load(root.path(), Some(user.path()), &[]);
        let names: Vec<_> = l.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["x", "y"]);
        assert!(
            matches!(&l.servers[0].transport, Transport::Stdio { command, .. } if command == "two")
        );
        assert_eq!(l.warnings.len(), 1, "{:?}", l.warnings);
        assert!(l.warnings[0].contains("KC_TEST_UNSET_VAR"));
    }
}
