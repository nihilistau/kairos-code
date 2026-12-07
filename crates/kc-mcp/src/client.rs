//! MCP client: JSON-RPC 2.0 over a child process's stdio, or over streamable HTTP.
//!
//! Blocking on purpose: tools run on the agent loop's blocking threads, and one request at a time per server
//! is all the agent needs. Server-to-client requests (`ping`, anything else) are answered so the server
//! doesn't stall; notifications are ignored.

use crate::config::{ServerConfig, Transport};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// A tool as the server describes it.
#[derive(Debug, Clone)]
pub struct RemoteTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    /// The server says the tool doesn't change anything (`annotations.readOnlyHint`).
    pub read_only: bool,
}

pub struct Client {
    pub name: String,
    conn: Mutex<Conn>,
    next_id: AtomicU64,
    timeout: Duration,
    /// `serverInfo` from the handshake.
    pub server_info: Value,
    /// The server's usage notes, if it sent any.
    pub instructions: Option<String>,
}

enum Conn {
    Stream {
        writer: Box<dyn Write + Send>,
        lines: mpsc::Receiver<String>,
        child: Option<Child>,
    },
    Http {
        http: reqwest::blocking::Client,
        url: String,
        headers: Vec<(String, String)>,
        session: Option<String>,
        initialized: bool,
    },
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Ok(mut c) = self.conn.lock()
            && let Conn::Stream {
                child: Some(child), ..
            } = &mut *c
        {
            kc_tools::kill_tree(child.id());
            // In case the tree kill missed it: waiting on a live server whose stdin we still hold would hang.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Client {
    /// Starts or reaches the server and does the handshake.
    pub fn connect(cfg: &ServerConfig) -> Result<Self, String> {
        let conn = match &cfg.transport {
            Transport::Stdio {
                command,
                args,
                env,
                cwd,
            } => {
                let mut child = spawn(command, args, env, cwd.as_deref())
                    .map_err(|e| format!("starting {command}: {e}"))?;
                let stdin = child.stdin.take().ok_or("no stdin")?;
                let stdout = child.stdout.take().ok_or("no stdout")?;
                Conn::Stream {
                    writer: Box::new(stdin),
                    lines: read_lines(BufReader::new(stdout)),
                    child: Some(child),
                }
            }
            Transport::Http { url, headers } => Conn::Http {
                http: reqwest::blocking::Client::builder()
                    .timeout(cfg.timeout)
                    .build()
                    .map_err(|e| e.to_string())?,
                url: url.clone(),
                headers: headers.clone(),
                session: None,
                initialized: false,
            },
        };
        Self::handshake(&cfg.name, conn, cfg.timeout)
    }

    /// A client over any pair of streams, for tests and in-process servers.
    pub fn over_streams(
        name: &str,
        writer: Box<dyn Write + Send>,
        reader: Box<dyn BufRead + Send>,
        timeout: Duration,
    ) -> Result<Self, String> {
        let conn = Conn::Stream {
            writer,
            lines: read_lines(reader),
            child: None,
        };
        Self::handshake(name, conn, timeout)
    }

    fn handshake(name: &str, conn: Conn, timeout: Duration) -> Result<Self, String> {
        let mut c = Self {
            name: name.to_owned(),
            conn: Mutex::new(conn),
            next_id: AtomicU64::new(1),
            timeout,
            server_info: Value::Null,
            instructions: None,
        };
        let init = c.request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": {"name": "kairos-code", "version": env!("CARGO_PKG_VERSION")},
            }),
        )?;
        c.server_info = init["serverInfo"].clone();
        c.instructions = init["instructions"].as_str().map(str::to_owned);
        c.notify("notifications/initialized", json!({}))?;
        if let Conn::Http { initialized, .. } = &mut *c.conn.lock().map_err(|e| e.to_string())? {
            *initialized = true;
        }
        Ok(c)
    }

    /// Every tool the server offers (following `nextCursor`).
    pub fn list_tools(&self) -> Result<Vec<RemoteTool>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let r = self.request("tools/list", params)?;
            for t in r["tools"].as_array().into_iter().flatten() {
                let Some(name) = t["name"].as_str() else {
                    continue;
                };
                out.push(RemoteTool {
                    name: name.to_owned(),
                    description: t["description"].as_str().unwrap_or("").to_owned(),
                    input_schema: t
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"})),
                    read_only: t["annotations"]["readOnlyHint"].as_bool() == Some(true),
                });
            }
            cursor = r["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                return Ok(out);
            }
        }
    }

    /// Calls a tool; the result's text content, or Err with it when the server flags an error.
    pub fn call_tool(&self, name: &str, args: &Value) -> Result<String, String> {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}))?;
        let text = content_text(&r);
        if r["isError"].as_bool() == Some(true) {
            Err(text)
        } else {
            Ok(text)
        }
    }

    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        let reply = match &mut *conn {
            Conn::Stream { writer, lines, .. } => {
                send(writer.as_mut(), &msg)?;
                let deadline = Instant::now() + self.timeout;
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    let line = match lines.recv_timeout(left) {
                        Ok(l) => l,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            return Err(format!(
                                "{}: no answer to {method} in {}s",
                                self.name,
                                self.timeout.as_secs()
                            ));
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(format!("{}: the server exited", self.name));
                        }
                    };
                    let Ok(v) = serde_json::from_str::<Value>(&line) else {
                        continue; // logging on stdout, most likely
                    };
                    if let Some(reply) = answer_server_request(&v) {
                        send(writer.as_mut(), &reply)?;
                        continue;
                    }
                    if v["id"].as_u64() == Some(id) {
                        break v;
                    }
                }
            }
            Conn::Http {
                http,
                url,
                headers,
                session,
                initialized,
            } => {
                let resp = post(http, url, headers, session.as_deref(), *initialized, &msg)?;
                if let Some(s) = resp
                    .headers()
                    .get("mcp-session-id")
                    .and_then(|v| v.to_str().ok())
                {
                    *session = Some(s.to_owned());
                }
                let sse = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|c| c.starts_with("text/event-stream"));
                let body = resp.text().map_err(|e| e.to_string())?;
                if sse {
                    sse_messages(&body)
                        .into_iter()
                        .find(|v| v["id"].as_u64() == Some(id))
                        .ok_or_else(|| {
                            format!("{}: no answer to {method} in the stream", self.name)
                        })?
                } else {
                    serde_json::from_str(&body)
                        .map_err(|e| format!("{}: bad reply to {method}: {e}", self.name))?
                }
            }
        };
        if let Some(e) = reply.get("error") {
            return Err(format!(
                "{}: {} ({})",
                self.name,
                e["message"].as_str().unwrap_or("error"),
                e["code"]
            ));
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        let mut conn = self.conn.lock().map_err(|e| e.to_string())?;
        match &mut *conn {
            Conn::Stream { writer, .. } => send(writer.as_mut(), &msg),
            Conn::Http {
                http,
                url,
                headers,
                session,
                initialized,
            } => post(http, url, headers, session.as_deref(), *initialized, &msg).map(|_| ()),
        }
    }
}

