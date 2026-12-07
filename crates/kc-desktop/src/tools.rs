//! The desktop tools. Each resolves its target on the worker first, so the permission check sees the app.

use crate::Vision;
use crate::win::{Action, Capture, desktop};
use base64::Engine as _;
use kc_providers::{ChatRequest, Image, Message, ReasoningControl};
use kc_tools::{Access, Ctx, Tool, ToolResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const MAX_SIDE: u32 = 1280;

pub fn all(vision: Option<Vision>) -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(Windows),
        Arc::new(Tree),
        Arc::new(Act),
        Arc::new(Launch),
        Arc::new(Look {
            vision: vision.map(Arc::new),
        }),
    ]
}

fn window_arg(args: &Value) -> Option<String> {
    match &args["window"] {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The app an `id` or `window` argument points at, for the permission check.
fn target_app(args: &Value) -> Option<String> {
    let id = args["id"].as_u64();
    let window = window_arg(args);
    if id.is_none() && window.is_none() {
        return None;
    }
    // A stale element id still names its window when the call gives one; the call then fails on the id
    // itself rather than as a refusal.
    desktop()
        .ok()?
        .call(move |s| {
            s.target(id, window.as_deref())
                .or_else(|err| match &window {
                    Some(w) => s.target(None, Some(w)),
                    None => Err(err),
                })
                .map(|(_, w, _)| w.app)
        })
        .ok()
}

struct Windows;

impl Tool for Windows {
    fn name(&self) -> &str {
        "desktop_windows"
    }
    fn description(&self) -> &str {
        "List the open windows on the desktop: [handle] app \"title\". desktop_tree and desktop_act also take \
         an app's name (notepad) or part of a title, and desktop_launch reports the window it opened."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {}})
    }
    fn access(&self) -> Access {
        Access::Observe
    }
    fn run(&self, _args: &Value, _ctx: &Ctx) -> ToolResult {
        let wins = desktop()?.call(|s| s.windows())?;
        if wins.is_empty() {
            return Ok("No windows.".into());
        }
        Ok(wins
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

struct Tree;

impl Tool for Tree {
    fn name(&self) -> &str {
        "desktop_tree"
    }
    fn description(&self) -> &str {
        "Read a window's UI Automation tree: one line per control, [id] Type \"name\" with its state \
         (= \"value\", [on]/[off], [selected], [expanded]/[collapsed], [disabled], [focused]). Use the ids \
         with desktop_act. Prefer this to desktop_look: it is exact and cheap. Ids change on every call."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "window": {"type": "string", "description": "Window handle, app name (notepad) or part of its title."},
            "root": {"type": "integer", "description": "Only the part under this element id of the last tree."},
            "max_nodes": {"type": "integer", "description": "Most elements to list (default 300)."}
        }})
    }
    fn access(&self) -> Access {
        Access::Observe
    }
    fn subject(&self, args: &Value) -> Option<String> {
        let mut a = args.clone();
        if let Some(r) = args["root"].as_u64() {
            a["id"] = json!(r);
        }
        target_app(&a)
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let max = args["max_nodes"].as_u64().unwrap_or(300).clamp(10, 2000) as usize;
        let root = args["root"].as_u64();
        let window = window_arg(args);
        desktop()?.call(move |s| match (root, window) {
            (Some(id), _) => s.subtree(id, max, 40),
            (None, Some(w)) => s.tree(&w, max, 40),
            (None, None) => Err("name a `window` (desktop_windows lists them)".into()),
        })
    }
}

struct Act;

impl Tool for Act {
    fn name(&self) -> &str {
        "desktop_act"
    }
    fn description(&self) -> &str {
        "Act on a window or one of its elements (an id from desktop_tree). Actions: invoke (press a button or \
         menu item), toggle, select, expand, collapse, set_value (text), click / double_click / right_click \
         (an element, or x,y in pixels of the last desktop_look of the window), type (text into the element \
         or window), key (text like \"ctrl+s\", \"enter\", \"alt+f4\"), scroll (text \"up\"/\"down\", amount), \
         focus, close (the window). Prefer invoke/toggle/select/set_value to clicks. Read desktop_tree \
         afterwards to check the result."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "action": {"type": "string", "enum": ["invoke", "toggle", "select", "expand", "collapse",
                "set_value", "click", "double_click", "right_click", "type", "key", "scroll", "focus", "close"]},
            "id": {"type": "integer", "description": "Element id from the last desktop_tree."},
            "window": {"type": "string", "description": "Window handle, app name or part of its title, when acting on a window."},
            "text": {"type": "string", "description": "For set_value, type, key and scroll."},
            "x": {"type": "number"},
            "y": {"type": "number"},
            "amount": {"type": "integer", "description": "Scroll clicks (default 3)."}
        }, "required": ["action"]})
    }
    fn access(&self) -> Access {
        Access::Operate
    }
    fn subject(&self, args: &Value) -> Option<String> {
        target_app(args)
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let a = Action {
            action: args["action"].as_str().unwrap_or_default().to_owned(),
            id: args["id"].as_u64(),
            window: window_arg(args),
            text: args["text"].as_str().map(str::to_owned),
            x: args["x"].as_f64(),
            y: args["y"].as_f64(),
            amount: args["amount"].as_u64(),
        };
        desktop()?.call(move |s| s.act(&a))
    }
}

