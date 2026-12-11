//! Skills, memory and notes: what the agent knows beyond the conversation.
//!
//! - **Skills** are folders holding a `SKILL.md` (front matter `name` and `description`, then instructions)
//!   and any scripts or references beside it. The system prompt lists each skill in one line; the `skill`
//!   tool loads one when the work calls for it, so a skill costs prefill only when it's used.
//! - **Memory** is Markdown files in `.kc/memory/` (this project) and `~/.kairos-code/memory/` (every
//!   project). Each folder's `MEMORY.md` is an index that goes into the system prompt; the `memory` tool
//!   reads, writes and searches the files.
//! - **Notes** are one file, `.kc/notes.md`, that the agent and the user both write in.
//!
//! All of it is read once, at the start of a session, like the project instructions: the prompt is part of
//! the cached prefix and isn't re-rendered when a skill or memory file changes mid-session.

use kc_tools::{Access, Ctx, Tool, ToolResult};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Longest skill index in the system prompt (about 600 tokens).
pub const MAX_SKILL_INDEX: usize = 1800;
/// The line above the skill index. It asks for the load up front: with "load one before doing work it
/// covers" the local model built a whole task without calling `skill` once.
pub const SKILL_INDEX_HEAD: &str = "Skills. Before you start a task, call skill with the name of each one below whose description fits \
     the task, and follow what it says:";
/// Longest `MEMORY.md` taken into the system prompt, per folder (about 800 tokens).
pub const MAX_MEMORY_INDEX: usize = 2400;
/// Longest skill description kept for the index.
const MAX_DESCRIPTION: usize = 240;
/// Longest file the skill and memory tools return whole.
const MAX_READ: usize = 24_000;
/// Longest single memory write.
const MAX_WRITE: usize = 16_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    /// The skill's folder (holds `SKILL.md`).
    pub dir: PathBuf,
    /// Where it was found: `project`, `user` or `extra`.
    pub source: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct Knowledge {
    pub skills: Vec<Skill>,
    /// `.kc/memory/` in the project.
    pub project_memory: PathBuf,
    /// `~/.kairos-code/memory/` (or `$KC_MEMORY_DIR`), shared by every project.
    pub user_memory: Option<PathBuf>,
    /// `.kc/notes.md` in the project.
    pub notes: PathBuf,
}

impl Knowledge {
    /// Skills and memory folders for `root`, with `user_dir` the kc home (`~/.kairos-code`).
    pub fn load(root: &Path, user_dir: Option<&Path>) -> Self {
        let user_memory = std::env::var_os("KC_MEMORY_DIR")
            .map(PathBuf::from)
            .or_else(|| user_dir.map(|u| u.join("memory")));
        Self {
            skills: discover(&skill_roots(root, user_dir)),
            project_memory: root.join(".kc").join("memory"),
            user_memory,
            notes: root.join(".kc").join("notes.md"),
        }
    }

    /// The system prompt's section: the skill index and the memory indexes. None when there are none.
    pub fn prompt(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.skills.is_empty() {
            let lines: Vec<String> = self
                .skills
                .iter()
                .map(|s| format!("- {}: {}", s.name, s.description))
                .collect();
            parts.push(format!(
                "{SKILL_INDEX_HEAD}\n{}",
                kc_tools::clip(&lines.join("\n"), MAX_SKILL_INDEX)
            ));
        }
        for (label, dir) in self.memory_dirs() {
            if let Some(index) = read_index(&dir) {
                parts.push(format!(
                    "Memory ({label}, from {}):\n{index}",
                    dir.join("MEMORY.md").display()
                ));
            }
        }
        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    /// The tools: `memory` and `notes` always, `skill` when there are skills.
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let mut t: Vec<Arc<dyn Tool>> = vec![
            Arc::new(MemoryTool {
                project: self.project_memory.clone(),
                user: self.user_memory.clone(),
            }),
            Arc::new(NotesTool {
                path: self.notes.clone(),
            }),
        ];
        if !self.skills.is_empty() {
            t.insert(
                0,
                Arc::new(SkillTool {
                    skills: self.skills.clone(),
                }),
            );
        }
        t
    }

