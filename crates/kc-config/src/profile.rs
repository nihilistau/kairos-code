//! Model profiles: one TOML file per model/backend in `profiles/`.

use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("no profile named {0:?} (looked in: {1})")]
    NotFound(String, String),
    #[error("no API key: env var {0:?} is unset and the profile names no key file")]
    NoKey(String),
    #[error("parsing {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    /// Any OpenAI-compatible `/v1/chat/completions` server: llama-server, LM Studio, OpenRouter.
    OpenaiCompat,
    /// Anthropic Messages API.
    Anthropic,
    /// The kairos-engine sp-daemon.
    SpDaemon,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub backend: BackendKind,
    pub base_url: String,
    pub model: String,
    /// Request flavour for `openai-compat` backends; inferred from `base_url` when absent.
    #[serde(default)]
    pub dialect: Option<Dialect>,
    /// Context window the server is running with, in tokens.
    pub context: u32,
    /// Where the API key is read from at runtime. The key itself never goes in a profile.
    #[serde(default)]
    pub key: Option<KeySource>,
    #[serde(default)]
    pub reasoning: Reasoning,
    #[serde(default)]
    pub sampler: Sampler,
    /// Known quirks, free text, for people and for later per-model handling.
    #[serde(default)]
    pub quirks: Vec<String>,
    /// The model reads images, so it can answer `desktop_look` itself when no `--vision` profile is given.
    #[serde(default)]
    pub vision: bool,
    /// Slots the llama-server runs (`--parallel`). With more than one, team agents take a slot each and
    /// up to this many requests run at once.
    #[serde(default = "one")]
    pub slots: u32,
}

fn one() -> u32 {
    1
}