fn spawn(
    command: &str,
    args: &[String],
    env: &[(String, String)],
    cwd: Option<&std::path::Path>,
) -> std::io::Result<Child> {
    let build = |program: &str, pre: &[&str]| {
        let mut c = Command::new(program);
        c.args(pre)
            .args(args)
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(d) = cwd {
            c.current_dir(d);
        }
        // Its own process group, so `kill_tree` (which kills the group) reaches it and its children.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        c
    };
    match build(command, &[]).spawn() {
        // `npx`, `uvx` and friends are .cmd shims on Windows, which CreateProcess won't run directly.
        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::NotFound => {
            build("cmd", &["/C", command]).spawn()
        }
        r => r,
    }
}

fn read_lines(reader: impl BufRead + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn send(w: &mut dyn Write, msg: &Value) -> Result<(), String> {
    let mut line = msg.to_string();
    line.push('\n');
    w.write_all(line.as_bytes())
        .and_then(|()| w.flush())
        .map_err(|e| format!("writing to the server: {e}"))
}

fn post(
    http: &reqwest::blocking::Client,
    url: &str,
    headers: &[(String, String)],
    session: Option<&str>,
    initialized: bool,
    msg: &Value,
) -> Result<reqwest::blocking::Response, String> {
    let mut req = http
        .post(url)
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(msg.to_string());
    for (k, v) in headers {
        req = req.header(k, v);
    }
    if let Some(s) = session {
        req = req.header("mcp-session-id", s);
    }
    if initialized {
        req = req.header("mcp-protocol-version", PROTOCOL_VERSION);
    }
    let resp = req.send().map_err(|e| format!("{url}: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    Ok(resp)
}

/// The JSON messages in an SSE body (`data:` lines, events separated by blank lines).
fn sse_messages(body: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut data = String::new();
    for line in body.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            if !data.is_empty() {
                if let Ok(v) = serde_json::from_str(&data) {
                    out.push(v);
                }
                data.clear();
            }
        } else if let Some(d) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.strip_prefix(' ').unwrap_or(d));
        }
    }
    out
}