    pub fn memory_dirs(&self) -> Vec<(&'static str, PathBuf)> {
        let mut v = vec![("project", self.project_memory.clone())];
        if let Some(u) = &self.user_memory {
            v.push(("user", u.clone()));
        }
        v
    }
}

/// The skills in one folder (`<dir>/<name>/SKILL.md`) and nothing else: the prompt section and the `skill`
/// tool, without memory or notes. `kc eval --skill` uses it so a run differs from a plain one by the skill only.
pub fn skills_only(dir: &Path) -> Option<(String, Arc<dyn Tool>)> {
    let k = Knowledge {
        skills: discover(&[(dir.to_path_buf(), "project")]),
        ..Default::default()
    };
    if k.skills.is_empty() {
        return None;
    }
    let lines: Vec<String> = k
        .skills
        .iter()
        .map(|s| format!("- {}: {}", s.name, s.description))
        .collect();
    Some((
        format!(
            "{SKILL_INDEX_HEAD}\n{}",
            kc_tools::clip(&lines.join("\n"), MAX_SKILL_INDEX)
        ),
        Arc::new(SkillTool { skills: k.skills }),
    ))
}

/// Where skills are looked for, first match of a name wins: the project's `.kc/skills/` and
/// `.claude/skills/`, the user's `skills/`, then each folder in `$KC_SKILLS_DIRS` (a path list, so Kairos can
/// point at its own).
pub fn skill_roots(root: &Path, user_dir: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut v = vec![
        (root.join(".kc").join("skills"), "project"),
        (root.join(".claude").join("skills"), "project"),
    ];
    if let Some(u) = user_dir {
        v.push((u.join("skills"), "user"));
    }
    if let Some(extra) = std::env::var_os("KC_SKILLS_DIRS") {
        v.extend(std::env::split_paths(&extra).map(|p| (p, "extra")));
    }
    v
}

