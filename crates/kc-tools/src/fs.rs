use crate::{Access, Ctx, Tool, ToolResult, arg_str, arg_u64};
use serde_json::{Value, json};
use std::fmt::Write as _;

const MAX_LINES: u64 = 2000;
const MAX_LINE_CHARS: usize = 2000;

pub struct Read;

impl Tool for Read {
    fn name(&self) -> &str {
        "read"
    }
    fn description(&self) -> &str {
        "Read a text file. Lines come back numbered. Use offset/limit for long files (default: first 2000 lines)."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "path": {"type": "string"},
            "offset": {"type": "integer", "description": "first line, from 1"},
            "limit": {"type": "integer", "description": "number of lines"}
        }, "required": ["path"]})
    }
    fn access(&self) -> Access {
        Access::Read
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let path = ctx.resolve(arg_str(args, "path")?);
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if bytes.contains(&0) {
            return Err(format!(
                "{} looks binary ({} bytes)",
                path.display(),
                bytes.len()
            ));
        }
        let text = String::from_utf8_lossy(&bytes);
        let offset = arg_u64(args, "offset").unwrap_or(1).max(1);
        let limit = arg_u64(args, "limit").unwrap_or(MAX_LINES).min(MAX_LINES);
        let total = text.lines().count() as u64;
        if total == 0 {
            return Ok("(empty file)".into());
        }
        let mut out = String::new();
        for (i, line) in text
            .lines()
            .enumerate()
            .skip((offset - 1) as usize)
            .take(limit as usize)
        {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.len() > MAX_LINE_CHARS {
                let cut = crate::clip(line, MAX_LINE_CHARS);
                let _ = writeln!(out, "{:>6}\t{cut}", i + 1);
            } else {
                let _ = writeln!(out, "{:>6}\t{line}", i + 1);
            }
        }
        let last = (offset - 1 + limit).min(total);
        if offset > total {
            return Err(format!("offset {offset} is past the end ({total} lines)"));
        }
        if last < total || offset > 1 {
            let _ = write!(out, "[lines {offset}-{last} of {total}]");
        }
        Ok(out)
    }
}

pub struct Write;

impl Tool for Write {
    fn name(&self) -> &str {
        "write"
    }
    fn description(&self) -> &str {
        "Create a file, or replace a whole file, with the given content. Parent folders are created. To \
         change part of an existing file use edit: write replaces everything in it."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "path": {"type": "string"}, "content": {"type": "string"}
        }, "required": ["path", "content"]})
    }
    fn access(&self) -> Access {
        Access::Write
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let path = ctx.resolve(arg_str(args, "path")?);
        let content = arg_str(args, "content")?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let old = std::fs::read(&path).ok();
        let lines = content.lines().count();
        // A rewrite that drops most of a file is usually a mistake (the model meant to edit part of it):
        // keep the old version where the model can get it back.
        let backup = match &old {
            Some(o) => {
                let was = String::from_utf8_lossy(o).lines().count();
                if was > 20 && lines * 2 < was {
                    Some((was, keep_backup(&path, o)?))
                } else {
                    None
                }
            }
            None => None,
        };
        std::fs::write(&path, content).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(match (&old, backup) {
            (None, _) => format!("created {} ({lines} lines)", path.display()),
            (Some(o), None) => format!(
                "overwrote {} ({lines} lines, was {})",
                path.display(),
                String::from_utf8_lossy(o).lines().count()
            ),
            (Some(_), Some((was, b))) => format!(
                "overwrote {} ({lines} lines, was {was}). The old version is at {} if that wasn't meant; \
                 use edit to change part of a file.",
                path.display(),
                b.display()
            ),
        })
    }
}

