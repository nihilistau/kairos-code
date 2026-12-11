//! The desk: what the Kairos room (`ui/`, served at `/room/`) shows on its walls besides Kairos itself.
//!
//! - **Plans**: each project's milestones (`milestones/*.md`), which of them its `docs/progress.md` says are
//!   done, its latest progress entries, and the newest live `.kc/plan.md` an orchestrator wrote.
//! - **Agents and their mailboxes**: teams keep one `mail.jsonl` per team in
//!   `<KC_HOME>/sessions/<project>/<session>-team/`; `kc eval` teams keep theirs in `<temp>/kc-eval-*-team/`.
//! - **GPU**: `nvidia-smi`.
//!
//! Everything here only reads. Paths that don't exist are skipped, so the room works on any machine.

use regex::Regex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "__pycache__",
    ".venv",
    "venv",
    "dist",
    "var",
];

/// What the desk reads: the projects whose plans hang on the wall, and Kairos Code's home folder.
#[derive(Clone, Debug, Default)]
pub struct Desk {
    pub projects: Vec<(String, PathBuf)>,
    pub kc_home: Option<PathBuf>,
}

impl Desk {
    pub fn plans(&self) -> Value {
        let projects: Vec<Value> = self
            .projects
            .iter()
            .map(|(name, root)| project_plan(name, root))
            .collect();
        json!({ "projects": projects })
    }

    pub fn mail(&self) -> Value {
        mailboxes(self.kc_home.as_deref(), Some(&std::env::temp_dir()), 6, 40)
    }

    /// Every project with sessions on disk, and its newest sessions.
    pub fn sessions(&self) -> Value {
        sessions(self.kc_home.as_deref(), 40)
    }

    /// One session's conversation, as the items the code window shows. None when there is no such file.
    pub fn transcript(&self, project: &str, id: &str, limit: usize) -> Option<Value> {
        if !safe(project) || !safe(id) {
            return None;
        }
        let p = self
            .kc_home
            .as_ref()?
            .join("sessions")
            .join(project)
            .join(format!("{id}.jsonl"));
        p.is_file().then(|| transcript(&p, limit))
    }

    /// What one agent of a team has been doing, from its run log.
    pub fn agent_log(&self, team: &str, agent: &str, limit: usize) -> Option<Value> {
        if !safe(team) || !safe(agent) || agent == "mail" {
            return None;
        }
        let dirs = team_dirs(self.kc_home.as_deref(), Some(&std::env::temp_dir()));
        let (_, _, dir) = dirs
            .into_iter()
            .find(|(_, _, d)| d.file_name().is_some_and(|n| n == team))?;
        let p = dir.join(format!("{agent}.jsonl"));
        p.is_file().then(|| agent_log(&p, limit))
    }
}

fn read(p: &Path) -> String {
    std::fs::read(p)
        .map(|b| {
            let s = String::from_utf8_lossy(&b[..b.len().min(400_000)]);
            s.into_owned()
        })
        .unwrap_or_default()
}

fn mtime(p: &Path) -> f64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64())
}

static CHECK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[-*]\s+\[([ xX])\]\s+(.*)$").unwrap());
static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(#{1,6})\s+(.*?)\s*$").unwrap());
static BULLET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[-*]\s+").unwrap());
static RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^:?-{2,}:?$").unwrap());
static MID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Z]\d*)\b").unwrap());

