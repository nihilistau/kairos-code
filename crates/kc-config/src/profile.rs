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
        let text = std::fs::read_to_string(path).map_err(|source| ProfileError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(key_in_text(&text).unwrap_or_else(|| text.trim()).to_owned())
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

/// Finds a profile by path or by name. Names are looked up as `<name>.toml` in `$KC_PROFILES`,
/// `./profiles`, and `profiles/` next to the binary or up to three levels above it (so `target/release/kc`
/// finds the repo's profiles).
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