/// What an `openai-compat` server understands beyond the base API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Dialect {
    /// llama.cpp's server: `chat_template_kwargs`, `thinking_budget_tokens`, `timings`, `cache_prompt`.
    LlamaServer,
    /// OpenRouter: `reasoning: {max_tokens | enabled}`, `usage: {include}`, cost in usage.
    Openrouter,
    /// Anything else (LM Studio, vLLM...): no reasoning controls, budget enforced client-side.
    Generic,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeySource {
    /// File holding the key (the first key-looking token is used).
    pub file: Option<PathBuf>,
    /// Environment variable holding the key; wins over `file` when set.
    pub env: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reasoning {
    /// Thinking on by default.
    #[serde(default)]
    pub thinking: bool,
    /// Cap on reasoning tokens when thinking is on.
    pub budget: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sampler {
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub top_k: Option<u32>,
    pub min_p: Option<f32>,
    pub max_tokens: Option<u32>,
}

impl KeySource {
    /// Reads the key: the env var if it is set and non-empty, else the file. A file may hold other text;
    /// the first token that looks like a key (`sk-...`) wins, otherwise the trimmed contents.
    pub fn resolve(&self) -> Result<String, ProfileError> {
        if let Some(var) = &self.env
            && let Ok(v) = std::env::var(var)
            && !v.trim().is_empty()
        {
            return Ok(v.trim().to_owned());
        }
        let Some(path) = &self.file else {
            return Err(ProfileError::NoKey(self.env.clone().unwrap_or_default()));
        };
        let path = expand_home(path);
        let text = std::fs::read_to_string(&path).map_err(|source| ProfileError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(key_in_text(&text).unwrap_or_else(|| text.trim()).to_owned())
    }
}

/// `~/x` (or `~\x`) under the home folder; other paths as they are.
fn expand_home(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\"));
    match (
        rest,
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")),
    ) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => path.to_owned(),
    }
}

fn key_in_text(text: &str) -> Option<&str> {
    text.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '=')
        .find(|t| t.starts_with("sk-") && t.len() > 12)
}

impl Profile {
    /// The dialect to speak: the explicit one, else guessed from the URL (OpenRouter by host, local
    /// servers as llama-server since that is what runs here).
    pub fn dialect(&self) -> Dialect {
        if let Some(d) = self.dialect {
            return d;
        }
        let url = self.base_url.to_ascii_lowercase();
        if url.contains("openrouter.ai") {
            Dialect::Openrouter
        } else if url.contains("127.0.0.1") || url.contains("localhost") {
            Dialect::LlamaServer
        } else {
            Dialect::Generic
        }
    }

    pub fn from_toml(text: &str, path: &Path) -> Result<Self, ProfileError> {
        toml::from_str(text).map_err(|source| ProfileError::Parse {
            path: path.to_owned(),
            source,
        })
    }

    pub fn load(path: &Path) -> Result<Self, ProfileError> {
        let text = std::fs::read_to_string(path).map_err(|source| ProfileError::Io {
            path: path.to_owned(),
            source,
        })?;
        Self::from_toml(&text, path)
    }
}

/// The repo's `profiles/`, compiled in, so a lone `kc` binary has them. A file of the same name on disk wins.
pub const BUILT_IN: &[(&str, &str)] = &[
    (
        "openrouter-deepseek-v4.1-flash",
        include_str!("../../../profiles/openrouter-deepseek-v4.1-flash.toml"),
    ),
    (
        "openrouter-glm-5.3",
        include_str!("../../../profiles/openrouter-glm-5.3.toml"),
    ),
    (
        "openrouter-mimo-v2.6-pro",
        include_str!("../../../profiles/openrouter-mimo-v2.6-pro.toml"),
    ),
    (
        "openrouter-qwen4-35b-a3b",
        include_str!("../../../profiles/openrouter-qwen4-35b-a3b.toml"),
    ),
    (
        "qwen4-35b-engine",
        include_str!("../../../profiles/qwen4-35b-engine.toml"),
    ),
    (
        "qwen4-35b-local-anthropic",
        include_str!("../../../profiles/qwen4-35b-local-anthropic.toml"),
    ),
    (
        "qwen4-35b-local-2slots",
        include_str!("../../../profiles/qwen4-35b-local-2slots.toml"),
    ),
    (
        "qwen4-35b-local",
        include_str!("../../../profiles/qwen4-35b-local.toml"),
    ),
];

/// The profile kc uses when neither `-P` nor `$KC_PROFILE` names one: the local model on
/// kairos-code-engine. `qwen4-35b-local` (llama-server) is the fallback.
pub const DEFAULT: &str = "qwen4-35b-local";

/// A profile by path or name: from disk when [`find`] finds it, else built in.
pub fn named(name_or_path: &str) -> Result<Profile, ProfileError> {
    match find(name_or_path) {
        Ok(path) => Profile::load(&path),
        Err(not_found) => {
            let name = name_or_path.strip_suffix(".toml").unwrap_or(name_or_path);
            match BUILT_IN.iter().find(|(n, _)| *n == name) {
                Some((n, text)) => Profile::from_toml(text, Path::new(&format!("(built in) {n}"))),
                None => Err(not_found),
            }
        }
    }
}

/// Where a listed profile comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    File(PathBuf),
    BuiltIn,
}