/// A markdown plan: its title, checklist, task table and "done when" checks.
pub fn parse_plan(text: &str) -> Value {
    let (mut title, mut section) = (String::new(), String::new());
    let (mut checks, mut tasks, mut done_when) = (vec![], vec![], vec![]);
    let mut header: Option<Vec<String>> = None;
    for line in text.lines() {
        if let Some(h) = HEAD.captures(line) {
            if title.is_empty() && h[1].len() == 1 {
                title = h[2].to_string();
            }
            section = h[2].to_lowercase();
            header = None;
            continue;
        }
        if let Some(c) = CHECK.captures(line) {
            checks.push(json!({"done": c[1].eq_ignore_ascii_case("x"), "text": c[2].trim()}));
            continue;
        }
        let t = line.trim();
        if t.starts_with('|') {
            let cells: Vec<String> = t
                .trim_matches('|')
                .split('|')
                .map(|x| x.trim().to_string())
                .collect();
            if cells
                .iter()
                .filter(|x| !x.is_empty())
                .all(|x| RULE.is_match(x))
            {
                continue;
            }
            match &header {
                None => header = Some(cells.iter().map(|x| x.to_lowercase()).collect()),
                Some(h) if h.iter().any(|x| x == "task") => {
                    let get = |k: &str| {
                        h.iter()
                            .position(|x| x == k)
                            .and_then(|i| cells.get(i))
                            .cloned()
                    };
                    tasks.push(json!({
                        "id": get("#").unwrap_or_default(),
                        "task": get("task").unwrap_or_default(),
                        "owner": get("owner").unwrap_or_default(),
                        "check": get("acceptance check").or_else(|| get("check")).unwrap_or_default(),
                    }));
                }
                Some(_) => {}
            }
            continue;
        }
        if section.starts_with("done when") && BULLET.is_match(line) {
            done_when.push(BULLET.replace(line, "").trim().to_string());
        }
    }
    json!({"title": title, "checks": checks, "tasks": tasks, "done_when": done_when})
}

/// The `## date — what` headings of a progress log, newest first, with their first bullet.
pub fn progress_entries(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = vec![];
    for line in text.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            out.push((h.trim().to_string(), String::new()));
        } else if let Some(cur) = out.last_mut()
            && cur.1.is_empty()
            && BULLET.is_match(line)
        {
            cur.1 = BULLET.replace(line, "").trim().chars().take(240).collect();
        }
    }
    out.reverse();
    out
}

/// `key` as a whole word in `text` (not inside `M10` or `TM2`).
fn names(text: &str, key: &str) -> bool {
    Regex::new(&format!(
        r"(^|[^A-Za-z0-9]){}($|[^A-Za-z0-9])",
        regex::escape(key)
    ))
    .unwrap()
    .is_match(text)
}

fn live_plans(root: &Path, max_depth: usize, keep: usize) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, max: usize, found: &mut Vec<PathBuf>) {
        if depth > max {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".kc" {
                let p = e.path().join("plan.md");
                if p.is_file() {
                    found.push(p);
                }
            } else if !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('.') {
                walk(&e.path(), depth + 1, max, found);
            }
        }
    }
    let mut found = vec![];
    walk(root, 0, max_depth, &mut found);
    found.sort_by(|a, b| mtime(b).total_cmp(&mtime(a)));
    found.truncate(keep);
    found
}

pub fn project_plan(name: &str, root: &Path) -> Value {
    let mut out =
        json!({"name": name, "root": root.display().to_string(), "exists": root.is_dir()});
    if !root.is_dir() {
        return out;
    }
    let entries = progress_entries(&read(&root.join("docs/progress.md")));
    let heads = entries
        .iter()
        .map(|e| e.0.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let mut milestones = vec![];
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join("milestones"))
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "md"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    for f in files {
        let plan = parse_plan(&read(&f));
        let stem = f
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let file = f
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let key = MID
            .captures(&stem)
            .map_or_else(|| stem.clone(), |c| c[1].to_string());
        let title = plan["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .unwrap_or(&stem);
        let dw: Vec<Value> = plan["done_when"]
            .as_array()
            .map(|a| a.iter().take(6).cloned().collect())
            .unwrap_or_default();
        let mut m =
            json!({"id": key, "file": file, "title": title, "done": false, "done_when": dw});
        if MID.is_match(&stem) {
            if key.len() > 1 && key[1..].chars().all(|c| c.is_ascii_digit()) {
                // A milestone (M4): done once a progress heading names it.
                m["done"] = json!(names(&heads, &key));
            } else {
                // A track (E, T): open-ended; show the latest part reached.
                let re =
                    Regex::new(&format!(r"(^|[^A-Za-z0-9]){}(\d+)", regex::escape(&key))).unwrap();
                let best = re
                    .captures_iter(&heads)
                    .filter_map(|c| c[2].parse::<u32>().ok())
                    .max();
                m["track"] = json!(true);
                m["reached"] = json!(best.map(|n| format!("{key}{n}")).unwrap_or_default());
            }
        }
        milestones.push(m);
    }
    out["milestones"] = json!(milestones);
    out["progress"] = entries
        .iter()
        .take(4)
        .map(|(t, f)| json!({"title": t, "first": f}))
        .collect();
    out["live"] = live_plans(root, 4, 3)
        .iter()
        .map(|p| {
            let mut v = parse_plan(&read(p));
            let rel = p.strip_prefix(root).unwrap_or(p);
            v["path"] = json!(rel.display().to_string());
            v["modified"] = json!(mtime(p));
            v
        })
        .collect();
    out
}

fn tail_jsonl(p: &Path, n: usize) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(p) else {
        return vec![];
    };
    let start = bytes.len().saturating_sub(256_000);
    let text = String::from_utf8_lossy(&bytes[start..]);
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<Value> = lines[lines.len().saturating_sub(n * 3)..]
        .iter()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(Value::is_object)
        .collect();
    let skip = out.len().saturating_sub(n);
    out.drain(..skip);
    out
}

