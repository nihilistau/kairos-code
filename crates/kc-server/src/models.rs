//! Models for the room's settings: which profiles kc can run with, whether their servers answer, what
//! OpenRouter offers, which GGUF files sit in the model folders, and new profiles written from all that.
//!
//! Profiles the room adds go in `<KC_HOME>/profiles` (usually `~/.kairos-code/profiles`), the folder kc
//! already reads its user's own profiles from, so `kc -P <name>` and every other command see them too. Only
//! profiles in that folder can be removed from here. Keys are reported as found or missing, never shown.

use kc_config::profile::{self, BackendKind, Origin, Profile, ProfileError};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the model settings need from the server: its default profile and where user profiles go.
#[derive(Clone, Debug, Default)]
pub struct Models {
    /// The profile a task uses when it names none (`kc serve -P`).
    pub default: String,
    /// `<KC_HOME>/profiles`.
    pub user_dir: Option<PathBuf>,
}

/// A profile's backend as it is written in a TOML file.
pub fn backend_name(b: &BackendKind) -> &'static str {
    match b {
        BackendKind::OpenaiCompat => "openai-compat",
        BackendKind::Anthropic => "anthropic",
        BackendKind::SpDaemon => "sp-daemon",
    }
}

/// On this machine: a loopback address.
pub fn is_local(base_url: &str) -> bool {
    let u = base_url.to_ascii_lowercase();
    let host = u
        .split("://")
        .nth(1)
        .unwrap_or(&u)
        .split(['/', ':'])
        .next()
        .unwrap_or("");
    // `[::1]` splits at its first ':' into "[".
    matches!(host, "localhost" | "0.0.0.0" | "[") || host.starts_with("127.")
}

/// Every profile as one JSON object. A profile that won't load still gets a row, with its error. The key is
/// reported as `found`, `missing` or `not needed`, never as itself.
pub fn rows_of(list: &[(String, Origin, Result<Profile, ProfileError>)]) -> Vec<Value> {
    let origin_of = |o: &Origin| match o {
        Origin::File(path) => path.display().to_string(),
        Origin::BuiltIn => "built in".to_owned(),
    };
    list.iter()
        .map(|(name, origin, loaded)| match loaded {
            Ok(p) => json!({
                "name": name,
                "origin": origin_of(origin),
                "backend": backend_name(&p.backend),
                "base_url": p.base_url,
                "model": p.model,
                "context": p.context,
                "vision": p.vision,
                "key": match &p.key {
                    None => "not needed",
                    Some(k) if k.resolve().is_ok() => "found",
                    Some(_) => "missing",
                },
            }),
            Err(e) => json!({
                "name": name,
                "origin": origin_of(origin),
                "error": e.to_string(),
            }),
        })
        .collect()
}

impl Models {
    /// Every profile, with what the settings show besides the `kc profiles --json` fields: whether it is
    /// local, whether thinking is on, and whether the room may remove it.
    pub fn list(&self) -> Value {
        let list = profile::list();
        let mut rows = rows_of(&list);
        for (row, (_, origin, loaded)) in rows.iter_mut().zip(&list) {
            if let Ok(p) = loaded {
                row["local"] = json!(is_local(&p.base_url));
                row["thinking"] = json!(p.reasoning.thinking);
                if !p.quirks.is_empty() {
                    row["notes"] = json!(p.quirks);
                }
            }
            row["removable"] = json!(self.owns(origin));
        }
        json!({
            "default": self.default,
            "user_dir": self.user_dir.as_ref().map(|d| d.display().to_string()),
            "profiles": rows,
        })
    }

    fn owns(&self, origin: &Origin) -> bool {
        match (origin, &self.user_dir) {
            (Origin::File(p), Some(d)) => p.parent() == Some(d.as_path()),
            _ => false,
        }
    }