struct Launch;

/// `C:\Windows\notepad.exe` → `notepad`; `ms-settings:display` → `ms-settings`.
fn launch_app(args: &Value) -> Option<String> {
    let app = args["app"].as_str()?.trim();
    let first = app.split(':').next().filter(|s| s.len() > 1).unwrap_or(app);
    let stem = std::path::Path::new(first).file_stem()?.to_string_lossy();
    Some(stem.to_lowercase())
}

impl Tool for Launch {
    fn name(&self) -> &str {
        "desktop_launch"
    }
    fn description(&self) -> &str {
        "Start an app as the Run box would (notepad, calc, mspaint, ms-settings:display, or a full path) and \
         wait for its window."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "app": {"type": "string"}
        }, "required": ["app"]})
    }
    fn access(&self) -> Access {
        Access::Operate
    }
    fn subject(&self, args: &Value) -> Option<String> {
        launch_app(args)
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let app = args["app"].as_str().ok_or("app is required")?.to_owned();
        desktop()?.call(move |s| s.launch(&app, Duration::from_secs(10)))
    }
}

struct Look {
    vision: Option<Arc<Vision>>,
}

impl Tool for Look {
    fn name(&self) -> &str {
        "desktop_look"
    }
    fn description(&self) -> &str {
        "Ask a vision model a question about a screenshot of a window, an element, or (with neither) the \
         whole desktop. For what desktop_tree can't tell you: images, layout, colours, canvas content. \
         Positions in the answer are pixels of that screenshot, which desktop_act's x,y accept."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "question": {"type": "string", "description": "What to find out, specifically."},
            "window": {"type": "string"},
            "id": {"type": "integer", "description": "Element id from the last desktop_tree."}
        }, "required": ["question"]})
    }
    fn access(&self) -> Access {
        Access::Observe
    }
    fn subject(&self, args: &Value) -> Option<String> {
        target_app(args)
    }
    fn run(&self, args: &Value, _ctx: &Ctx) -> ToolResult {
        let vision = self.vision.clone().ok_or(
            "no vision model: start kc with --vision PROFILE (or a profile with vision = true), or use desktop_tree",
        )?;
        let question = args["question"]
            .as_str()
            .ok_or("question is required")?
            .to_owned();
        let (id, window) = (args["id"].as_u64(), window_arg(args));
        let cap: Capture = desktop()?.call(move |s| s.capture(id, window.as_deref(), MAX_SIDE))?;
        let prompt = format!(
            "This is a screenshot of {} ({}x{} pixels), taken for an agent that can't see the screen. Answer \
             its question exactly and briefly: quote visible text as written, and give positions as x,y pixels \
             of this image.\n\nQuestion: {question}",
            cap.label, cap.width, cap.height
        );
        let mut msg = Message::user(prompt);
        msg.images.push(Image {
            media_type: "image/png".into(),
            data: base64::engine::general_purpose::STANDARD.encode(&cap.png),
        });
        let req = ChatRequest {
            messages: vec![msg],
            max_tokens: Some(vision.max_tokens),
            reasoning: ReasoningControl::default(),
            ..ChatRequest::default()
        };
        let backend = vision.backend.clone();
        let rt = tokio::runtime::Handle::try_current()
            .map_err(|_| "desktop_look needs the async runtime".to_string())?;
        let cancel = tokio_util::sync::CancellationToken::new();
        let done = rt
            .block_on(async move { backend.chat(&req, &mut |_| {}, &cancel).await })
            .map_err(|err| format!("vision model {}: {err}", vision.name))?;
        let answer = done.message.content.trim();
        if answer.is_empty() {
            return Err(format!("vision model {} gave no answer", vision.name));
        }
        Ok(format!(
            "[{} via {}, {}x{}, {} prompt tokens]\n{answer}",
            cap.label, vision.name, cap.width, cap.height, done.usage.prompt_tokens
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_subjects_are_program_names() {
        let app = |s: &str| launch_app(&json!({"app": s}));
        assert_eq!(app("notepad").as_deref(), Some("notepad"));
        assert_eq!(
            app("C:\\Windows\\System32\\mspaint.exe").as_deref(),
            Some("mspaint")
        );
        assert_eq!(app("ms-settings:display").as_deref(), Some("ms-settings"));
        assert_eq!(app("Calc.EXE").as_deref(), Some("calc"));
    }
}