/// Every team folder with a mailbox, newest first: (mailbox mtime, project, folder).
fn team_dirs(home: Option<&Path>, eval_dir: Option<&Path>) -> Vec<(f64, String, PathBuf)> {
    let mut found: Vec<(f64, String, PathBuf)> = vec![];
    for team in eval_dir
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = team.file_name().to_string_lossy().into_owned();
        let mail = team.path().join("mail.jsonl");
        if name.starts_with("kc-eval-") && name.ends_with("-team") && mail.is_file() {
            found.push((mtime(&mail), "eval".into(), team.path()));
        }
    }
    let sessions = home.map(|h| h.join("sessions"));
    for proj in sessions
        .iter()
        .filter_map(|s| std::fs::read_dir(s).ok())
        .flatten()
        .flatten()
    {
        let pname = proj.file_name().to_string_lossy().into_owned();
        for team in std::fs::read_dir(proj.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let mail = team.path().join("mail.jsonl");
            if team.file_name().to_string_lossy().ends_with("-team") && mail.is_file() {
                found.push((mtime(&mail), pname.clone(), team.path()));
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found
}

/// Seconds since a file last changed; a file written this recently belongs to something still running.
const ACTIVE_SECS: f64 = 20.0;

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

fn is_active(modified: f64) -> bool {
    modified > 0.0 && now() - modified < ACTIVE_SECS
}

/// One path component from a URL: no separators, no drive, no `..`.
fn safe(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\', ':'])
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

/// The newest teams' mailboxes, with who sent and got how much: sessions' teams under `home`, and
/// `kc eval`'s teams (`kc-eval-*-team`) in `eval_dir`, listed as project "eval".
pub fn mailboxes(
    home: Option<&Path>,
    eval_dir: Option<&Path>,
    teams: usize,
    per_team: usize,
) -> Value {
    let mut out = json!({"home": home.map(|h| h.display().to_string()), "teams": []});
    let found = team_dirs(home, eval_dir);
    let mut list = vec![];
    for (modified, project, team) in found.into_iter().take(teams) {
        let msgs: Vec<Value> = tail_jsonl(&team.join("mail.jsonl"), per_team)
            .into_iter()
            .filter(|m| m["type"].as_str().unwrap_or("mail") == "mail")
            .map(|m| {
                let s = |k: &str, d: &str| m[k].as_str().unwrap_or(d).to_string();
                json!({"from": s("from", "?"), "to": s("to", "?"), "kind": s("kind", ""),
                       "text": s("text", "").chars().take(1200).collect::<String>(), "t": m["t"]})
            })
            .collect();
        let mut agents: Vec<Value> = vec![];
        let slot = |who: &str, agents: &mut Vec<Value>| -> usize {
            agents
                .iter()
                .position(|a| a["id"] == who)
                .unwrap_or_else(|| {
                    agents.push(json!({"id": who, "sent": 0, "got": 0, "last": ""}));
                    agents.len() - 1
                })
        };
        for m in &msgs {
            let (from, to) = (m["from"].as_str().unwrap(), m["to"].as_str().unwrap());
            let f = slot(from, &mut agents);
            slot(to, &mut agents);
            let t = agents.iter().position(|a| a["id"] == to).unwrap();
            agents[f]["sent"] = json!(agents[f]["sent"].as_u64().unwrap() + 1);
            agents[t]["got"] = json!(agents[t]["got"].as_u64().unwrap() + 1);
            let last: String = m["text"].as_str().unwrap().chars().take(160).collect();
            agents[f]["last"] = json!(last);
        }
        // An agent is at work while its run log is being written. The orchestrator's log is the session's,
        // not in the team folder, so it counts as at work while it is part of the newest mail.
        let newest = msgs.last().filter(|_| is_active(modified));
        for a in &mut agents {
            let m = mtime(&team.join(format!("{}.jsonl", a["id"].as_str().unwrap_or(""))));
            let in_newest = newest.is_some_and(|n| n["from"] == a["id"] || n["to"] == a["id"]);
            a["modified"] = json!(m);
            a["active"] = json!(is_active(m) || (m == 0.0 && in_newest));
        }
        let mut logs: Vec<String> = std::fs::read_dir(&team)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|x| x == "jsonl")
                    && p.file_name().is_some_and(|n| n != "mail.jsonl")
            })
            .map(|p| {
                p.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        logs.sort();
        let id = team
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let active = is_active(modified) || agents.iter().any(|a| a["active"] == true);
        list.push(
            json!({"id": id, "project": project, "modified": modified, "active": active,
                   "messages": msgs, "agents": agents, "logs": logs}),
        );
    }
    out["teams"] = json!(list);
    out
}

/// Projects under `<home>/sessions` with their newest sessions: title (the first thing asked), when it last
/// changed, whether it is being written now, and whether it has a team.
pub fn sessions(home: Option<&Path>, per_project: usize) -> Value {
    let mut projects = vec![];
    let root = home.map(|h| h.join("sessions"));
    for proj in root
        .iter()
        .filter_map(|s| std::fs::read_dir(s).ok())
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
    {
        let slug = proj.file_name().to_string_lossy().into_owned();
        let mut files: Vec<(f64, PathBuf)> = std::fs::read_dir(proj.path())
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "jsonl"))
            .map(|p| (mtime(&p), p))
            .collect();
        if files.is_empty() {
            continue;
        }
        files.sort_by(|a, b| b.0.total_cmp(&a.0));
        let total = files.len();
        let mut folder = String::new();
        let list: Vec<Value> = files
            .into_iter()
            .take(per_project)
            .map(|(modified, p)| {
                let id = p
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let (head, title) = session_head(&p);
                if folder.is_empty() {
                    folder = head["root"].as_str().unwrap_or_default().to_owned();
                }
                let team = proj.path().join(format!("{id}-team"));
                json!({"id": id, "title": title, "modified": modified, "active": is_active(modified),
                       "profile": head["profile"], "created": head["created"],
                       "bytes": std::fs::metadata(&p).map_or(0, |m| m.len()),
                       "team": team.join("mail.jsonl").is_file().then(|| format!("{id}-team"))})
            })
            .collect();
        // The folder may be a Windows path read on Linux, so split on both separators.
        let name = folder
            .rsplit(['/', '\\'])
            .find(|p| !p.is_empty())
            .map_or_else(|| slug.clone(), str::to_owned);
        projects.push(json!({"slug": slug, "name": name, "root": folder, "total": total,
                             "modified": list[0]["modified"], "active": list.iter().any(|s| s["active"] == true),
                             "sessions": list}));
    }
    projects.sort_by(|a, b| {
        b["modified"]
            .as_f64()
            .unwrap_or(0.0)
            .total_cmp(&a["modified"].as_f64().unwrap_or(0.0))
    });
    json!({"home": home.map(|h| h.display().to_string()), "projects": projects})
}