/// A copy of `old` (the file at `path` before a rewrite) in the temp folder.
fn keep_backup(path: &std::path::Path, old: &[u8]) -> Result<std::path::PathBuf, String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join("kc-backups");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let b = dir.join(format!(
        "{}-{}-{name}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&b, old).map_err(|e| format!("{}: {e}", b.display()))?;
    Ok(b)
}

pub struct Edit;

impl Tool for Edit {
    fn name(&self) -> &str {
        "edit"
    }
    fn description(&self) -> &str {
        "Replace exact text in a file. old_string must match exactly once (include surrounding lines to make it unique) unless replace_all is true."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "path": {"type": "string"},
            "old_string": {"type": "string"},
            "new_string": {"type": "string"},
            "replace_all": {"type": "boolean"}
        }, "required": ["path", "old_string", "new_string"]})
    }
    fn access(&self) -> Access {
        Access::Write
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let path = ctx.resolve(arg_str(args, "path")?);
        let old = arg_str(args, "old_string")?;
        let new = arg_str(args, "new_string")?;
        let all = args
            .get("replace_all")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if old.is_empty() {
            return Err("old_string is empty; use write to create a file".into());
        }
        if old == new {
            return Err("old_string and new_string are the same".into());
        }
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        // Files with CRLF endings: match the model's LF text against them too.
        let crlf = text.contains("\r\n") && !old.contains("\r\n");
        let (old_m, new_m) = if crlf {
            (old.replace('\n', "\r\n"), new.replace('\n', "\r\n"))
        } else {
            (old.to_owned(), new.to_owned())
        };
        let n = text.matches(&old_m).count();
        match (n, all) {
            (0, _) => Err(format!(
                "old_string not found in {}. Read the file again and copy the text exactly, including indentation.",
                path.display()
            )),
            (n, false) if n > 1 => Err(format!(
                "old_string matches {n} places in {}; add surrounding lines to make it unique, or set replace_all",
                path.display()
            )),
            _ => {
                let out = if all {
                    text.replace(&old_m, &new_m)
                } else {
                    text.replacen(&old_m, &new_m, 1)
                };
                std::fs::write(&path, out).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok(format!(
                    "edited {} ({n} replacement{})",
                    path.display(),
                    if n == 1 { "" } else { "s" }
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ctx;

    #[test]
    fn a_rewrite_that_drops_most_of_a_file_keeps_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        let long: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let w = |content: &str| {
            Write
                .run(&json!({"path": "notes.md", "content": content}), &ctx)
                .unwrap()
        };
        assert!(w(&long).starts_with("created"));
        let r = w(&format!("{long}more\n"));
        assert!(r.contains("(41 lines, was 40)"), "{r}");
        let r = w("short\n");
        assert!(
            r.contains("was 41") && r.contains("old version is at"),
            "{r}"
        );
        let backup = r
            .split("old version is at ")
            .nth(1)
            .and_then(|s| s.split(" if that").next())
            .unwrap();
        let kept = std::fs::read_to_string(backup).unwrap();
        assert!(kept.starts_with("line 0\n") && kept.ends_with("more\n"));
        let _ = std::fs::remove_file(backup);
    }

    #[test]
    fn write_read_edit() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        Write
            .run(
                &json!({"path": "a/b.txt", "content": "one\ntwo\ntwo\nthree\n"}),
                &ctx,
            )
            .unwrap();
        let r = Read
            .run(&json!({"path": "a/b.txt", "offset": 2, "limit": 2}), &ctx)
            .unwrap();
        assert!(
            r.contains("     2\ttwo") && r.contains("[lines 2-3 of 4]"),
            "{r}"
        );
        let e = Edit.run(
            &json!({"path": "a/b.txt", "old_string": "two", "new_string": "2"}),
            &ctx,
        );
        assert!(e.unwrap_err().contains("matches 2 places"));
        Edit.run(
            &json!({"path": "a/b.txt", "old_string": "one\ntwo", "new_string": "1\n2"}),
            &ctx,
        )
        .unwrap();
        Edit.run(&json!({"path": "a/b.txt", "old_string": "two", "new_string": "II", "replace_all": true}), &ctx)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a/b.txt")).unwrap(),
            "1\n2\nII\nthree\n"
        );
    }

    #[test]
    fn edit_matches_lf_text_in_crlf_files() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(dir.path());
        std::fs::write(dir.path().join("w.txt"), "a\r\nb\r\n").unwrap();
        Edit.run(
            &json!({"path": "w.txt", "old_string": "a\nb", "new_string": "x\ny"}),
            &ctx,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("w.txt")).unwrap(),
            "x\r\ny\r\n"
        );
    }
}