/// The reply to a request the server sent us, if `v` is one.
fn answer_server_request(v: &Value) -> Option<Value> {
    let method = v["method"].as_str()?;
    let id = v.get("id")?.clone();
    Some(if method == "ping" {
        json!({"jsonrpc": "2.0", "id": id, "result": {}})
    } else {
        json!({"jsonrpc": "2.0", "id": id,
               "error": {"code": -32601, "message": format!("kairos-code does not support {method}")}})
    })
}

/// A tool result's content as text: text parts joined, other parts described.
pub fn content_text(result: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for c in result["content"].as_array().into_iter().flatten() {
        match c["type"].as_str() {
            Some("text") => parts.push(c["text"].as_str().unwrap_or("").to_owned()),
            Some("image" | "audio") => parts.push(format!(
                "[{} {}, {} bytes base64]",
                c["type"].as_str().unwrap_or(""),
                c["mimeType"].as_str().unwrap_or("?"),
                c["data"].as_str().map_or(0, str::len)
            )),
            Some("resource") => {
                let r = &c["resource"];
                match r["text"].as_str() {
                    Some(t) => parts.push(t.to_owned()),
                    None => parts.push(format!("[resource {}]", r["uri"].as_str().unwrap_or("?"))),
                }
            }
            Some("resource_link") => {
                parts.push(format!("[resource {}]", c["uri"].as_str().unwrap_or("?")));
            }
            _ => {}
        }
    }
    if parts.is_empty()
        && let Some(s) = result.get("structuredContent")
    {
        return s.to_string();
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_sse_bodies() {
        let body = "event: message\ndata: {\"id\":1,\"result\":{}}\n\n: comment\ndata: {\"id\":2,\ndata: \"result\":{\"x\":1}}\n";
        let m = sse_messages(body);
        assert_eq!(m.len(), 2);
        assert_eq!(m[1]["result"]["x"], 1);
    }

    #[test]
    fn content_becomes_text() {
        let r = json!({"content": [
            {"type": "text", "text": "one"},
            {"type": "image", "mimeType": "image/png", "data": "AAAA"},
            {"type": "resource", "resource": {"uri": "file:///x", "text": "inline"}},
        ]});
        assert_eq!(
            content_text(&r),
            "one\n[image image/png, 4 bytes base64]\ninline"
        );
        assert_eq!(
            content_text(&json!({"content": [], "structuredContent": {"a": 1}})),
            "{\"a\":1}"
        );
    }

    #[test]
    fn answers_pings_and_refuses_the_rest() {
        let p =
            answer_server_request(&json!({"jsonrpc": "2.0", "id": 7, "method": "ping"})).unwrap();
        assert_eq!(p["id"], 7);
        assert!(p.get("result").is_some());
        let r = answer_server_request(&json!({"id": "a", "method": "roots/list"})).unwrap();
        assert_eq!(r["error"]["code"], -32601);
        assert!(answer_server_request(&json!({"method": "notifications/x"})).is_none());
    }
}