/// A session file's first line and the first thing the user asked, read from its first 256 KB.
fn session_head(p: &Path) -> (Value, String) {
    use std::io::Read;
    let mut buf = vec![];
    if let Ok(f) = std::fs::File::open(p) {
        let _ = f.take(256_000).read_to_end(&mut buf);
    }
    let text = String::from_utf8_lossy(&buf);
    let mut head = json!({});
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("session") => head = v,
            Some("message") if v["message"]["role"] == "user" => {
                let first = v["message"]["content"]
                    .as_str()
                    .unwrap_or("")
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("");
                return (head, clip(first.trim(), 140));
            }
            _ => {}
        }
    }
    (head, String::new())
}

/// Turns one chat message into what the code window shows: what was said, the model's reasoning, each tool
/// call and each tool result.
fn message_items(m: &Value, out: &mut Vec<Value>) {
    let text = m["content"].as_str().unwrap_or("").trim();
    match m["role"].as_str().unwrap_or("") {
        "user" => out.push(json!({"kind": "user", "text": clip(text, 6000)})),
        "assistant" => {
            if let Some(r) = m["reasoning"]
                .as_str()
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                out.push(json!({"kind": "reasoning", "text": clip(r, 3000)}));
            }
            if !text.is_empty() {
                out.push(json!({"kind": "assistant", "text": clip(text, 8000)}));
            }
            for c in m["tool_calls"].as_array().into_iter().flatten() {
                out.push(json!({"kind": "tool", "name": c["name"], "call": c["id"],
                                "args": clip(&c["arguments"].to_string(), 1200)}));
            }
        }
        "tool" => out.push(json!({"kind": "tool_end", "call": m["tool_call_id"],
                                  "ok": !text.starts_with("error"), "preview": clip(text, 2000)})),
        _ => {}
    }
}

