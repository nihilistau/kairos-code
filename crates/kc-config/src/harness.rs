//! Other agent harnesses (Claude Code, pi, Codex, opencode) that a team can use as workers.
//!
//! A harness is a command line that takes a brief and prints a report. Its file says how to call it:
//!
//! ```toml
//! command = ["claude", "-p", "--output-format", "json"]   # {brief} or {brief_file} where the brief goes;
//! output = "json"                                         # with neither, the brief goes in on stdin
//! [json]                                                  # for output = "json": where the fields are
//! result = "result"
//! cost = "total_cost_usd"
//! ```
//!
//! Files in the project's `.kc/harnesses/` and `~/.kairos-code/harnesses/` (named `<name>.toml`) come
//! before the built-in ones of the same name.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Harness {
    /// Filled from the file name.
    #[serde(skip)]
    pub name: String,
    /// The program and its arguments. `{brief}` is replaced by the brief, `{brief_file}` by the path of a
    /// file holding it; with neither, the brief goes in on stdin.
    pub command: Vec<String>,
    #[serde(default)]
    pub output: Output,
    /// For `output = "json"`: dotted paths to the fields of the final JSON object.
    #[serde(default)]
    pub json: JsonFields,
    /// Extra environment variables for the process.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Variables not passed on to the process; a trailing `*` matches a prefix. For a harness that kc may
    /// itself be run from (Claude Code sets `CLAUDECODE`, `CLAUDE_CODE_*` and more for its children, and a
    /// `claude` that inherits them skips its own login).
    #[serde(default)]
    pub env_remove: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Output {
    /// stdout is the report.
    #[default]
    Text,
    /// The last JSON object on stdout holds the report and the numbers.
    Json,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct JsonFields {
    pub result: Option<String>,
    /// A boolean that is true when the run failed.
    pub error: Option<String>,
    pub cost: Option<String>,
    pub input_tokens: Option<String>,
    pub output_tokens: Option<String>,
    pub turns: Option<String>,
}

/// How the brief reaches the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptVia {
    Stdin,
    Arg,
    File,
}

impl Harness {
    pub fn from_toml(name: &str, text: &str) -> Result<Self, String> {
        let mut h: Harness = toml::from_str(text).map_err(|e| format!("harness {name}: {e}"))?;
        if h.command.is_empty() {
            return Err(format!("harness {name}: command is empty"));
        }
        h.name = name.to_owned();
        Ok(h)
    }

    pub fn prompt_via(&self) -> PromptVia {
        if self.command.iter().any(|a| a.contains("{brief_file}")) {
            PromptVia::File
        } else if self.command.iter().any(|a| a.contains("{brief}")) {
            PromptVia::Arg
        } else {
            PromptVia::Stdin
        }
    }

    /// Whether `env_remove` drops the variable `name`.
    pub fn removes(&self, name: &str) -> bool {
        self.env_remove.iter().any(|p| match p.strip_suffix('*') {
            Some(prefix) => name.starts_with(prefix),
            None => name == p,
        })
    }

    /// The command line with the placeholders filled in.
    pub fn args(&self, brief: &str, brief_file: &Path) -> Vec<String> {
        let file = brief_file.to_string_lossy();
        self.command
            .iter()
            .map(|a| a.replace("{brief_file}", &file).replace("{brief}", brief))
            .collect()
    }
}

const BUILT_IN: &[(&str, &str)] = &[
    (
        "claude-code",
        include_str!("../../../harnesses/claude-code.toml"),
    ),
    ("codex", include_str!("../../../harnesses/codex.toml")),
    ("opencode", include_str!("../../../harnesses/opencode.toml")),
    ("pi", include_str!("../../../harnesses/pi.toml")),
];

/// Where harness files are looked for, before the built-in ones.
pub fn dirs(root: Option<&Path>) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(r) = root {
        v.push(r.join(".kc").join("harnesses"));
    }
    if let Some(u) = crate::settings::Settings::user_dir() {
        v.push(u.join("harnesses"));
    }
    v
}

/// The harness called `name`: from a file in [`dirs`], else built in. None if there is none.
pub fn named(name: &str, root: Option<&Path>) -> Option<Result<Harness, String>> {
    for d in dirs(root) {
        let p = d.join(format!("{name}.toml"));
        if let Ok(text) = std::fs::read_to_string(&p) {
            return Some(
                Harness::from_toml(name, &text).map_err(|e| format!("{}: {e}", p.display())),
            );
        }
    }
    BUILT_IN
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(n, text)| Harness::from_toml(n, text))
}