    /// Writes a new profile into the user folder. Refuses a name that is taken there unless `replace`.
    pub fn add(&self, req: &NewProfile) -> Result<Value, String> {
        let dir = self
            .user_dir
            .as_ref()
            .ok_or("no home folder for profiles (set KC_HOME)")?;
        let text = req.to_toml()?;
        let path = dir.join(format!("{}.toml", req.name));
        if !req.replace {
            if path.exists() {
                return Err(format!(
                    "{} already exists; pick another name or replace it",
                    path.display()
                ));
            }
            // A built-in or repo profile of that name would be shadowed without anyone saying so.
            if profile::named(&req.name).is_ok() {
                return Err(format!(
                    "there is already a profile named {}; pick another name",
                    req.name
                ));
            }
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(json!({"ok": true, "name": req.name, "path": path.display().to_string()}))
    }

    /// Removes a profile the user folder holds. Built-in and repo profiles stay.
    pub fn remove(&self, name: &str) -> Result<(), String> {
        if !valid_name(name) {
            return Err(format!("bad profile name {name:?}"));
        }
        let dir = self
            .user_dir
            .as_ref()
            .ok_or("no home folder for profiles")?;
        let path = dir.join(format!("{name}.toml"));
        if !path.is_file() {
            return Err(format!(
                "{name} isn't one of your profiles in {} (built-in and repo profiles can't be removed here)",
                dir.display()
            ));
        }
        std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// A profile the room asks for. `kind` fills in what each kind always has.
#[derive(Debug, Clone, Deserialize)]
pub struct NewProfile {
    pub name: String,
    /// `openrouter` (key from OPENROUTER_API_KEY or ~/.kairos-code/keys/openrouter.txt) or `local`
    /// (a server on this machine, no key).
    pub kind: String,
    pub model: String,
    pub base_url: Option<String>,
    pub context: Option<u32>,
    #[serde(default)]
    pub thinking: bool,
    #[serde(default)]
    pub vision: bool,
    /// A line for people, such as which GGUF file the local server should have loaded.
    pub note: Option<String>,
    #[serde(default)]
    pub replace: bool,
}

/// A TOML basic string. JSON's escapes are all valid TOML escapes.
fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

impl NewProfile {
    pub fn to_toml(&self) -> Result<String, String> {
        if !valid_name(&self.name) {
            return Err(format!(
                "profile name {:?}: use letters, digits, '-', '_' or '.'",
                self.name
            ));
        }
        let model = self.model.trim();
        if model.is_empty() {
            return Err("model is required".into());
        }
        let mut t = String::new();
        let (base, key, sampler) = match self.kind.as_str() {
            "openrouter" => (
                self.base_url
                    .clone()
                    .unwrap_or_else(|| "https://openrouter.ai/api/v1".into()),
                Some(("OPENROUTER_API_KEY", "~/.kairos-code/keys/openrouter.txt")),
                "temperature = 0.6\nmax_tokens = 64000\n",
            ),
            "local" => (
                self.base_url
                    .clone()
                    .unwrap_or_else(|| "http://127.0.0.1:8080".into()),
                None,
                "temperature = 0.6\ntop_p = 0.95\ntop_k = 20\nmin_p = 0.0\nmax_tokens = 32000\n",
            ),
            other => return Err(format!("unknown kind {other:?} (openrouter or local)")),
        };
        if !(base.starts_with("http://") || base.starts_with("https://")) {
            return Err(format!(
                "base_url {base:?} should start with http:// or https://"
            ));
        }
        let context = self
            .context
            .unwrap_or(if self.kind == "local" { 131072 } else { 262144 });
        t.push_str(&format!(
            "# Added from the Kairos room's settings ({} model).\n",
            self.kind
        ));
        t.push_str(&format!("name = {}\n", q(&self.name)));
        t.push_str("backend = \"openai-compat\"\n");
        t.push_str(&format!("base_url = {}\n", q(&base)));
        t.push_str(&format!("model = {}\n", q(model)));
        t.push_str(&format!("context = {context}\n"));
        if self.vision {
            t.push_str("vision = true\n");
        }
        if let Some(n) = self
            .note
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
        {
            t.push_str(&format!("quirks = [{}]\n", q(n)));
        }
        if let Some((env, file)) = key {
            t.push_str(&format!("\n[key]\nenv = {}\nfile = {}\n", q(env), q(file)));
        }
        t.push_str(&format!(
            "\n[reasoning]\nthinking = {}\nbudget = 16000\n",
            self.thinking
        ));
        t.push_str("\n[sampler]\n");
        t.push_str(sampler);
        // What kc will read back is what was asked for.
        let p = Profile::from_toml(&t, Path::new(&self.name)).map_err(|e| e.to_string())?;
        if p.model != model || p.base_url != base {
            return Err("the profile didn't read back as written".into());
        }
        Ok(t)
    }
}

/// Whether a server answers at `base_url`, and what models it says it has loaded. llama-server's `/props`
/// also names the file it loaded.
pub async fn probe(http: &reqwest::Client, base_url: &str) -> Value {
    let base = base_url.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let get = |url: String| {
        let http = http.clone();
        async move {
            let r = http
                .get(&url)
                .timeout(Duration::from_millis(1500))
                .send()
                .await
                .ok()?;
            if !r.status().is_success() {
                return None;
            }
            let bytes = r.bytes().await.ok()?;
            serde_json::from_slice::<Value>(&bytes).ok()
        }
    };
    let (models, props) = tokio::join!(
        get(format!("{root}/v1/models")),
        get(format!("{root}/props"))
    );
    let ids: Vec<Value> = models
        .as_ref()
        .and_then(|m| m["data"].as_array())
        .map(|a| a.iter().filter_map(|m| m.get("id").cloned()).collect())
        .unwrap_or_default();
    let file = props
        .as_ref()
        .and_then(|p| p["model_path"].as_str())
        .map(str::to_owned);
    json!({"online": models.is_some() || props.is_some(), "models": ids, "file": file})
}

/// OpenRouter's `/models` answer cut to what the picker shows. Prices are dollars per million tokens.
pub fn openrouter_catalog(raw: &Value) -> Value {
    let per_m = |v: &Value| {
        v.as_str()
            .and_then(|s| s.parse::<f64>().ok())
            .or_else(|| v.as_f64())
            .map(|p| (p * 1e6 * 1000.0).round() / 1000.0)
    };
    let mut models: Vec<Value> = raw["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let id = m["id"].as_str()?;
            let params = m["supported_parameters"].as_array();
            let has = |p: &str| params.is_some_and(|a| a.iter().any(|x| x.as_str() == Some(p)));
            Some(json!({
                "id": id,
                "name": m["name"].as_str().unwrap_or(id),
                "context": m["context_length"].as_u64(),
                "in": per_m(&m["pricing"]["prompt"]),
                "out": per_m(&m["pricing"]["completion"]),
                "vision": m["architecture"]["input_modalities"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("image"))),
                "reasoning": has("reasoning"),
                "tools": has("tools"),
            }))
        })
        .collect();
    models.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    json!({"models": models})
}

// ---- GGUF files ----

/// llama.cpp's `general.file_type` numbers.
pub fn file_type_name(n: u64) -> Option<&'static str> {
    Some(match n {
        0 => "F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4",
        _ => return None,
    })
}