/// A session file as conversation items, the last `limit` of them. Compaction shows as a marker; what came
/// before it stays, because the file keeps it.
pub fn transcript(p: &Path, limit: usize) -> Value {
    let text = read(p);
    let mut head = json!({});
    let mut items: Vec<Value> = vec![];
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("session") => head = v,
            Some("message") => message_items(&v["message"], &mut items),
            Some("compact") => items.push(json!({"kind": "info", "text": "Earlier conversation was compacted here."})),
            Some("mode") => items.push(json!({"kind": "info", "text": format!("Mode: {}", v["mode"].as_str().unwrap_or("?"))})),
            Some("totals") => {
                let t = &v["totals"]["totals"];
                items.push(json!({"kind": "stop", "reason": v["totals"]["stop"],
                                  "turns": t["requests"], "prompt_tokens": t["prompt_tokens"],
                                  "completion_tokens": t["completion_tokens"]}));
            }
            _ => {}
        }
    }
    let total = items.len();
    let skip = total.saturating_sub(limit.max(1));
    let items: Vec<Value> = items
        .into_iter()
        .enumerate()
        .skip(skip)
        .map(|(i, mut v)| {
            v["i"] = json!(i);
            v
        })
        .collect();
    let modified = mtime(p);
    json!({"id": head["id"], "root": head["root"], "profile": head["profile"], "created": head["created"],
           "modified": modified, "active": is_active(modified), "total": total, "items": items})
}