/// Every harness by name, with where it comes from (a file path, or None for built in).
pub fn list(root: Option<&Path>) -> Vec<(String, Option<PathBuf>, Result<Harness, String>)> {
    let mut out: Vec<(String, Option<PathBuf>, Result<Harness, String>)> = Vec::new();
    for d in dirs(root) {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .collect();
        paths.sort();
        for p in paths {
            let name = p
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if !out.iter().any(|(n, _, _)| *n == name) {
                let h = std::fs::read_to_string(&p)
                    .map_err(|e| e.to_string())
                    .and_then(|t| Harness::from_toml(&name, &t));
                out.push((name, Some(p), h));
            }
        }
    }
    for (n, text) in BUILT_IN {
        if !out.iter().any(|(m, _, _)| m == n) {
            out.push(((*n).to_owned(), None, Harness::from_toml(n, text)));
        }
    }
    out
}

/// The program on PATH, as a full path, trying `PATHEXT`'s extensions on Windows (so `claude` finds
/// `claude.cmd`). A name with a path separator is taken as it is, if it exists.
pub fn find_program(name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.components().count() > 1 {
        return p.is_file().then(|| p.to_path_buf());
    }
    let exts: Vec<String> = if cfg!(windows) {
        // PATHEXT first: pi and npm put an extensionless shell script beside `pi.cmd`, and Windows can't
        // start the script. The bare name only when it already has an extension (`claude.exe`).
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
        let mut v: Vec<String> = pathext
            .split(';')
            .filter(|e| !e.is_empty())
            .map(str::to_owned)
            .collect();
        if p.extension().is_some() {
            v.insert(0, String::new());
        }
        v
    } else {
        vec![String::new()]
    };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let c = dir.join(format!("{name}{ext}"));
            if c.is_file() {
                return Some(c);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_ins_parse_and_say_how_the_brief_goes_in() {
        let all = list(None);
        let names: Vec<&str> = all.iter().map(|(n, _, _)| n.as_str()).collect();
        for n in ["claude-code", "codex", "opencode", "pi"] {
            assert!(names.contains(&n), "{names:?}");
        }
        let get = |n: &str| named(n, None).unwrap().unwrap();
        let c = get("claude-code");
        assert_eq!(c.output, Output::Json);
        assert_eq!(c.json.cost.as_deref(), Some("total_cost_usd"));
        assert_eq!(c.prompt_via(), PromptVia::Stdin);
        assert_eq!(get("opencode").prompt_via(), PromptVia::File);
        assert_eq!(get("pi").output, Output::Text);
        assert!(c.removes("CLAUDECODE") && c.removes("CLAUDE_CODE_ENTRYPOINT"));
        assert!(
            c.removes("ANTHROPIC_BASE_URL")
                && !c.removes("ANTHROPIC_API_KEY")
                && !c.removes("PATH")
        );
        assert!(named("nope", None).is_none());
    }

    #[test]
    fn placeholders_and_files_first() {
        let h = Harness::from_toml(
            "x",
            "command = [\"tool\", \"--msg={brief}\", \"-f\", \"{brief_file}\"]",
        )
        .unwrap();
        assert_eq!(
            h.args("do it", Path::new("/t/brief.md")),
            ["tool", "--msg=do it", "-f", "/t/brief.md"]
        );
        assert!(Harness::from_toml("x", "command = []").is_err());
        assert!(Harness::from_toml("x", "command = [\"a\"]\nbogus = 1").is_err());

        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".kc/harnesses")).unwrap();
        std::fs::write(
            d.path().join(".kc/harnesses/pi.toml"),
            "command = [\"pi\", \"--print\", \"--model\", \"sonnet\"]",
        )
        .unwrap();
        let pi = named("pi", Some(d.path())).unwrap().unwrap();
        assert_eq!(pi.command[3], "sonnet");
        let listed = list(Some(d.path()));
        let (_, from, _) = listed.iter().find(|(n, _, _)| n == "pi").unwrap();
        assert!(from.is_some());
    }

    #[test]
    fn finds_programs_on_path() {
        let sh = if cfg!(windows) { "cmd" } else { "sh" };
        assert!(find_program(sh).is_some());
        assert!(find_program("surely-not-a-program-kc").is_none());
    }
}