/// What a GGUF file's header says about it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct GgufInfo {
    pub arch: Option<String>,
    pub name: Option<String>,
    pub size_label: Option<String>,
    /// `general.type`: `model`, or `adapter` for a LoRA.
    pub kind: Option<String>,
    pub file_type: Option<u64>,
    pub context: Option<u64>,
    pub split_no: Option<u64>,
    pub split_count: Option<u64>,
    pub tensors: u64,
}

fn rd<const N: usize>(r: &mut impl Read) -> std::io::Result<[u8; N]> {
    let mut b = [0u8; N];
    r.read_exact(&mut b)?;
    Ok(b)
}

fn bad(msg: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, msg.to_owned())
}

fn read_str<R: Read + Seek>(r: &mut R, keep: bool) -> std::io::Result<Option<String>> {
    let n = u64::from_le_bytes(rd(r)?);
    if n > 64 << 20 {
        return Err(bad("string too long"));
    }
    if !keep {
        r.seek(SeekFrom::Current(n as i64))?;
        return Ok(None);
    }
    let mut b = vec![0u8; n as usize];
    r.read_exact(&mut b)?;
    Ok(Some(String::from_utf8_lossy(&b).into_owned()))
}

/// Size of a fixed-width GGUF value type, `None` for strings and arrays.
fn fixed(ty: u32) -> std::io::Result<Option<u64>> {
    Ok(match ty {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        8 | 9 => None,
        _ => return Err(bad("unknown GGUF value type")),
    })
}

