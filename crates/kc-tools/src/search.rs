use crate::{Access, Ctx, Tool, ToolResult, arg_str, arg_u64};
use globset::{Glob as GlobPat, GlobMatcher};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const MAX_RESULTS: usize = 200;

fn matcher(pattern: &str) -> Result<GlobMatcher, String> {
    globset::GlobBuilder::new(pattern)
        .literal_separator(false)
        .case_insensitive(cfg!(windows))
        .build()
        .map(|g: GlobPat| g.compile_matcher())
        .map_err(|e| format!("bad glob {pattern:?}: {e}"))
}

/// Files under `base`, respecting .gitignore, skipping hidden folders.
fn walk(base: &Path) -> impl Iterator<Item = PathBuf> {
    ignore::WalkBuilder::new(base)
        .hidden(true)
        .git_ignore(true)
        .require_git(false)
        .build()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .map(ignore::DirEntry::into_path)
}

fn rel(p: &Path, base: &Path) -> String {
    p.strip_prefix(base)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

pub struct Glob;

impl Tool for Glob {
    fn name(&self) -> &'static str {
        "glob"
    }
    fn description(&self) -> &'static str {
        "Find files by glob pattern, e.g. **/*.py or src/**/test_*.rs. Respects .gitignore."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "pattern": {"type": "string"},
            "path": {"type": "string", "description": "folder to search (default: project root)"}
        }, "required": ["pattern"]})
    }
    fn access(&self) -> Access {
        Access::Read
    }
    fn subject(&self, args: &Value) -> Option<String> {
        Some(
            args.get("path")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_owned(),
        )
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let m = matcher(arg_str(args, "pattern")?)?;
        let base = ctx.resolve(args.get("path").and_then(Value::as_str).unwrap_or("."));
        let mut hits: Vec<String> = walk(&base)
            .map(|p| rel(&p, &base))
            .filter(|r| m.is_match(r))
            .collect();
        hits.sort();
        if hits.is_empty() {
            return Ok("no files match".into());
        }
        let n = hits.len();
        hits.truncate(MAX_RESULTS);
        let mut out = hits.join("\n");
        if n > MAX_RESULTS {
            let _ = write!(out, "\n[{} more not shown]", n - MAX_RESULTS);
        }
        Ok(out)
    }
}

pub struct Grep;

impl Tool for Grep {
    fn name(&self) -> &'static str {
        "grep"
    }
    fn description(&self) -> &'static str {
        "Search file contents with a regex. Returns path:line:text. Narrow with glob (e.g. *.py) or path."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "pattern": {"type": "string", "description": "regular expression"},
            "path": {"type": "string"},
            "glob": {"type": "string"},
            "ignore_case": {"type": "boolean"},
            "max_results": {"type": "integer"}
        }, "required": ["pattern"]})
    }
    fn access(&self) -> Access {
        Access::Read
    }
    fn subject(&self, args: &Value) -> Option<String> {
        Some(
            args.get("path")
                .and_then(Value::as_str)
                .unwrap_or(".")
                .to_owned(),
        )
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let re = regex::RegexBuilder::new(arg_str(args, "pattern")?)
            .case_insensitive(
                args.get("ignore_case")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
            .build()
            .map_err(|e| format!("bad regex: {e}"))?;
        let filter = args
            .get("glob")
            .and_then(Value::as_str)
            .map(matcher)
            .transpose()?;
        let max = arg_u64(args, "max_results")
            .map_or(MAX_RESULTS, |n| n as usize)
            .min(1000);
        let base = ctx.resolve(args.get("path").and_then(Value::as_str).unwrap_or("."));
        let files: Vec<PathBuf> = if base.is_file() {
            vec![base.clone()]
        } else {
            walk(&base).collect()
        };
        let root = if base.is_file() {
            base.parent().unwrap_or(&base).to_path_buf()
        } else {
            base.clone()
        };
        let mut out = String::new();
        let mut n = 0usize;
        let mut files_sorted = files;
        files_sorted.sort();
        for f in files_sorted {
            let r = rel(&f, &root);
            if let Some(m) = &filter
                && !m.is_match(&r)
                && !m.is_match(f.file_name().unwrap_or_default())
            {
                continue;
            }
            let Ok(bytes) = std::fs::read(&f) else {
                continue;
            };
            if bytes.contains(&0) {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            for (i, line) in text.lines().enumerate() {
                if re.is_match(line) {
                    n += 1;
                    if n <= max {
                        let line = crate::clip(line.trim_end(), 300);
                        let _ = writeln!(out, "{r}:{}:{line}", i + 1);
                    }
                }
            }
        }
        if n == 0 {
            return Ok("no matches".into());
        }
        if n > max {
            let _ = write!(out, "[{} more matches not shown]", n - max);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glob_and_grep() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/sub")).unwrap();
        std::fs::write(dir.path().join("src/a.py"), "def f():\n    return 1\n").unwrap();
        std::fs::write(dir.path().join("src/sub/b.py"), "x = 1\ndef g():\n").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "def not python\n").unwrap();
        let ctx = Ctx::new(dir.path());
        let g = Glob.run(&json!({"pattern": "**/*.py"}), &ctx).unwrap();
        assert_eq!(g, "src/a.py\nsrc/sub/b.py");
        let r = Grep
            .run(&json!({"pattern": "^def ", "glob": "*.py"}), &ctx)
            .unwrap();
        assert_eq!(r, "src/a.py:1:def f():\nsrc/sub/b.py:2:def g():\n");
        let r = Grep
            .run(
                &json!({"pattern": "RETURN", "ignore_case": true, "path": "src/a.py"}),
                &ctx,
            )
            .unwrap();
        assert!(r.starts_with("a.py:2:"), "{r}");
    }
}
