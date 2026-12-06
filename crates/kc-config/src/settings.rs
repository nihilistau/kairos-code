//! Settings files: permission mode and allow / ask / deny rules.
//!
//! Read from, lowest precedence first: user (`~/.kairos-code/settings.toml`), project
//! (`<root>/.kc/settings.toml`), local (`<root>/.kc/settings.local.toml`, meant to stay out of git), then
//! command-line flags. The mode comes from the highest source that sets one. Rules from every source are
//! pooled; when rules disagree, deny beats ask beats allow, whatever their source.
//!
//! ```toml
//! [permissions]
//! mode = "accept-edits"
//! allow = ["Shell(cargo test:*)", "Read(~/notes/**)"]
//! ask = ["Edit(Cargo.toml)"]
//! deny = ["Shell(git push:*)", "Read(**/.env)"]
//! ```

use serde::Deserialize;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Reads inside the project are allowed; writes, commands and reads elsewhere ask.
    #[default]
    Default,
    /// As default, but edits inside the project are allowed.
    AcceptEdits,
    /// Read-only: writes and commands are denied.
    Plan,
    /// Everything allowed. Only honoured with `--yolo`, for sandboxed runs.
    Bypass,
}

impl std::str::FromStr for Mode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "default" => Ok(Self::Default),
            "accept-edits" => Ok(Self::AcceptEdits),
            "plan" => Ok(Self::Plan),
            "bypass" => Ok(Self::Bypass),
            _ => Err(format!(
                "unknown mode {s:?} (default, accept-edits, plan, bypass)"
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    User,
    Project,
    Local,
    Flag,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::User => "user settings",
            Self::Project => "project settings",
            Self::Local => "local settings",
            Self::Flag => "command line",
        })
    }
}

/// `Tool` or `Tool(pattern)`. Tool names: Read (also covers Glob and Grep), Edit (covers Write), Shell, Todo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub tool: String,
    pub pattern: Option<String>,
    pub source: Source,
}

impl Rule {
    pub fn parse(text: &str, source: Source) -> Result<Self, SettingsError> {
        let t = text.trim();
        let (tool, pattern) = match t.split_once('(') {
            Some((tool, rest)) => {
                let inner = rest
                    .strip_suffix(')')
                    .ok_or_else(|| SettingsError::Rule(text.to_owned()))?;
                (tool.trim(), Some(inner.trim().to_owned()))
            }
            None => (t, None),
        };
        if tool.is_empty() || !tool.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(SettingsError::Rule(text.to_owned()));
        }
        Ok(Self {
            tool: tool.to_owned(),
            pattern: pattern.filter(|p| !p.is_empty() && p != "*"),
            source,
        })
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.pattern {
            Some(p) => write!(f, "{}({p})", self.tool),
            None => f.write_str(&self.tool),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("reading {0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("parsing {0}: {1}")]
    Parse(PathBuf, toml::de::Error),
    #[error("bad permission rule {0:?}: expected Tool or Tool(pattern)")]
    Rule(String),
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    permissions: Section,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Section {
    mode: Option<Mode>,
    #[serde(default)]
    allow: Vec<String>,
    #[serde(default)]
    ask: Vec<String>,
    #[serde(default)]
    deny: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub mode: Mode,
    pub mode_source: Option<Source>,
    pub allow: Vec<Rule>,
    pub ask: Vec<Rule>,
    pub deny: Vec<Rule>,
    /// Settings files that were found and read.
    pub files: Vec<PathBuf>,
}

impl Settings {
    /// Reads the user, project and local files that exist.
    pub fn load(root: &Path, user_dir: Option<&Path>) -> Result<Self, SettingsError> {
        let mut s = Self::default();
        if let Some(u) = user_dir {
            s.read(&u.join("settings.toml"), Source::User)?;
        }
        s.read(&root.join(".kc/settings.toml"), Source::Project)?;
        s.read(&root.join(".kc/settings.local.toml"), Source::Local)?;
        Ok(s)
    }

    /// `~/.kairos-code`, or `$KC_HOME`.
    pub fn user_dir() -> Option<PathBuf> {
        if let Some(h) = std::env::var_os("KC_HOME") {
            return Some(PathBuf::from(h));
        }
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        Some(PathBuf::from(home).join(".kairos-code"))
    }

    fn read(&mut self, path: &Path, source: Source) -> Result<(), SettingsError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(SettingsError::Io(path.to_owned(), e)),
        };
        let f: File =
            toml::from_str(&text).map_err(|e| SettingsError::Parse(path.to_owned(), e))?;
        self.apply(f.permissions, source)?;
        self.files.push(path.to_owned());
        Ok(())
    }

    fn apply(&mut self, p: Section, source: Source) -> Result<(), SettingsError> {
        if let Some(m) = p.mode {
            self.mode = m;
            self.mode_source = Some(source);
        }
        for (list, into) in [
            (p.allow, &mut self.allow),
            (p.ask, &mut self.ask),
            (p.deny, &mut self.deny),
        ] {
            for r in list {
                into.push(Rule::parse(&r, source)?);
            }
        }
        Ok(())
    }

    /// Command-line flags: the highest precedence.
    pub fn add_flags(
        &mut self,
        mode: Option<Mode>,
        allow: &[String],
        ask: &[String],
        deny: &[String],
    ) -> Result<(), SettingsError> {
        self.apply(
            Section {
                mode,
                allow: allow.to_vec(),
                ask: ask.to_vec(),
                deny: deny.to_vec(),
            },
            Source::Flag,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_parse() {
        let r = Rule::parse("Shell(cargo test:*)", Source::Flag).unwrap();
        assert_eq!(
            (r.tool.as_str(), r.pattern.as_deref()),
            ("Shell", Some("cargo test:*"))
        );
        assert_eq!(Rule::parse("Edit", Source::Flag).unwrap().pattern, None);
        assert_eq!(Rule::parse("Read(*)", Source::Flag).unwrap().pattern, None);
        assert!(Rule::parse("Shell(oops", Source::Flag).is_err());
        assert!(Rule::parse("(x)", Source::Flag).is_err());
    }

    #[test]
    fn files_layer_and_flags_win_for_mode() {
        let dir = std::env::temp_dir().join(format!("kc-settings-{}", std::process::id()));
        let user = dir.join("user");
        std::fs::create_dir_all(dir.join(".kc")).unwrap();
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(
            user.join("settings.toml"),
            "[permissions]\nmode = \"plan\"\nallow = [\"Shell(git status)\"]\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(".kc/settings.toml"),
            "[permissions]\nmode = \"accept-edits\"\ndeny = [\"Shell(git push:*)\"]\n",
        )
        .unwrap();
        let mut s = Settings::load(&dir, Some(&user)).unwrap();
        assert_eq!(
            (s.mode, s.mode_source),
            (Mode::AcceptEdits, Some(Source::Project))
        );
        assert_eq!(s.files.len(), 2);
        s.add_flags(Some(Mode::Default), &["Read".into()], &[], &[])
            .unwrap();
        assert_eq!((s.mode, s.mode_source), (Mode::Default, Some(Source::Flag)));
        assert_eq!((s.allow.len(), s.deny.len()), (2, 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unknown_keys_fail() {
        let e = toml::from_str::<File>("[permissions]\nalow = []\n");
        assert!(e.is_err());
    }
}