/// A scalar as a number, or skips whatever it is.
fn read_val<R: Read + Seek>(r: &mut R, ty: u32, keep: bool) -> std::io::Result<Option<Value>> {
    Ok(match ty {
        0 => Some(json!(u8::from_le_bytes(rd(r)?))),
        1 => Some(json!(i8::from_le_bytes(rd(r)?))),
        2 => Some(json!(u16::from_le_bytes(rd(r)?))),
        3 => Some(json!(i16::from_le_bytes(rd(r)?))),
        4 => Some(json!(u32::from_le_bytes(rd(r)?))),
        5 => Some(json!(i32::from_le_bytes(rd(r)?))),
        6 => Some(json!(f32::from_le_bytes(rd(r)?))),
        7 => Some(json!(rd::<1>(r)?[0] != 0)),
        10 => Some(json!(u64::from_le_bytes(rd(r)?))),
        11 => Some(json!(i64::from_le_bytes(rd(r)?))),
        12 => Some(json!(f64::from_le_bytes(rd(r)?))),
        8 => read_str(r, keep)?.map(Value::String),
        9 => {
            let et = u32::from_le_bytes(rd(r)?);
            let n = u64::from_le_bytes(rd(r)?);
            match fixed(et)? {
                Some(w) => {
                    r.seek(SeekFrom::Current((w * n) as i64))?;
                }
                None => {
                    if n > 16 << 20 {
                        return Err(bad("array too long"));
                    }
                    for _ in 0..n {
                        read_val(r, et, false)?;
                    }
                }
            }
            None
        }
        _ => return Err(bad("unknown GGUF value type")),
    })
}

/// Reads a GGUF header's key-values (not the tensor data).
pub fn gguf_info<R: Read + Seek>(r: &mut R) -> std::io::Result<GgufInfo> {
    if &rd::<4>(r)? != b"GGUF" {
        return Err(bad("not a GGUF file"));
    }
    let version = u32::from_le_bytes(rd(r)?);
    if !(2..=3).contains(&version) {
        return Err(bad("unsupported GGUF version"));
    }
    let tensors = u64::from_le_bytes(rd(r)?);
    let kvs = u64::from_le_bytes(rd(r)?);
    if kvs > 1 << 20 {
        return Err(bad("too many keys"));
    }
    let mut info = GgufInfo {
        tensors,
        ..Default::default()
    };
    let mut ctx_by_arch: Vec<(String, u64)> = vec![];
    for _ in 0..kvs {
        let key = read_str(r, true)?.unwrap_or_default();
        let ty = u32::from_le_bytes(rd(r)?);
        let wanted = key.starts_with("general.")
            || key.starts_with("split.")
            || key.ends_with(".context_length");
        let v = read_val(r, ty, wanted)?;
        let Some(v) = v.filter(|_| wanted) else {
            continue;
        };
        match key.as_str() {
            "general.architecture" => info.arch = v.as_str().map(str::to_owned),
            "general.name" => info.name = v.as_str().map(str::to_owned),
            "general.size_label" => info.size_label = v.as_str().map(str::to_owned),
            "general.type" => info.kind = v.as_str().map(str::to_owned),
            "general.file_type" => info.file_type = v.as_u64(),
            "split.no" => info.split_no = v.as_u64(),
            "split.count" => info.split_count = v.as_u64(),
            k => {
                if let (Some(a), Some(n)) = (k.strip_suffix(".context_length"), v.as_u64()) {
                    ctx_by_arch.push((a.to_owned(), n));
                }
            }
        }
    }
    info.context = ctx_by_arch
        .iter()
        .find(|(a, _)| Some(a) == info.arch.as_ref())
        .map(|(_, n)| *n);
    Ok(info)
}

/// What a file is for, from its header and name.
fn role(name: &str, info: &GgufInfo) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if info.arch.as_deref() == Some("clip") || lower.starts_with("mmproj") {
        "vision projector"
    } else if info.split_no.unwrap_or(0) > 0 {
        // A later part: llama.cpp loads it with the first; split-off tables (per-layer embeddings) are these.
        "extra part"
    } else if info.kind.as_deref() == Some("adapter") || lower.contains("lora") {
        "adapter"
    } else if info.arch.is_none() {
        "extra part"
    } else {
        "model"
    }
}

