use crate::{Access, Ctx, Tool, ToolResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub content: String,
    pub status: Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    InProgress,
    Completed,
}

pub struct Todo;

impl Tool for Todo {
    fn name(&self) -> &'static str {
        "todo"
    }
    fn description(&self) -> &'static str {
        "Replace your task list. Use it to plan multi-step work and mark progress (pending, in_progress, completed)."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {"todos": {"type": "array", "items": {
            "type": "object", "properties": {
                "content": {"type": "string"},
                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
            }, "required": ["content", "status"]}}}, "required": ["todos"]})
    }
    fn access(&self) -> Access {
        Access::Internal
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let items: Vec<Item> =
            serde_json::from_value(args.get("todos").cloned().unwrap_or(Value::Null))
                .map_err(|e| format!("todos: {e}"))?;
        let rendered = items
            .iter()
            .map(|i| {
                let mark = match i.status {
                    Status::Pending => "[ ]",
                    Status::InProgress => "[~]",
                    Status::Completed => "[x]",
                };
                format!("{mark} {}", i.content)
            })
            .collect::<Vec<_>>()
            .join("\n");
        *ctx.todos.lock().expect("todo lock") = items;
        Ok(if rendered.is_empty() {
            "todo list cleared".into()
        } else {
            rendered
        })
    }
}