/// Every `<root>/<folder>/SKILL.md`, sorted by name within a root; a name seen earlier is skipped.
pub fn discover(roots: &[(PathBuf, &'static str)]) -> Vec<Skill> {
    let mut out: Vec<Skill> = Vec::new();
    for (root, source) in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut found: Vec<Skill> = entries
            .filter_map(Result::ok)
            .filter_map(|e| {
                let dir = e.path();
                let text = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
                let folder = e.file_name().to_string_lossy().into_owned();
                let (front, body) = front_matter(&text);
                let name = front
                    .iter()
                    .find(|(k, _)| k == "name")
                    .map(|(_, v)| v.clone())
                    .filter(|v| !v.is_empty())
                    .unwrap_or(folder);
                let description = front
                    .iter()
                    .find(|(k, _)| k == "description")
                    .map(|(_, v)| v.clone())
                    .filter(|v| !v.is_empty())
                    .or_else(|| {
                        body.lines()
                            .map(|l| l.trim().trim_start_matches('#').trim())
                            .find(|l| !l.is_empty())
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                Some(Skill {
                    name: one_line(&name, 64),
                    description: one_line(&description, MAX_DESCRIPTION),
                    dir,
                    source,
                })
            })
            .collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        for s in found {
            if !out.iter().any(|o| o.name == s.name) {
                out.push(s);
            }
        }
    }
    out
}

/// `---` front matter as `key: value` pairs, and the body after it. Values lose surrounding quotes; nested
/// YAML is ignored.
pub fn front_matter(text: &str) -> (Vec<(String, String)>, &str) {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = t
        .strip_prefix("---\n")
        .or_else(|| t.strip_prefix("---\r\n"))
    else {
        return (Vec::new(), t);
    };
    let (head, body) = match rest.find("\n---") {
        Some(i) => {
            let after = &rest[i + 4..];
            let body = after.find('\n').map_or("", |j| &after[j + 1..]);
            (&rest[..i], body)
        }
        None => return (Vec::new(), t),
    };
    let pairs = head
        .lines()
        .filter(|l| !l.starts_with([' ', '\t']))
        .filter_map(|l| {
            let (k, v) = l.split_once(':')?;
            let v = v.trim();
            let v = v
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(v);
            Some((k.trim().to_owned(), v.to_owned()))
        })
        .collect();
    (pairs, body)
}

fn one_line(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let mut t: String = s.chars().take(max - 1).collect();
    t.push('…');
    t
}

fn read_index(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join("MEMORY.md")).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| kc_tools::clip(text, MAX_MEMORY_INDEX))
}

/// `rel` inside `base`: relative, no `..`, no root or drive. None if it would leave `base`.
fn inside(base: &Path, rel: &str) -> Option<PathBuf> {
    let p = Path::new(rel.trim());
    if rel.trim().is_empty() {
        return None;
    }
    let mut out = base.to_path_buf();
    for c in p.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Files under `dir` (two levels), relative, sorted.
fn list_files(dir: &Path, depth: usize) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() {
                if depth > 1 {
                    walk(base, &p, depth - 1, out);
                }
            } else if let Ok(r) = p.strip_prefix(base) {
                out.push(r.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    walk(dir, dir, depth, &mut out);
    out.sort();
    out
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}

/// Loads a skill.
pub struct SkillTool {
    pub skills: Vec<Skill>,
}

impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }
    fn description(&self) -> &str {
        "Load a skill listed under Skills: its instructions, folder and files. With file, read one of its files."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "name": {"type": "string"},
            "file": {"type": "string", "description": "A file in the skill's folder, relative to it."}
        }, "required": ["name"]})
    }
    fn access(&self) -> Access {
        Access::Internal
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let name = arg(args, "name").ok_or("missing string argument \"name\"")?;
        let skill = self
            .skills
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
            .ok_or_else(|| {
                let names: Vec<&str> = self.skills.iter().map(|s| s.name.as_str()).collect();
                format!("no skill {name:?}; skills: {}", names.join(", "))
            })?;
        if let Some(file) = arg(args, "file").filter(|f| !f.trim().is_empty()) {
            let path = inside(&skill.dir, file)
                .ok_or_else(|| format!("{file:?} is not a path inside the skill's folder"))?;
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(kc_tools::clip(&text, MAX_READ));
        }
        let text = std::fs::read_to_string(skill.dir.join("SKILL.md"))
            .map_err(|e| format!("{}: {e}", skill.dir.display()))?;
        let (_, body) = front_matter(&text);
        let files: Vec<String> = list_files(&skill.dir, 2)
            .into_iter()
            .filter(|f| f != "SKILL.md")
            .collect();
        // The date, because skills often write dated entries and the model doesn't know today's.
        let mut out = format!(
            "Skill {} (folder {}; today is {}):\n\n{}",
            skill.name,
            skill.dir.display(),
            &utc_now()[..10],
            kc_tools::clip(body.trim(), MAX_READ)
        );
        if !files.is_empty() {
            out.push_str(&format!(
                "\n\nFiles in the folder (read with file, run scripts by their full path): {}",
                files.join(", ")
            ));
        }
        Ok(out)
    }
}

/// Reads and writes the memory folders.
pub struct MemoryTool {
    pub project: PathBuf,
    pub user: Option<PathBuf>,
}

impl MemoryTool {
    fn dir(&self, scope: Option<&str>) -> Result<&Path, String> {
        match scope.unwrap_or("project") {
            "project" => Ok(&self.project),
            "user" => self
                .user
                .as_deref()
                .ok_or_else(|| "there is no user memory folder (no home folder)".to_owned()),
            s => Err(format!("scope {s:?}: use project or user")),
        }
    }

