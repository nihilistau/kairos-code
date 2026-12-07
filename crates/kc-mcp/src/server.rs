//! A small MCP server: tools only, JSON-RPC 2.0 over newline-delimited stdio (or any stream), and a
//! `handle` that an HTTP endpoint can call with one message at a time.
//!
//! Requests run concurrently, so a tool that waits (for a task's next event, say) doesn't hold up the rest.

use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

pub type CallFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;

pub trait Handler: Send + Sync + 'static {
    /// `serverInfo.name`.
    fn name(&self) -> &str;
    /// Usage notes for the client's model.
    fn instructions(&self) -> Option<String> {
        None
    }
    fn tools(&self) -> Vec<ToolSpec>;
    /// Runs a tool. A string result is sent as text; anything else as JSON text plus `structuredContent`.
    fn call(&self, name: &str, args: Value) -> CallFuture;
}

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// The reply to one message, or None for notifications and responses.
pub async fn handle(h: &dyn Handler, msg: &Value) -> Option<Value> {
    let method = msg["method"].as_str()?;
    let id = msg.get("id")?.clone();
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or("");
            let version = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&VERSIONS[0]);
            let mut r = json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": h.name(), "version": env!("CARGO_PKG_VERSION")},
            });
            if let Some(i) = h.instructions() {
                r["instructions"] = Value::String(i);
            }
            Ok(r)
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": h.tools().into_iter().map(|t| json!({
            "name": t.name, "description": t.description, "inputSchema": t.input_schema,
        })).collect::<Vec<_>>()})),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            if h.tools().iter().any(|t| t.name == name) {
                let args = msg["params"]
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                Ok(match h.call(name, args).await {
                    Ok(v) => {
                        let text = match &v {
                            Value::String(s) => s.clone(),
                            other => serde_json::to_string_pretty(other).unwrap_or_default(),
                        };
                        let mut r = json!({"content": [{"type": "text", "text": text}]});
                        if v.is_object() {
                            r["structuredContent"] = v;
                        }
                        r
                    }
                    Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
                })
            } else {
                Err((-32602, format!("unknown tool {name:?}")))
            }
        }
        other => Err((-32601, format!("method not found: {other}"))),
    };
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    })
}

/// Serves until the reader closes.
pub async fn serve<R, W>(h: Arc<dyn Handler>, reader: R, mut writer: W) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let out = tokio::spawn(async move {
        while let Some(v) = rx.recv().await {
            let mut line = v.to_string();
            line.push('\n');
            if writer.write_all(line.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });
    let mut lines = reader.lines();
    let mut running = Vec::new();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(json!({"jsonrpc": "2.0", "id": null,
                    "error": {"code": -32700, "message": format!("parse error: {e}")}}));
                continue;
            }
        };
        let (h, tx) = (h.clone(), tx.clone());
        running.push(tokio::spawn(async move {
            if let Some(r) = handle(h.as_ref(), &msg).await {
                let _ = tx.send(r);
            }
        }));
        running.retain(|t| !t.is_finished());
    }
    for t in running {
        let _ = t.await;
    }
    drop(tx);
    let _ = out.await;
    Ok(())
}

pub async fn serve_stdio(h: Arc<dyn Handler>) -> std::io::Result<()> {
    serve(
        h,
        tokio::io::BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await
}
