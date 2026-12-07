//! JSONL run log: one object per line with a timestamp (seconds since the run started) and a type.

use serde_json::{Value, json};
use std::io::Write;
use std::time::Instant;

pub struct RunLog {
    out: Option<std::io::BufWriter<std::fs::File>>,
    start: Instant,
}

impl RunLog {
    pub fn none() -> Self {
        Self {
            out: None,
            start: Instant::now(),
        }
    }

    pub fn to_file(path: &std::path::Path) -> std::io::Result<Self> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self {
            out: Some(std::io::BufWriter::new(f)),
            start: Instant::now(),
        })
    }

    pub fn write(&mut self, kind: &str, mut v: Value) {
        let Some(out) = &mut self.out else { return };
        let t = (self.start.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
        if let Value::Object(o) = &mut v {
            o.insert("t".into(), json!(t));
            o.insert("type".into(), json!(kind));
        }
        let _ = writeln!(out, "{v}");
        let _ = out.flush();
    }
}