/// An agent's run log as the same kind of items: its task, each reply with the calls it made, and each tool
/// result.
pub fn agent_log(p: &Path, limit: usize) -> Value {
    let mut items: Vec<Value> = vec![];
    for v in tail_jsonl(p, limit.max(1)) {
        let t = v["t"].clone();
        let mut add = |mut item: Value| {
            item["t"] = t.clone();
            items.push(item);
        };
        let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_owned();
        match v["type"].as_str().unwrap_or("") {
            "task" => add(json!({"kind": "user", "text": clip(&s("text"), 6000)})),
            "steer" => add(json!({"kind": "user", "text": clip(&s("text"), 6000)})),
            "request" => {
                if !s("text").is_empty() {
                    add(json!({"kind": "assistant", "text": clip(&s("text"), 8000)}));
                }
                for c in v["tool_calls"].as_array().into_iter().flatten() {
                    add(json!({"kind": "tool", "name": c["name"], "call": c["id"],
                               "args": clip(&c["arguments"].to_string(), 1200)}));
                }
            }
            "tool" => add(
                json!({"kind": "tool_end", "name": v["tool"], "summary": v["summary"],
                                 "ok": v["ok"], "ms": v["ms"], "preview": clip(&s("output"), 2000)}),
            ),
            "nudge" => add(json!({"kind": "info", "text": clip(&s("text"), 400)})),
            "compact" => {
                add(json!({"kind": "info", "text": "Earlier conversation was compacted here."}))
            }
            "stop" => add(
                json!({"kind": "stop", "reason": v["reason"], "turns": v["turns"],
                                 "prompt_tokens": v["totals"]["prompt_tokens"],
                                 "completion_tokens": v["totals"]["completion_tokens"]}),
            ),
            _ => {}
        }
    }
    for (i, v) in items.iter_mut().enumerate() {
        v["i"] = json!(i);
    }
    let modified = mtime(p);
    json!({"modified": modified, "active": is_active(modified), "total": items.len(), "items": items})
}

const GPU_FIELDS: &str = "name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit,clocks.sm,fan.speed";

/// `nvidia-smi --query-gpu=… --format=csv,noheader,nounits`, one GPU per line.
pub fn parse_nvidia_smi(text: &str) -> Vec<Value> {
    let n = GPU_FIELDS.split(',').count();
    text.lines()
        .filter_map(|line| {
            let v: Vec<&str> = line.split(',').map(str::trim).collect();
            if v.len() < n {
                return None;
            }
            let num = |i: usize| v[i].parse::<f64>().ok();
            Some(
                json!({"name": v[0], "util": num(1), "mem_used": num(2), "mem_total": num(3),
                        "temp": num(4), "power": num(5), "power_limit": num(6), "clock": num(7),
                        "fan": num(8)}),
            )
        })
        .collect()
}

static GPU_CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

