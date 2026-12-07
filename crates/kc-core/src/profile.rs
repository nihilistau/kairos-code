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

impl Profile {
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