    fn file(&self, dir: &Path, name: Option<&str>) -> Result<PathBuf, String> {
        let name = name.ok_or("this action needs name (a file, e.g. MEMORY.md or build.md)")?;
        let mut path = inside(dir, name)
            .ok_or_else(|| format!("{name:?} is not a file name inside the memory folder"))?;
        if path.extension().is_none() {
            path.set_extension("md");
        }
        Ok(path)
    }
}

impl Tool for MemoryTool {
    fn name(&self) -> &str {
        "memory"
    }
    fn description(&self) -> &str {
        "Memory that outlasts the session: Markdown files in .kc/memory/ (scope project) or ~/.kairos-code/memory/ \
         (scope user, every project). Save what a later session would otherwise have to ask or rediscover: \
         conventions, decisions and why, the user's preferences, where things are. One file per subject, with a \
         one-line pointer in MEMORY.md (shown at the start of each session). Not what the code or git already says."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "action": {"type": "string", "enum": ["list", "read", "write", "append", "search"]},
            "scope": {"type": "string", "enum": ["project", "user"]},
            "name": {"type": "string", "description": "File name, e.g. MEMORY.md or build.md."},
            "content": {"type": "string", "description": "For write (replaces the file) and append."},
            "query": {"type": "string", "description": "For search: text to find, any case."}
        }, "required": ["action"]})
    }
    fn access(&self) -> Access {
        Access::Internal
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let action = arg(args, "action").ok_or("missing string argument \"action\"")?;
        let dir = self.dir(arg(args, "scope"))?;
        match action {
            "list" => {
                let files = list_files(dir, 3);
                if files.is_empty() {
                    return Ok(format!("{} is empty", dir.display()));
                }
                let lines: Vec<String> = files
                    .iter()
                    .map(|f| {
                        let text = std::fs::read_to_string(dir.join(f)).unwrap_or_default();
                        let (front, body) = front_matter(&text);
                        let about = front
                            .into_iter()
                            .find(|(k, _)| k == "description")
                            .map(|(_, v)| v)
                            .or_else(|| {
                                body.lines()
                                    .map(str::trim)
                                    .find(|l| !l.is_empty())
                                    .map(str::to_owned)
                            })
                            .unwrap_or_default();
                        format!("{f}: {}", one_line(&about, 100))
                    })
                    .collect();
                Ok(format!("{}:\n{}", dir.display(), lines.join("\n")))
            }
            "read" => {
                let path = self.file(dir, arg(args, "name"))?;
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{}: {e}", path.display()))?;
                Ok(kc_tools::clip(&text, MAX_READ))
            }
            "write" | "append" => {
                let path = self.file(dir, arg(args, "name"))?;
                let content = arg(args, "content").ok_or("write and append need content")?;
                if content.len() > MAX_WRITE {
                    return Err(format!(
                        "content is {} characters; keep a memory file under {MAX_WRITE} and split by subject",
                        content.len()
                    ));
                }
                if let Some(p) = path.parent() {
                    std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
                }
                let new = if action == "append" {
                    let old = std::fs::read_to_string(&path).unwrap_or_default();
                    let sep = if old.is_empty() || old.ends_with('\n') {
                        ""
                    } else {
                        "\n"
                    };
                    format!("{old}{sep}{}\n", content.trim_end())
                } else {
                    format!("{}\n", content.trim_end())
                };
                std::fs::write(&path, &new).map_err(|e| format!("{}: {e}", path.display()))?;
                Ok(format!(
                    "{} {} ({} characters)",
                    if action == "append" {
                        "appended to"
                    } else {
                        "wrote"
                    },
                    path.display(),
                    new.len()
                ))
            }
            "search" => {
                let q = arg(args, "query")
                    .filter(|q| !q.trim().is_empty())
                    .ok_or("search needs query")?
                    .to_lowercase();
                let mut hits = Vec::new();
                for f in list_files(dir, 3) {
                    let text = std::fs::read_to_string(dir.join(&f)).unwrap_or_default();
                    for (i, line) in text.lines().enumerate() {
                        if line.to_lowercase().contains(&q) {
                            hits.push(format!("{f}:{}: {}", i + 1, one_line(line, 200)));
                        }
                    }
                }
                Ok(match hits.len() {
                    0 => format!("no match for {q:?} in {}", dir.display()),
                    n if n > 50 => format!("{}\n... {} more", hits[..50].join("\n"), n - 50),
                    _ => hits.join("\n"),
                })
            }
            a => Err(format!(
                "action {a:?}: use list, read, write, append or search"
            )),
        }
    }
}