/// GPU readings, at most one `nvidia-smi` call per 1.5 s however many rooms are open.
pub fn gpu() -> Value {
    let mut cache = GPU_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, v)) = cache.as_ref()
        && at.elapsed() < Duration::from_millis(1500)
    {
        return v.clone();
    }
    let mut cmd = std::process::Command::new("nvidia-smi");
    cmd.arg(format!("--query-gpu={GPU_FIELDS}"))
        .arg("--format=csv,noheader,nounits");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut v = match cmd.output() {
        Ok(o) => {
            let gpus = parse_nvidia_smi(&String::from_utf8_lossy(&o.stdout));
            if gpus.is_empty() {
                let e: String = String::from_utf8_lossy(&o.stderr)
                    .trim()
                    .chars()
                    .take(200)
                    .collect();
                json!({"available": false, "gpus": [], "error": e})
            } else {
                json!({"available": true, "gpus": gpus})
            }
        }
        Err(e) => json!({"available": false, "gpus": [], "error": format!("nvidia-smi: {e}")}),
    };
    v["time"] = json!(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64())
    );
    *cache = Some((Instant::now(), v.clone()));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_parts() {
        let p = parse_plan(
            "# M3 — Live use\n\n## Tasks\n| # | Task | Owner | Acceptance check |\n|---|---|---|---|\n\
             | 1 | Compaction | w1 | tests pass |\n\n- [x] 1 Compaction\n- [ ] 2 Resume\n\n## Done when\n\
             - a long run keeps going\n- eval holds\n",
        );
        assert_eq!(p["title"], "M3 — Live use");
        assert_eq!(p["tasks"][0]["task"], "Compaction");
        assert_eq!(p["tasks"][0]["check"], "tests pass");
        assert_eq!(p["checks"][0]["done"], true);
        assert_eq!(p["checks"][1]["done"], false);
        assert_eq!(
            p["done_when"],
            json!(["a long run keeps going", "eval holds"])
        );
    }

    #[test]
    fn milestones_and_tracks() {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("milestones")).unwrap();
        std::fs::create_dir_all(r.join("docs")).unwrap();
        std::fs::create_dir_all(r.join("sub/.kc")).unwrap();
        for (f, t) in [
            ("M1-providers.md", "# M1 — Providers\n"),
            ("M2-agent.md", "# M2 — Agent\n## Done when\n- it runs\n"),
            ("M10-later.md", "# M10 — Later\n"),
            ("T-team.md", "# T — Team\n"),
        ] {
            std::fs::write(r.join("milestones").join(f), t).unwrap();
        }
        std::fs::write(
            r.join("docs/progress.md"),
            "# Progress\n\n## 2026-12-01 — M1 done\n- providers\n\n## 2026-12-09 — T1 and T2\n- notes\n",
        )
        .unwrap();
        std::fs::write(r.join("sub/.kc/plan.md"), "# Live\n- [ ] a\n").unwrap();
        let p = project_plan("X", r);
        let ms = p["milestones"].as_array().unwrap();
        let get = |id: &str| ms.iter().find(|m| m["id"] == id).unwrap().clone();
        assert_eq!(get("M1")["done"], true);
        assert_eq!(get("M2")["done"], false);
        assert_eq!(get("M2")["done_when"], json!(["it runs"]));
        assert_eq!(get("M10")["done"], false, "M1 must not count as M10");
        assert_eq!(get("T")["reached"], "T2");
        assert_eq!(p["progress"][0]["title"], "2026-12-09 — T1 and T2");
        assert_eq!(p["progress"][0]["first"], "notes");
        assert_eq!(p["live"][0]["title"], "Live");
        assert!(p["live"][0]["path"].as_str().unwrap().ends_with("plan.md"));
        assert_eq!(project_plan("Y", &r.join("nope"))["exists"], false);
    }

    #[test]
    fn team_mailboxes() {
        let d = tempfile::tempdir().unwrap();
        let team = d.path().join("sessions/proj/20261210-1-team");
        std::fs::create_dir_all(&team).unwrap();
        std::fs::write(
            team.join("mail.jsonl"),
            "{\"type\":\"mail\",\"from\":\"lead\",\"to\":\"w1\",\"kind\":\"brief\",\"text\":\"do it\"}\n\
             not json\n{\"type\":\"other\"}\n\
             {\"type\":\"mail\",\"from\":\"w1\",\"to\":\"lead\",\"kind\":\"report\",\"text\":\"done\"}\n",
        )
        .unwrap();
        std::fs::write(team.join("w1.jsonl"), "").unwrap();
        let eval = d.path().join("tmp/kc-eval-20261210-0316-team");
        std::fs::create_dir_all(&eval).unwrap();
        std::fs::write(
            eval.join("mail.jsonl"),
            "{\"type\":\"mail\",\"from\":\"lead\",\"to\":\"w1\",\"kind\":\"brief\",\"text\":\"x\"}\n",
        )
        .unwrap();
        std::fs::create_dir_all(d.path().join("tmp/other-team")).unwrap();
        // The session team is newer, so it comes first.
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options()
            .append(true)
            .open(team.join("mail.jsonl"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        let m = mailboxes(Some(d.path()), Some(&d.path().join("tmp")), 6, 40);
        assert_eq!(m["teams"].as_array().unwrap().len(), 2);
        assert_eq!(m["teams"][1]["project"], "eval");
        let t = &m["teams"][0];
        assert_eq!(t["project"], "proj");
        assert_eq!(t["messages"].as_array().unwrap().len(), 2);
        assert_eq!(
            t["agents"][0],
            json!({"id": "lead", "sent": 1, "got": 1, "last": "do it", "modified": 0.0, "active": true})
        );
        assert_eq!(t["logs"], json!(["w1"]));
        assert_eq!(mailboxes(None, None, 6, 40)["teams"], json!([]));
    }

    #[test]
    fn sessions_and_what_was_said() {
        let d = tempfile::tempdir().unwrap();
        let proj = d.path().join("sessions/D--Files-app");
        std::fs::create_dir_all(proj.join("20261211-1-team")).unwrap();
        std::fs::write(proj.join("20261211-1-team/mail.jsonl"), "").unwrap();
        std::fs::write(
            proj.join("20261211-1-team/w1.jsonl"),
            [
                json!({"t": 0.1, "type": "task", "text": "Fix the test"}),
                json!({"t": 2.0, "type": "request", "turn": 1, "text": "Reading it.",
                       "tool_calls": [{"id": "c1", "name": "read", "arguments": {"path": "a.rs"}}]}),
                json!({"t": 2.1, "type": "tool", "tool": "read", "summary": "read a.rs", "ok": true, "ms": 3, "output": "fn a() {}"}),
                json!({"t": 3.0, "type": "stop", "reason": "done", "turns": 1, "totals": {"prompt_tokens": 10}}),
            ]
            .map(|v| v.to_string())
            .join("\n"),
        )
        .unwrap();
        std::fs::write(
            proj.join("20261211-1.jsonl"),
            [
                json!({"type": "session", "id": "20261211-1", "root": "D:\\Files\\app", "profile": "local", "created": 1}),
                json!({"type": "message", "message": {"role": "system", "content": "rules"}}),
                json!({"type": "message", "message": {"role": "user", "content": "\nAdd a flag\nplease"}}),
                json!({"type": "message", "message": {"role": "assistant", "content": "On it.", "reasoning": "think",
                       "tool_calls": [{"id": "c1", "name": "edit", "arguments": {"path": "m.rs"}}]}}),
                json!({"type": "message", "message": {"role": "tool", "tool_call_id": "c1", "content": "error: no such file"}}),
                json!({"type": "compact", "messages": []}),
                json!({"type": "message", "message": {"role": "assistant", "content": "Done."}}),
            ]
            .map(|v| v.to_string())
            .join("\n"),
        )
        .unwrap();
        let desk = Desk {
            projects: vec![],
            kc_home: Some(d.path().to_path_buf()),
        };
        let s = desk.sessions();
        let p = &s["projects"][0];
        assert_eq!(p["slug"], "D--Files-app");
        assert_eq!(p["name"], "app");
        assert_eq!(p["sessions"][0]["title"], "Add a flag");
        assert_eq!(p["sessions"][0]["team"], "20261211-1-team");
        assert_eq!(p["sessions"][0]["active"], true, "just written");

        let t = desk.transcript("D--Files-app", "20261211-1", 100).unwrap();
        let kinds: Vec<&str> = t["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "user",
                "reasoning",
                "assistant",
                "tool",
                "tool_end",
                "info",
                "assistant"
            ]
        );
        assert_eq!(t["items"][4]["ok"], false);
        assert_eq!(t["total"], 7);
        let last = desk.transcript("D--Files-app", "20261211-1", 2).unwrap();
        assert_eq!(
            last["items"][0]["i"], 5,
            "items keep their place in the whole"
        );
        assert!(desk.transcript("..", "20261211-1", 10).is_none());
        assert!(desk.transcript("D--Files-app", "nope", 10).is_none());

        let a = desk.agent_log("20261211-1-team", "w1", 100).unwrap();
        let kinds: Vec<&str> = a["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["user", "assistant", "tool", "tool_end", "stop"]);
        assert!(desk.agent_log("20261211-1-team", "mail", 10).is_none());
        assert!(desk.agent_log("20261211-1-team", "../x", 10).is_none());
    }

    #[test]
    fn nvidia_smi_lines() {
        let g = parse_nvidia_smi(
            "NVIDIA GeForce RTX 5090, 37, 20480, 32607, 61, 212.40, 575.00, 2407, 30\nshort, 1\n",
        );
        assert_eq!(g.len(), 1);
        assert_eq!(g[0]["util"], 37.0);
        assert_eq!(g[0]["mem_total"], 32607.0);
        assert_eq!(g[0]["fan"], 30.0);
    }
}
