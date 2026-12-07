//! Sessions on disk: one JSONL file per session, appended as the conversation grows.
//!
//! ```text
//! {"type":"session","version":1,"id":"20261207-153901-1a2b","root":"D:\\proj","profile":"qwen4-35b-local","created":1796658000}
//! {"type":"message","message":{"role":"system","content":"..."}}
//! {"type":"message","message":{"role":"user","content":"..."}}
//! {"type":"compact","messages":[...]}      <- replaces everything before it
//! {"type":"mode","mode":"plan"}
//! {"type":"totals","totals":{...}}
//! ```
//!
//! Files live in `~/.kairos-code/sessions/<project-slug>/<id>.jsonl`, outside the project so they never end
//! up in its git status. Replaying the messages in order rebuilds exactly what was sent, so a resumed session
//! still matches the server's KV cache if the slot hasn't been reused.

use kc_providers::{Message, Role};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

pub struct SessionStore {
    pub id: String,
    pub path: PathBuf,
    out: std::fs::File,
}

/// What a session file holds after replay.
#[derive(Debug, Clone)]
pub struct SessionData {
    pub id: String,
    pub root: PathBuf,
    pub profile: String,
    pub messages: Vec<Message>,
    pub mode: Option<String>,
    pub compactions: u32,
    pub totals: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct SessionInfo {
    pub id: String,
    pub path: PathBuf,
    pub modified: std::time::SystemTime,
    /// First line of the first user message.
    pub title: String,
    pub messages: usize,
}

/// `D:\Files\Projects\x` -> `D--Files-Projects-x`.
pub fn slug(root: &Path) -> String {
    root.to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Where a project's sessions live: `<user_dir>/sessions/<slug>`.
pub fn dir_for(user_dir: &Path, root: &Path) -> PathBuf {
    user_dir.join("sessions").join(slug(root))
}

/// `YYYYMMDD-HHMMSS-xxxx` (UTC), sortable by time.
pub fn new_id() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let (y, m, d) = civil(secs / 86400);
    let s = secs % 86400;
    format!(
        "{y:04}{m:02}{d:02}-{:02}{:02}{:02}-{:04x}",
        s / 3600,
        s / 60 % 60,
        s % 60,
        (now.subsec_nanos() ^ std::process::id()) & 0xffff
    )
}

/// Days since 1970-01-01 to (year, month, day), Howard Hinnant's algorithm.
fn civil(days: u64) -> (i64, u32, u32) {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

impl SessionStore {
    /// Starts a new session file in `dir`.
    pub fn create(dir: &Path, root: &Path, profile: &str) -> std::io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let id = new_id();
        let path = dir.join(format!("{id}.jsonl"));
        let out = std::fs::OpenOptions::new()
            .create_new(true)
            .append(true)
            .open(&path)?;
        let mut s = Self { id, path, out };
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        s.write(
            json!({"type": "session", "version": 1, "id": s.id, "root": root,
            "profile": profile, "created": created}),
        );
        Ok(s)
    }

    /// Opens an existing session file to keep appending to it.
    pub fn reopen(path: &Path) -> std::io::Result<Self> {
        let out = std::fs::OpenOptions::new().append(true).open(path)?;
        let id = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Self {
            id,
            path: path.to_owned(),
            out,
        })
    }

    fn write(&mut self, v: Value) {
        // A full disk shouldn't stop the agent; the session file is a record, not the working state.
        let _ = writeln!(self.out, "{v}");
        let _ = self.out.flush();
    }

    pub fn message(&mut self, m: &Message) {
        self.write(json!({"type": "message", "message": m}));
    }

    pub fn compact(&mut self, messages: &[Message]) {
        self.write(json!({"type": "compact", "messages": messages}));
    }

    pub fn event(&mut self, kind: &str, mut v: Value) {
        if let Value::Object(o) = &mut v {
            o.insert("type".into(), json!(kind));
        }
        self.write(v);
    }
}

/// Replays a session file.
pub fn load(path: &Path) -> std::io::Result<SessionData> {
    let f = std::io::BufReader::new(std::fs::File::open(path)?);
    let mut d = SessionData {
        id: String::new(),
        root: PathBuf::new(),
        profile: String::new(),
        messages: Vec::new(),
        mode: None,
        compactions: 0,
        totals: None,
    };
    for line in f.lines() {
        let line = line?;
        // A line cut short by a crash is skipped rather than failing the whole session.
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match v["type"].as_str() {
            Some("session") => {
                d.id = v["id"].as_str().unwrap_or_default().to_owned();
                d.root = PathBuf::from(v["root"].as_str().unwrap_or_default());
                d.profile = v["profile"].as_str().unwrap_or_default().to_owned();
            }
            Some("message") => {
                if let Ok(m) = serde_json::from_value(v["message"].clone()) {
                    d.messages.push(m);
                }
            }
            Some("compact") => {
                if let Ok(ms) = serde_json::from_value(v["messages"].clone()) {
                    d.messages = ms;
                    d.compactions += 1;
                }
            }
            Some("mode") => d.mode = v["mode"].as_str().map(str::to_owned),
            Some("totals") => d.totals = Some(v["totals"].clone()),
            _ => {}
        }
    }
    Ok(d)
}

/// Sessions in `dir`, newest first.
pub fn list(dir: &Path) -> Vec<SessionInfo> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<SessionInfo> = rd
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            let path = e.path();
            let modified = e.metadata().ok()?.modified().ok()?;
            let d = load(&path).ok()?;
            let title = d
                .messages
                .iter()
                .find(|m| m.role == Role::User)
                .map(|m| m.content.lines().next().unwrap_or("").to_owned())
                .unwrap_or_default();
            Some(SessionInfo {
                id: d.id,
                path,
                modified,
                title,
                messages: d.messages.len(),
            })
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.modified));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_dated() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(20_429), (2025, 12, 7));
        assert_eq!(civil(11_016), (2000, 2, 29));
        let id = new_id();
        assert_eq!(id.len(), 20, "{id}");
    }

    #[test]
    fn replay_follows_compaction() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = SessionStore::create(dir.path(), Path::new("/p"), "prof").unwrap();
        s.message(&Message::system("sys"));
        s.message(&Message::user("one"));
        s.compact(&[Message::system("sys"), Message::user("summary")]);
        s.message(&Message::user("two"));
        s.event("mode", json!({"mode": "plan"}));
        drop(s);
        let files = list(dir.path());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].title, "summary");
        let d = load(&files[0].path).unwrap();
        assert_eq!(d.profile, "prof");
        assert_eq!(d.compactions, 1);
        assert_eq!(d.mode.as_deref(), Some("plan"));
        let texts: Vec<&str> = d.messages.iter().map(|m| m.content.as_str()).collect();
        assert_eq!(texts, ["sys", "summary", "two"]);
        let mut again = SessionStore::reopen(&files[0].path).unwrap();
        again.message(&Message::user("three"));
        assert_eq!(load(&files[0].path).unwrap().messages.len(), 4);
    }
}
