//! Recorded streams, parsed offline. The `llama_*` and `openrouter_*` files are real responses
//! (llama-server b13024 with Qwen4-35B-A3B, OpenRouter on 2026-12-07); the other two are built from the
//! same shapes with the damage local models actually do.

use kc_providers::{FinishReason, ToolDef, anthropic, openai};
use serde_json::json;

fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn tools() -> Vec<ToolDef> {
    vec![ToolDef {
        name: "read_file".into(),
        description: "Read a file".into(),
        parameters: json!({"type": "object", "properties": {
            "path": {"type": "string"}, "offset": {"type": "integer"}, "limit": {"type": "integer"}
        }, "required": ["path"]}),
    }]
}

#[test]
fn llama_server_structured_tool_call() {
    let c = openai::complete_from_sse(&fixture("llama_tool_call.sse"), &tools());
    assert_eq!(c.finish, FinishReason::ToolCalls);
    assert_eq!(c.message.tool_calls.len(), 1);
    assert_eq!(c.message.tool_calls[0].name, "read_file");
    assert_eq!(
        c.message.tool_calls[0].arguments,
        json!({"path": "src/main.rs"})
    );
    assert!(c.repairs.is_empty(), "{:?}", c.repairs);
    assert_eq!(
        (c.usage.prompt_tokens, c.usage.completion_tokens),
        (172, 27)
    );
    let t = c.server_timings.expect("llama-server timings");
    assert_eq!(t.prompt_n, 172);
}

#[test]
fn llama_server_reasoning_with_budget() {
    let c = openai::complete_from_sse(&fixture("llama_thinking_budget.sse"), &[]);
    let reasoning = c.message.reasoning.expect("reasoning captured");
    assert!(!reasoning.is_empty());
    assert!(
        !c.message.content.is_empty(),
        "answer after the budgeted reasoning"
    );
    assert_eq!(c.finish, FinishReason::Stop);
    assert_eq!(c.usage.cached_tokens, 13);
}

#[test]
fn openrouter_reasoning_and_cost() {
    let c = openai::complete_from_sse(&fixture("openrouter_reasoning.sse"), &[]);
    assert!(c.message.reasoning.is_some());
    assert!(c.usage.cost.is_some_and(|x| x > 0.0));
    assert_eq!(c.usage.prompt_tokens, 31);
}

#[test]
fn openrouter_tool_call_with_empty_arguments() {
    // DeepSeek via OpenRouter sent the call with `arguments: ""` and no further deltas.
    let c = openai::complete_from_sse(&fixture("openrouter_tool_call.sse"), &tools());
    assert_eq!(c.message.tool_calls.len(), 1);
    assert!(c.message.content.starts_with("I'll read the file"));
    assert_eq!(c.finish, FinishReason::ToolCalls);
}

#[test]
fn anthropic_stream_from_llama_server() {
    let c = anthropic::complete_from_sse(&fixture("llama_anthropic_tool_use.sse"), &tools());
    assert_eq!(c.finish, FinishReason::ToolCalls);
    assert_eq!(c.message.tool_calls.len(), 1);
    assert_eq!(c.message.tool_calls[0].arguments["path"], "src/main.rs");
    assert!(c.message.reasoning.is_some());
    assert!(c.server_timings.is_some());
    assert_eq!(c.usage.prompt_tokens, 171);
}

#[test]
fn damaged_structured_call_is_repaired() {
    let c = openai::complete_from_sse(&fixture("damaged_structured_call.sse"), &tools());
    let call = &c.message.tool_calls[0];
    assert_eq!(call.name, "read_file");
    assert_eq!(call.arguments, json!({"path": "src/main.rs", "limit": 40}));
    // name, trailing comma / unclosed object, file_path, Limit, "40"
    assert!(c.repairs.len() >= 5, "{:?}", c.repairs);
    assert_eq!(c.usage.cached_tokens, 160);
}

#[test]
fn qwen_xml_call_in_text_is_recovered() {
    let c = openai::complete_from_sse(&fixture("call_in_text_qwen_xml.sse"), &tools());
    assert_eq!(c.finish, FinishReason::ToolCalls);
    assert_eq!(c.message.content, "Let me look.");
    assert_eq!(
        c.message.tool_calls[0].arguments,
        json!({"path": "src/main.rs", "offset": 10})
    );
    assert!(
        c.repairs
            .iter()
            .any(|r| r.contains("recovered from the text"))
    );
}