/// The project notebook.
pub struct NotesTool {
    pub path: PathBuf,
}

impl Tool for NotesTool {
    fn name(&self) -> &str {
        "notes"
    }
    fn description(&self) -> &str {
        "The project notebook, .kc/notes.md, that you and the user both write in. Read it for what the user left \
         you; add findings, open questions or next steps the user should see later."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "action": {"type": "string", "enum": ["read", "add"]},
            "text": {"type": "string", "description": "For add: one entry."}
        }, "required": ["action"]})
    }
    fn access(&self) -> Access {
        Access::Internal
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        match arg(args, "action").ok_or("missing string argument \"action\"")? {
            "read" => match std::fs::read_to_string(&self.path) {
                Ok(t) if !t.trim().is_empty() => Ok(kc_tools::clip(&t, MAX_READ)),
                Ok(_) => Ok("the notebook is empty".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Ok("the notebook is empty".into())
                }
                Err(e) => Err(format!("{}: {e}", self.path.display())),
            },
            "add" => {
                let text = arg(args, "text")
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .ok_or("add needs text")?;
                add_note(&self.path, "kc", text)?;
                Ok(format!("added to {}", self.path.display()))
            }
            a => Err(format!("action {a:?}: use read or add")),
        }
    }
}

/// Appends a dated entry by `who` to the notebook at `path`, creating it.
pub fn add_note(path: &Path, who: &str, text: &str) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let old = std::fs::read_to_string(path).unwrap_or_default();
    let head = if old.is_empty() { "# Notes\n\n" } else { "" };
    let sep = if old.is_empty() || old.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let body = text.trim().replace('\n', "\n  ");
    let entry = format!("{old}{sep}{head}- {} ({who}): {body}\n", utc_now());
    std::fs::write(path, entry).map_err(|e| format!("{}: {e}", path.display()))
}

/// `YYYY-MM-DD HH:MM UTC`, without a date crate.
pub fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    utc(secs)
}

