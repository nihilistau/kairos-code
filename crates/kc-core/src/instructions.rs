//! The project instructions file: `KAIROS.md`, falling back to `CLAUDE.md`, then `AGENTS.md`.
//!
//! It goes into the system prompt once, at the start of a session, so it is part of the cached prefix and
//! costs prefill only on the first request. Changing it mid-session has no effect until the next session.

use std::path::Path;

pub const NAMES: [&str; 3] = ["KAIROS.md", "CLAUDE.md", "AGENTS.md"];

/// Longest instructions file taken whole; beyond this the head and tail are kept. About 4k tokens, so a
/// big file can't silently double the fixed prefix.
pub const MAX_CHARS: usize = 12_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instructions {
    /// File name it came from.
    pub file: String,
    pub text: String,
}

/// The first instructions file found in `root`, or None.
pub fn find(root: &Path) -> Option<Instructions> {
    NAMES.iter().find_map(|n| {
        let text = std::fs::read_to_string(root.join(n)).ok()?;
        let text = text.trim();
        (!text.is_empty()).then(|| Instructions {
            file: (*n).to_owned(),
            text: kc_tools::clip(text, MAX_CHARS),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kairos_md_wins_then_fallbacks() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(find(d.path()), None);
        std::fs::write(d.path().join("AGENTS.md"), "agents").unwrap();
        assert_eq!(find(d.path()).unwrap().file, "AGENTS.md");
        std::fs::write(d.path().join("CLAUDE.md"), "claude").unwrap();
        assert_eq!(find(d.path()).unwrap().text, "claude");
        std::fs::write(d.path().join("KAIROS.md"), "  \n").unwrap();
        assert_eq!(find(d.path()).unwrap().file, "CLAUDE.md");
        std::fs::write(d.path().join("KAIROS.md"), "kairos").unwrap();
        assert_eq!(find(d.path()).unwrap().file, "KAIROS.md");
    }
}
