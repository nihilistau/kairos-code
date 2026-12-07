//! MCP servers' tools as agent tools: `mcp__<server>__<tool>`, permission-checked like any other tool.

use crate::client::{Client, RemoteTool};
use crate::config::ServerConfig;
use kc_tools::{Access, Ctx, Tool, ToolResult};
use serde_json::{Map, Value};
use std::sync::Arc;

const MAX_OUTPUT: usize = 30_000;
/// Long server descriptions cost prefill on every request; this keeps the first part.
const MAX_DESCRIPTION: usize = 600;
const MAX_PARAM_DESCRIPTION: usize = 200;

pub struct McpTool {
    full_name: String,
    remote: String,
    description: String,
    schema: Value,
    client: Arc<Client>,
}

impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.full_name
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn schema(&self) -> Value {
        self.schema.clone()
    }
    fn access(&self) -> Access {
        Access::Mcp
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let r = self.client.call_tool(&self.remote, args);
        r.map(|t| kc_tools::clip(&t, MAX_OUTPUT))
            .map_err(|t| kc_tools::clip(&t, MAX_OUTPUT))
    }
}

/// Connected servers and their tools, ready for an agent.
#[derive(Default)]
pub struct McpSet {
    pub clients: Vec<Arc<Client>>,
    pub tools: Vec<Arc<dyn Tool>>,
    /// Servers that failed to start or list their tools.
    pub warnings: Vec<String>,
}

impl McpSet {
    /// Starts every server (in parallel; each handshake can take a while) and lists its tools. A server that
    /// fails is skipped with a warning.
    pub fn connect(configs: &[ServerConfig]) -> Self {
        let handles: Vec<_> = configs
            .iter()
            .map(|c| {
                let c = c.clone();
                std::thread::spawn(move || {
                    let client = Arc::new(Client::connect(&c)?);
                    let tools = client.list_tools()?;
                    Ok::<_, String>((client, tools))
                })
            })
            .collect();
        let mut set = Self::default();
        for (cfg, h) in configs.iter().zip(handles) {
            match h.join().unwrap_or_else(|_| Err("panicked".into())) {
                Ok((client, tools)) => set.add(client, tools),
                Err(e) => set.warnings.push(format!("MCP server {}: {e}", cfg.name)),
            }
        }
        set
    }

    pub fn add(&mut self, client: Arc<Client>, tools: Vec<RemoteTool>) {
        for t in tools {
            self.tools.push(Arc::new(McpTool {
                full_name: tool_name(&client.name, &t.name),
                remote: t.name,
                description: clip_chars(t.description.trim(), MAX_DESCRIPTION),
                schema: compact(t.input_schema),
                client: client.clone(),
            }));
        }
        self.clients.push(client);
    }
}

/// `mcp__<server>__<tool>`, with anything but letters, digits, `_` and `-` replaced, at most 64 characters
/// (the limit most chat APIs put on function names).
pub fn tool_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut n = format!("mcp__{}__{}", clean(server), clean(tool));
    n.truncate(64);
    n
}

/// A schema with what the model doesn't need taken out: `$schema`, titles, examples, `additionalProperties:
/// false`, and long parameter descriptions shortened.
pub fn compact(schema: Value) -> Value {
    fn walk(v: Value) -> Value {
        match v {
            Value::Object(m) => {
                let mut out = Map::new();
                for (k, v) in m {
                    match (k.as_str(), &v) {
                        ("$schema" | "$id" | "title" | "examples", _) => {}
                        ("additionalProperties", Value::Bool(false)) => {}
                        ("description", Value::String(s)) => {
                            out.insert(k, Value::String(clip_chars(s, MAX_PARAM_DESCRIPTION)));
                        }
                        // A property may be called "title" or "examples": keep the names, walk the values.
                        ("properties", Value::Object(props)) => {
                            let props = props
                                .iter()
                                .map(|(name, p)| (name.clone(), walk(p.clone())))
                                .collect();
                            out.insert(k, Value::Object(props));
                        }
                        _ => {
                            out.insert(k, walk(v));
                        }
                    }
                }
                Value::Object(out)
            }
            Value::Array(a) => Value::Array(a.into_iter().map(walk).collect()),
            other => other,
        }
    }
    walk(schema)
}

fn clip_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut t: String = s.chars().take(max).collect();
    t.push('…');
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_are_clean_and_short() {
        assert_eq!(tool_name("blender", "get_scene"), "mcp__blender__get_scene");
        assert_eq!(tool_name("my server", "a.b/c"), "mcp__my_server__a_b_c");
        assert_eq!(tool_name("s", &"x".repeat(100)).len(), 64);
    }

    #[test]
    fn schemas_lose_what_the_model_does_not_need() {
        let s = compact(json!({
            "$schema": "http://json-schema.org/draft-07/schema#",
            "title": "Args",
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "title": {"type": "string", "title": "Title", "description": "x".repeat(300)},
                "n": {"type": "integer", "examples": [1], "additionalProperties": true}
            },
            "required": ["title"]
        }));
        assert_eq!(s["type"], "object");
        assert!(s.get("$schema").is_none() && s.get("title").is_none());
        assert!(s.get("additionalProperties").is_none());
        let t = &s["properties"]["title"];
        assert!(t.get("title").is_none());
        assert_eq!(t["description"].as_str().unwrap().chars().count(), 201);
        assert!(s["properties"]["n"].get("examples").is_none());
        assert_eq!(s["properties"]["n"]["additionalProperties"], true);
        assert_eq!(s["required"], json!(["title"]));
    }
}