/// Every profile `named` can load, by name; the first found of a name wins, as in [`named`].
pub fn list() -> Vec<(String, Origin, Result<Profile, ProfileError>)> {
    let mut out: Vec<(String, Origin, Result<Profile, ProfileError>)> = Vec::new();
    let seen = |out: &Vec<(String, Origin, Result<Profile, ProfileError>)>, n: &str| {
        out.iter().any(|(m, _, _)| m == n)
    };
    for dir in search_dirs() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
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
            if !seen(&out, &name) {
                let loaded = Profile::load(&p);
                out.push((name, Origin::File(p), loaded));
            }
        }
    }
    for (name, text) in BUILT_IN {
        if !seen(&out, name) {
            let loaded = Profile::from_toml(text, Path::new(name));
            out.push(((*name).to_owned(), Origin::BuiltIn, loaded));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Finds a profile file by path or by name. Names are looked up as `<name>.toml` in `$KC_PROFILES`,
/// `./profiles`, `~/.kairos-code/profiles`, and `profiles/` next to the binary or up to three levels above
/// it (so `target/release/kc` finds the repo's profiles). [`named`] falls back to the built-in ones.
pub fn find(name_or_path: &str) -> Result<PathBuf, ProfileError> {
    let direct = Path::new(name_or_path);
    if direct.is_file() {
        return Ok(direct.to_owned());
    }
    let file = if name_or_path.ends_with(".toml") {
        name_or_path.to_owned()
    } else {
        format!("{name_or_path}.toml")
    };
    let dirs = search_dirs();
    for dir in &dirs {
        let candidate = dir.join(&file);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let looked = dirs
        .iter()
        .map(|d| d.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(ProfileError::NotFound(name_or_path.to_owned(), looked))
}

fn search_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(d) = std::env::var_os("KC_PROFILES") {
        dirs.push(PathBuf::from(d));
    }
    dirs.push(PathBuf::from("profiles"));
    if let Some(home) = crate::settings::Settings::user_dir() {
        dirs.push(home.join("profiles"));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        for _ in 0..4 {
            let Some(d) = dir else { break };
            dirs.push(d.join("profiles"));
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profiles_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../profiles")
    }

    #[test]
    fn every_shipped_profile_parses() {
        let mut n = 0;
        for entry in std::fs::read_dir(profiles_dir()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "toml") {
                let p = Profile::load(&path).unwrap_or_else(|e| panic!("{e}"));
                assert!(p.context > 0, "{}: context", path.display());
                n += 1;
            }
        }
        assert!(
            n >= 2,
            "expected the local and OpenRouter profiles, found {n}"
        );
    }

    #[test]
    fn built_in_profiles_are_the_shipped_ones() {
        let mut on_disk: Vec<String> = std::fs::read_dir(profiles_dir())
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
            .collect();
        on_disk.sort();
        let mut built_in: Vec<String> = BUILT_IN.iter().map(|(n, _)| (*n).to_owned()).collect();
        built_in.sort();
        assert_eq!(built_in, on_disk, "add new profiles to BUILT_IN");
        for (name, text) in BUILT_IN {
            let p = Profile::from_toml(text, Path::new(name)).unwrap();
            assert_eq!(&p.name, name, "a profile's name is its file name");
        }
        assert!(named("qwen4-35b-local").is_ok());
        assert!(matches!(
            named("no-such-profile"),
            Err(ProfileError::NotFound(..))
        ));
    }

    #[test]
    fn dialect_is_inferred_from_the_url() {
        let p = |url: &str| {
            Profile::from_toml(
                &format!(
                    "name='x'
backend='openai-compat'
base_url='{url}'
model='m'
context=1"
                ),
                Path::new("x.toml"),
            )
            .unwrap()
            .dialect()
        };
        assert_eq!(p("https://openrouter.ai/api/v1"), Dialect::Openrouter);
        assert_eq!(p("http://127.0.0.1:8080"), Dialect::LlamaServer);
        assert_eq!(p("http://10.0.0.5:1234"), Dialect::Generic);
    }

    #[test]
    fn key_is_found_inside_other_text() {
        assert_eq!(
            key_in_text(
                "OpenRouter key:
  sk-or-v1-abcdef123456  (personal)
"
            ),
            Some("sk-or-v1-abcdef123456")
        );
        assert_eq!(key_in_text("nothing here"), None);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let text = r#"
            name = "x"
            backend = "openai-compat"
            base_url = "http://127.0.0.1:8080"
            model = "m"
            context = 1
            contxt = 2
        "#;
        assert!(Profile::from_toml(text, Path::new("x.toml")).is_err());
    }
}