/// The GGUF files under each folder (three levels down at most), with what their headers say.
pub fn scan(dirs: &[PathBuf]) -> Value {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth > 0 && !name.starts_with('.') && !SKIP.contains(&name.as_str()) {
                    walk(&p, depth - 1, out);
                }
            } else if name.to_ascii_lowercase().ends_with(".gguf") && out.len() < 500 {
                out.push(p);
            }
        }
    }
    const SKIP: &[&str] = &[
        "node_modules",
        "__pycache__",
        ".git",
        "target",
        "venv",
        ".venv",
    ];
    let folders: Vec<Value> = dirs
        .iter()
        .map(|dir| {
            let mut files = vec![];
            walk(dir, 3, &mut files);
            let files: Vec<Value> = files
                .iter()
                .map(|p| {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let bytes = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    let mut row = json!({
                        "path": p.display().to_string(),
                        "folder": p.parent().map(|d| d.display().to_string()),
                        "file": name,
                        "bytes": bytes,
                    });
                    match std::fs::File::open(p).and_then(|f| gguf_info(&mut BufReader::new(f))) {
                        Ok(i) => {
                            row["role"] = json!(role(&name, &i));
                            row["arch"] = json!(i.arch);
                            row["name"] = json!(i.name);
                            row["size_label"] = json!(i.size_label);
                            row["quant"] = json!(i.file_type.and_then(file_type_name));
                            row["context"] = json!(i.context);
                            if let (Some(n), Some(c)) = (i.split_no, i.split_count) {
                                row["split"] = json!([n + 1, c]);
                            }
                        }
                        Err(e) => row["error"] = json!(e.to_string()),
                    }
                    row
                })
                .collect();
            json!({"dir": dir.display().to_string(), "exists": dir.is_dir(), "files": files})
        })
        .collect();
    json!({"folders": folders})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn kv_str(out: &mut Vec<u8>, k: &str, v: &str) {
        out.extend((k.len() as u64).to_le_bytes());
        out.extend(k.as_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }

    fn kv_u32(out: &mut Vec<u8>, k: &str, v: u32) {
        out.extend((k.len() as u64).to_le_bytes());
        out.extend(k.as_bytes());
        out.extend(4u32.to_le_bytes());
        out.extend(v.to_le_bytes());
    }

    fn header(kvs: usize, tensors: u64) -> Vec<u8> {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(tensors.to_le_bytes());
        b.extend((kvs as u64).to_le_bytes());
        b
    }

    #[test]
    fn reads_a_gguf_header_and_skips_big_arrays() {
        let mut b = header(7, 911);
        kv_str(&mut b, "general.architecture", "qwen4exp");
        kv_str(&mut b, "general.name", "Qwen4 35B A3B GSQ-RCO");
        // tokenizer.ggml.tokens: an array of strings, skipped.
        let k = "tokenizer.ggml.tokens";
        b.extend((k.len() as u64).to_le_bytes());
        b.extend(k.as_bytes());
        b.extend(9u32.to_le_bytes());
        b.extend(8u32.to_le_bytes());
        b.extend(3u64.to_le_bytes());
        for t in ["a", "bb", "ccc"] {
            b.extend((t.len() as u64).to_le_bytes());
            b.extend(t.as_bytes());
        }
        // An array of u32, skipped by seeking.
        let k = "qwen4exp.rope.dimension_sections";
        b.extend((k.len() as u64).to_le_bytes());
        b.extend(k.as_bytes());
        b.extend(9u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend(4u64.to_le_bytes());
        b.extend([0u8; 16]);
        kv_u32(&mut b, "qwen4exp.context_length", 1_048_576);
        kv_u32(&mut b, "general.file_type", 28);
        // split.no is a u16 in llama.cpp's files.
        let k = "split.no";
        b.extend((k.len() as u64).to_le_bytes());
        b.extend(k.as_bytes());
        b.extend(2u32.to_le_bytes());
        b.extend(0u16.to_le_bytes());
        let i = gguf_info(&mut Cursor::new(b)).unwrap();
        assert_eq!(i.arch.as_deref(), Some("qwen4exp"));
        assert_eq!(i.name.as_deref(), Some("Qwen4 35B A3B GSQ-RCO"));
        assert_eq!(i.context, Some(1_048_576));
        assert_eq!(i.file_type.and_then(file_type_name), Some("IQ2_S"));
        assert_eq!(i.split_no, Some(0));
        assert_eq!(i.tensors, 911);
        assert_eq!(role("x-00001-of-00002.gguf", &i), "model");
        assert!(gguf_info(&mut Cursor::new(b"GGML....".to_vec())).is_err());
    }

    #[test]
    fn second_split_parts_and_projectors_are_not_models() {
        let part = GgufInfo {
            split_no: Some(1),
            split_count: Some(2),
            tensors: 1,
            ..Default::default()
        };
        assert_eq!(role("Qwen4-35B-A3B-ngram-Q8_0.gguf", &part), "extra part");
        let clip = GgufInfo {
            arch: Some("clip".into()),
            tensors: 300,
            ..Default::default()
        };
        assert_eq!(role("mmproj-BF16.gguf", &clip), "vision projector");
        assert_eq!(file_type_name(30), Some("IQ4_XS"));
    }

    #[test]
    fn new_profiles_read_back_and_carry_no_key() {
        let p = NewProfile {
            name: "or-test".into(),
            kind: "openrouter".into(),
            model: "qwen/qwen4-35b-a3b".into(),
            base_url: None,
            context: Some(1_048_576),
            thinking: true,
            vision: true,
            note: Some("say \"hi\"".into()),
            replace: false,
        };
        let t = p.to_toml().unwrap();
        let back = Profile::from_toml(&t, Path::new("x")).unwrap();
        assert_eq!(back.base_url, "https://openrouter.ai/api/v1");
        assert_eq!(back.context, 1_048_576);
        assert!(back.reasoning.thinking && back.vision);
        assert_eq!(back.quirks, vec!["say \"hi\"".to_string()]);
        let k = back.key.unwrap();
        assert_eq!(k.env.as_deref(), Some("OPENROUTER_API_KEY"));

        let local = NewProfile {
            name: "qwen4-iq2s".into(),
            kind: "local".into(),
            model: "qwen4-35b".into(),
            base_url: None,
            context: None,
            thinking: false,
            vision: false,
            note: None,
            replace: false,
        };
        let back = Profile::from_toml(&local.to_toml().unwrap(), Path::new("x")).unwrap();
        assert!(back.key.is_none());
        assert!(is_local(&back.base_url));
        assert_eq!(back.context, 131072);

        for bad in ["", "../x", "a b", ".hidden", "x/y"] {
            let p = NewProfile {
                name: bad.into(),
                ..local.clone()
            };
            assert!(p.to_toml().is_err(), "{bad:?} should be refused");
        }
        let p = NewProfile {
            kind: "elsewhere".into(),
            ..local.clone()
        };
        assert!(p.to_toml().is_err());
    }

    #[test]
    fn adds_and_removes_only_its_own_profiles() {
        let dir = tempfile::tempdir().unwrap();
        let m = Models {
            default: "x".into(),
            user_dir: Some(dir.path().join("profiles")),
        };
        let p = NewProfile {
            name: "mine".into(),
            kind: "local".into(),
            model: "m".into(),
            base_url: Some("http://127.0.0.1:8091".into()),
            context: Some(4096),
            thinking: false,
            vision: false,
            note: None,
            replace: false,
        };
        m.add(&p).unwrap();
        assert!(m.add(&p).is_err(), "a second add with the same name");
        m.add(&NewProfile {
            replace: true,
            ..p.clone()
        })
        .unwrap();
        assert!(m.remove("qwen4-35b-engine").is_err());
        m.remove("mine").unwrap();
        assert!(!dir.path().join("profiles/mine.toml").exists());
    }

    #[test]
    fn local_means_loopback() {
        assert!(is_local("http://127.0.0.1:8090"));
        assert!(is_local("http://localhost:8080/v1"));
        assert!(!is_local("https://openrouter.ai/api/v1"));
        assert!(!is_local("http://192.168.1.5:8080"));
    }

    #[test]
    fn openrouter_catalog_in_dollars_per_million() {
        let raw = json!({"data": [
            {"id": "z/b", "name": "B", "context_length": 1000, "pricing": {"prompt": "0.0000002", "completion": "0.000001"},
             "architecture": {"input_modalities": ["text", "image"]}, "supported_parameters": ["tools", "reasoning"]},
            {"id": "a/a", "pricing": {"prompt": "0", "completion": "0"}}
        ]});
        let c = openrouter_catalog(&raw);
        let m = c["models"].as_array().unwrap();
        assert_eq!(m[0]["id"], "a/a");
        assert_eq!(m[0]["name"], "a/a");
        assert_eq!(m[1]["in"], json!(0.2));
        assert_eq!(m[1]["out"], json!(1.0));
        assert_eq!(m[1]["vision"], json!(true));
        assert_eq!(m[1]["reasoning"], json!(true));
    }
}