fn utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn skills_only_is_the_index_and_the_tool() {
        let dir = tempfile::tempdir().unwrap();
        assert!(skills_only(dir.path()).is_none());
        write(
            &dir.path().join("py-cli/SKILL.md"),
            "---\nname: py-cli\ndescription: Building a Python package with a CLI\n---\nRun the tests.\n",
        );
        let (section, tool) = skills_only(dir.path()).unwrap();
        assert!(section.contains("- py-cli: Building a Python package with a CLI"));
        assert!(!section.contains("Memory"));
        assert_eq!(tool.name(), "skill");
        let ctx = kc_tools::Ctx::new(dir.path());
        let text = tool
            .run(&serde_json::json!({"name": "py-cli"}), &ctx)
            .unwrap();
        assert!(text.contains("Run the tests."), "{text}");
    }

    #[test]
    fn front_matter_pairs_and_body() {
        let (f, b) = front_matter(
            "---\nname: pdf\ndescription: \"Read PDFs: text, tables\"\nmeta:\n  x: 1\n---\n# PDF\nbody\n",
        );
        assert_eq!(
            f,
            vec![
                ("name".into(), "pdf".into()),
                ("description".into(), "Read PDFs: text, tables".into()),
                ("meta".into(), "".into())
            ]
        );
        assert_eq!(b, "# PDF\nbody\n");
        let (f, b) = front_matter("no front matter");
        assert!(f.is_empty());
        assert_eq!(b, "no front matter");
        // CRLF files, as Windows editors write them.
        let (f, _) = front_matter("---\r\nname: w\r\n---\r\nbody");
        assert_eq!(f[0], ("name".into(), "w".into()));
    }

    #[test]
    fn skills_are_found_in_order_and_names_dedupe() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("proj");
        let user = d.path().join("home");
        write(
            &root.join(".kc/skills/release/SKILL.md"),
            "---\nname: release\ndescription: Cut a release\n---\nSteps",
        );
        write(
            &root.join(".claude/skills/blend/SKILL.md"),
            "# Blender scenes\n\nUse bpy.",
        );
        write(
            &user.join("skills/release/SKILL.md"),
            "---\nname: release\ndescription: the user's one\n---\n",
        );
        write(
            &user.join("skills/notes/SKILL.md"),
            "---\ndescription: Keep notes\n---\n",
        );
        std::fs::create_dir_all(user.join("skills/empty")).unwrap();
        let s = discover(&skill_roots(&root, Some(&user)));
        let got: Vec<(&str, &str, &str)> = s
            .iter()
            .map(|s| (s.name.as_str(), s.description.as_str(), s.source))
            .collect();
        assert_eq!(
            got,
            vec![
                ("release", "Cut a release", "project"),
                ("blend", "Blender scenes", "project"),
                ("notes", "Keep notes", "user"),
            ]
        );
    }

    #[test]
    fn prompt_lists_skills_and_memory_indexes() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("proj");
        let user = d.path().join("home");
        let k = Knowledge::load(&root, Some(&user));
        assert_eq!(k.prompt(), None);
        assert_eq!(
            k.tools()
                .iter()
                .map(|t| t.name().to_owned())
                .collect::<Vec<_>>(),
            ["memory", "notes"]
        );
        write(
            &root.join(".kc/skills/release/SKILL.md"),
            "---\ndescription: Cut a release\n---\n",
        );
        write(
            &root.join(".kc/memory/MEMORY.md"),
            "- build.md: how to build\n",
        );
        write(&user.join("memory/MEMORY.md"), "  \n");
        let k = Knowledge::load(&root, Some(&user));
        let p = k.prompt().unwrap();
        assert!(p.starts_with(SKILL_INDEX_HEAD), "{p}");
        assert!(p.contains("- release: Cut a release"));
        assert!(p.contains("Memory (project, from "));
        assert!(p.contains("- build.md: how to build"));
        assert!(!p.contains("Memory (user"), "an empty index is left out");
        assert_eq!(k.tools()[0].name(), "skill");
    }

    #[test]
    fn skill_tool_loads_body_files_and_refuses_escapes() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("skills/release");
        write(
            &dir.join("SKILL.md"),
            "---\nname: release\ndescription: x\n---\nRun bump.py.",
        );
        write(&dir.join("bump.py"), "print('bump')");
        write(&d.path().join("secret.txt"), "no");
        let t = SkillTool {
            skills: discover(&[(d.path().join("skills"), "project")]),
        };
        let ctx = Ctx::new(d.path());
        let out = t.run(&json!({"name": "Release"}), &ctx).unwrap();
        assert!(out.contains("Run bump.py."), "{out}");
        assert!(
            out.contains(&format!("today is {}", &utc_now()[..10])),
            "{out}"
        );
        assert!(!out.contains("description: x"), "front matter is stripped");
        assert!(out.contains("Files in the folder"));
        assert!(out.contains("bump.py"));
        assert_eq!(
            t.run(&json!({"name": "release", "file": "bump.py"}), &ctx)
                .unwrap(),
            "print('bump')"
        );
        assert!(
            t.run(
                &json!({"name": "release", "file": "../../secret.txt"}),
                &ctx
            )
            .is_err()
        );
        let e = t.run(&json!({"name": "nope"}), &ctx).unwrap_err();
        assert!(e.contains("skills: release"), "{e}");
    }

    #[test]
    fn memory_tool_writes_reads_lists_and_searches() {
        let d = tempfile::tempdir().unwrap();
        let t = MemoryTool {
            project: d.path().join("p"),
            user: Some(d.path().join("u")),
        };
        let ctx = Ctx::new(d.path());
        let run = |a: Value| t.run(&a, &ctx);
        assert!(
            run(json!({"action": "list"}))
                .unwrap()
                .ends_with("is empty")
        );
        run(json!({"action": "write", "name": "build", "content": "---\ndescription: How to build\n---\nUse cargo."}))
            .unwrap();
        run(json!({"action": "append", "name": "build.md", "content": "Release with --release."}))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join("p/build.md")).unwrap(),
            "---\ndescription: How to build\n---\nUse cargo.\nRelease with --release.\n"
        );
        run(json!({"action": "write", "scope": "user", "name": "MEMORY.md", "content": "- likes tabs"})).unwrap();
        assert!(d.path().join("u/MEMORY.md").exists());
        assert_eq!(
            run(json!({"action": "list"})).unwrap().lines().nth(1),
            Some("build.md: How to build")
        );
        assert_eq!(
            run(json!({"action": "search", "query": "RELEASE"})).unwrap(),
            "build.md:5: Release with --release."
        );
        assert!(
            run(json!({"action": "read", "name": "build"}))
                .unwrap()
                .contains("Use cargo.")
        );
        for bad in ["../x.md", "/etc/passwd", ""] {
            assert!(
                run(json!({"action": "write", "name": bad, "content": "x"})).is_err(),
                "{bad}"
            );
        }
        assert!(run(json!({"action": "list", "scope": "team"})).is_err());
        let big = "x".repeat(MAX_WRITE + 1);
        assert!(run(json!({"action": "write", "name": "big", "content": big})).is_err());
    }

    #[test]
    fn notes_add_dated_entries() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join(".kc/notes.md");
        let t = NotesTool { path: path.clone() };
        let ctx = Ctx::new(d.path());
        assert_eq!(
            t.run(&json!({"action": "read"}), &ctx).unwrap(),
            "the notebook is empty"
        );
        t.run(
            &json!({"action": "add", "text": "Tests pass.\nNext: docs."}),
            &ctx,
        )
        .unwrap();
        add_note(&path, "knack", "Thanks").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "# Notes");
        assert!(
            lines[2].starts_with("- 20") && lines[2].ends_with("(kc): Tests pass."),
            "{text}"
        );
        assert_eq!(lines[3], "  Next: docs.");
        assert!(lines[4].ends_with("(knack): Thanks"));
        assert!(t.run(&json!({"action": "add"}), &ctx).is_err());
    }

    #[test]
    fn a_deny_rule_turns_a_tool_off() {
        let mut settings = kc_config::settings::Settings::default();
        settings
            .add_flags(None, &[], &[], &["Memory".into()])
            .unwrap();
        let policy = crate::permissions::Policy {
            settings,
            root: "/p".into(),
            bypass_allowed: false,
        };
        let memory = MemoryTool {
            project: "/p/.kc/memory".into(),
            user: None,
        };
        let notes = NotesTool {
            path: "/p/.kc/notes.md".into(),
        };
        let v = |t: &dyn Tool| policy.check(t, &json!({"action": "read"})).verdict;
        assert_eq!(v(&memory), crate::permissions::Verdict::Deny);
        assert_eq!(v(&notes), crate::permissions::Verdict::Allow);
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00 UTC");
        assert_eq!(utc(1_796_920_000), "2026-12-10 16:26 UTC");
    }
}
