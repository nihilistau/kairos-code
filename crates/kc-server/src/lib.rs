//! Kairos Code as a service: tasks started and followed by someone else, over MCP (`kc mcp`, stdio) or
//! HTTP/SSE (`kc serve`, for the Kairos UI). Both surfaces are the same five operations on [`tasks::Tasks`]:
//! start a task, read its status, read its events, answer its questions, cancel it.

pub mod desk;
pub mod http;
pub mod models;
pub mod repos;
pub mod tasks;

use kc_mcp::server::{CallFuture, Handler, ToolSpec};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tasks::{TaskSpec, Tasks};

const INSTRUCTIONS: &str = "Kairos Code runs coding tasks in a project folder with its own agent. Start one with \
start_task (a self-contained prompt and the folder), then follow it with task_events, passing back `next` as \
`since`; it waits up to wait_s for new events. When the task asks something (a `question` event, status \
`waiting`), put it to the user and send their reply with answer_question: `allow`, `always` or `deny` for a \
permission, free text for a question. A `finished` event carries the result. task_status gives the numbers.";

/// The MCP tools over a set of tasks.
pub struct McpTasks {
    pub tasks: Arc<Tasks>,
}

fn task_id(args: &Value) -> Result<String, String> {
    args["task_id"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "task_id is required".into())
}

impl Handler for McpTasks {
    fn name(&self) -> &str {
        "kairos-code"
    }

    fn instructions(&self) -> Option<String> {
        Some(INSTRUCTIONS.into())
    }

    fn tools(&self) -> Vec<ToolSpec> {
        let id =
            json!({"type": "string", "description": "The task's id (a unique prefix will do)."});
        vec![
            ToolSpec {
                name: "start_task".into(),
                description: "Start a coding task in a project folder. Returns the task's id and status at once; \
                              the work happens in the background."
                    .into(),
                input_schema: json!({"type": "object", "properties": {
                    "prompt": {"type": "string", "description": "What to do: self-contained, as for a colleague who \
                               has seen nothing of this conversation."},
                    "cwd": {"type": "string", "description": "The project folder (absolute path)."},
                    "profile": {"type": "string", "description": "Model profile, if not the default."},
                    "max_turns": {"type": "integer", "description": "Model requests allowed."}
                }, "required": ["prompt"]}),
            },
            ToolSpec {
                name: "task_status".into(),
                description: "A task's status, numbers, open questions and, when finished, its result.".into(),
                input_schema: json!({"type": "object", "properties": {"task_id": id}, "required": ["task_id"]}),
            },
            ToolSpec {
                name: "task_events".into(),
                description: "A task's events after `since` (text, tool calls, questions, the finish). Waits up \
                              to wait_s seconds for new ones. Pass back `next` as `since`."
                    .into(),
                input_schema: json!({"type": "object", "properties": {
                    "task_id": id,
                    "since": {"type": "integer", "description": "Last event number seen (0 for all)."},
                    "wait_s": {"type": "integer", "description": "Seconds to wait for new events (default 20, max 60)."},
                    "limit": {"type": "integer", "description": "Most events to return (default 50)."}
                }, "required": ["task_id"]}),
            },
            ToolSpec {
                name: "answer_question".into(),
                description: "Answer a task's question: allow, always or deny for a permission (with an optional \
                              note), the text of the answer for a question."
                    .into(),
                input_schema: json!({"type": "object", "properties": {
                    "task_id": id,
                    "question_id": {"type": "integer"},
                    "answer": {"type": "string"},
                    "note": {"type": "string", "description": "Why, for a deny."}
                }, "required": ["task_id", "question_id", "answer"]}),
            },
            ToolSpec {
                name: "cancel_task".into(),
                description: "Stop a task.".into(),
                input_schema: json!({"type": "object", "properties": {"task_id": id}, "required": ["task_id"]}),
            },
            ToolSpec {
                name: "list_tasks".into(),
                description: "Every task this server has run, newest first.".into(),
                input_schema: json!({"type": "object", "properties": {}}),
            },
        ]
    }

    fn call(&self, name: &str, args: Value) -> CallFuture {
        let tasks = self.tasks.clone();
        let name = name.to_owned();
        Box::pin(async move {
            match name.as_str() {
                "start_task" => {
                    let spec: TaskSpec =
                        serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))?;
                    Ok(tasks.start(spec).await?.info())
                }
                "task_status" => Ok(tasks.get(&task_id(&args)?)?.info()),
                "task_events" => {
                    let t = tasks.get(&task_id(&args)?)?;
                    let wait = args["wait_s"].as_u64().unwrap_or(20).min(60);
                    let limit = args["limit"].as_u64().unwrap_or(50) as usize;
                    Ok(t.events(
                        args["since"].as_u64().unwrap_or(0),
                        limit,
                        Duration::from_secs(wait),
                    )
                    .await)
                }
                "answer_question" => {
                    let t = tasks.get(&task_id(&args)?)?;
                    let q = args["question_id"]
                        .as_u64()
                        .ok_or("question_id is required")?;
                    let a = args["answer"].as_str().ok_or("answer is required")?;
                    t.answer(q, a, args["note"].as_str().map(str::to_owned))?;
                    Ok(json!({"ok": true, "status": t.status()}))
                }
                "cancel_task" => {
                    let t = tasks.get(&task_id(&args)?)?;
                    t.cancel();
                    Ok(json!({"ok": true}))
                }
                "list_tasks" => Ok(json!({"tasks": tasks.list()})),
                other => Err(format!("unknown tool {other}")),
            }
        })
    }
}
