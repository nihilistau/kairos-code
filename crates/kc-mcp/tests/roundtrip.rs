use kc_mcp::Client;
use kc_mcp::server::{CallFuture, Handler, ToolSpec, handle};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

/// A scripted server on the far end of two pipes: answers the handshake, lists tools over two pages, and
/// before answering a call sends a ping of its own, a notification and a line of log noise.
fn scripted_server() -> (
    std::io::PipeWriter,
    std::io::PipeReader,
    std::thread::JoinHandle<Vec<Value>>,
) {
    let (to_server_r, to_server_w) = std::io::pipe().unwrap();
    let (from_server_r, mut from_server_w) = std::io::pipe().unwrap();
    let h = std::thread::spawn(move || {
        let mut seen = Vec::new();
        fn put(w: &mut std::io::PipeWriter, v: Value) {
            w.write_all(format!("{v}\n").as_bytes()).unwrap();
        }
        for line in BufReader::new(to_server_r).lines() {
            let msg: Value = serde_json::from_str(&line.unwrap()).unwrap();
            seen.push(msg.clone());
            let id = msg["id"].clone();
            match msg["method"].as_str() {
                Some("initialize") => put(
                    &mut from_server_w,
                    json!({"jsonrpc": "2.0", "id": id, "result": {
                    "protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fake"}, "instructions": "be nice"}}),
                ),
                Some("tools/list") if msg["params"]["cursor"].is_null() => put(
                    &mut from_server_w,
                    json!({"jsonrpc": "2.0",
                    "id": id, "result": {"tools": [{"name": "echo", "description": "Echo.",
                    "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}},
                    "annotations": {"readOnlyHint": true}}], "nextCursor": "p2"}}),
                ),
                Some("tools/list") => put(
                    &mut from_server_w,
                    json!({"jsonrpc": "2.0", "id": id, "result": {"tools": [
                    {"name": "fail", "inputSchema": {"type": "object"}}]}}),
                ),
                Some("tools/call") => {
                    put(
                        &mut from_server_w,
                        json!({"jsonrpc": "2.0", "id": "srv-1", "method": "ping"}),
                    );
                    put(
                        &mut from_server_w,
                        json!({"jsonrpc": "2.0", "method": "notifications/message", "params": {}}),
                    );
                    from_server_w.write_all(b"log noise, not json\n").unwrap();
                    let fail = msg["params"]["name"] == "fail";
                    let text = msg["params"]["arguments"]["text"]
                        .as_str()
                        .unwrap_or("")
                        .to_owned();
                    put(
                        &mut from_server_w,
                        json!({"jsonrpc": "2.0", "id": id, "result": {
                        "content": [{"type": "text", "text": if fail { "it broke".into() } else { text }}],
                        "isError": fail}}),
                    );
                }
                _ => {}
            }
        }
        seen
    });
    (to_server_w, from_server_r, h)
}

#[test]
fn client_talks_to_a_stdio_server() {
    let (w, r, server) = scripted_server();
    let c = Client::over_streams(
        "fake",
        Box::new(w),
        Box::new(BufReader::new(r)),
        Duration::from_secs(10),
    )
    .unwrap();
    assert_eq!(c.server_info["name"], "fake");
    assert_eq!(c.instructions.as_deref(), Some("be nice"));
    let tools = c.list_tools().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["echo", "fail"]);
    assert!(tools[0].read_only && !tools[1].read_only);
    assert_eq!(c.call_tool("echo", &json!({"text": "hi"})).unwrap(), "hi");
    assert_eq!(c.call_tool("fail", &json!({})).unwrap_err(), "it broke");
    drop(c);
    let seen = server.join().unwrap();
    let methods: Vec<String> = seen
        .iter()
        .map(|m| {
            m["method"]
                .as_str()
                .map_or_else(|| format!("reply {}", m["id"]), str::to_owned)
        })
        .collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/list",
            "tools/call",
            "reply \"srv-1\"",
            "tools/call",
            "reply \"srv-1\"",
        ]
    );
    assert_eq!(seen[0]["params"]["clientInfo"]["name"], "kairos-code");
}

#[test]
fn a_silent_server_times_out() {
    let (_to_server_r, to_server_w) = std::io::pipe().unwrap();
    let (from_server_r, _keep_open) = std::io::pipe().unwrap();
    let err = Client::over_streams(
        "mute",
        Box::new(to_server_w),
        Box::new(BufReader::new(from_server_r)),
        Duration::from_millis(200),
    )
    .err()
    .unwrap();
    assert!(err.contains("no answer to initialize"), "{err}");
}

struct Adder;

impl Handler for Adder {
    fn name(&self) -> &str {
        "adder"
    }
    fn instructions(&self) -> Option<String> {
        Some("adds".into())
    }
    fn tools(&self) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "add".into(),
            description: "a+b".into(),
            input_schema: json!({"type": "object"}),
        }]
    }
    fn call(&self, _name: &str, args: Value) -> CallFuture {
        Box::pin(async move {
            match (args["a"].as_i64(), args["b"].as_i64()) {
                (Some(a), Some(b)) => Ok(json!({"sum": a + b})),
                _ => Err("a and b must be integers".into()),
            }
        })
    }
}

#[tokio::test]
async fn server_handles_the_protocol() {
    let h = Adder;
    let r = handle(
        &h,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {"protocolVersion": "2025-03-26"}}),
    )
    .await
    .unwrap();
    assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(r["result"]["serverInfo"]["name"], "adder");
    assert_eq!(r["result"]["instructions"], "adds");
    let r = handle(
        &h,
        &json!({"id": 2, "method": "initialize", "params": {"protocolVersion": "1999"}}),
    )
    .await
    .unwrap();
    assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    assert!(
        handle(&h, &json!({"method": "notifications/initialized"}))
            .await
            .is_none()
    );
    let r = handle(&h, &json!({"id": 3, "method": "tools/list"}))
        .await
        .unwrap();
    assert_eq!(r["result"]["tools"][0]["name"], "add");
    let r = handle(
        &h,
        &json!({"id": 4, "method": "tools/call",
        "params": {"name": "add", "arguments": {"a": 2, "b": 3}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["result"]["structuredContent"]["sum"], 5);
    assert!(
        r["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("\"sum\": 5")
    );
    let r = handle(
        &h,
        &json!({"id": 5, "method": "tools/call", "params": {"name": "add", "arguments": {}}}),
    )
    .await
    .unwrap();
    assert_eq!(r["result"]["isError"], true);
    let r = handle(
        &h,
        &json!({"id": 6, "method": "tools/call", "params": {"name": "nope"}}),
    )
    .await
    .unwrap();
    assert_eq!(r["error"]["code"], -32602);
    let r = handle(&h, &json!({"id": 7, "method": "resources/list"}))
        .await
        .unwrap();
    assert_eq!(r["error"]["code"], -32601);
}
