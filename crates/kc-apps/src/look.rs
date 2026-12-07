//! `image_look`: a vision model's answer about an image file, and the helper the render tools share.

use crate::{MAX_SIDE, resolve};
use kc_desktop::Vision;
use kc_tools::{Access, Ctx, Tool, ToolResult};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;

pub(crate) const NO_VISION: &str =
    "no vision model: start kc with --vision PROFILE (or a profile with vision = true)";

/// Asks the vision model `question` about the image at `path`, and reports what that request cost to the
/// agent's totals.
pub(crate) fn ask(
    vision: &Vision,
    path: &Path,
    what: &str,
    question: &str,
    ctx: &Ctx,
) -> ToolResult {
    let bytes = std::fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let (png, w, h) = kc_desktop::fit_png(&bytes, MAX_SIDE)?;
    let prompt = format!(
        "This is {what} ({w}x{h} pixels), shown to an agent that can't see images. Answer its question \
         exactly and briefly: describe what is actually visible (objects, colours, positions, text as \
         written), and say plainly if something it expects is missing or looks wrong.\n\nQuestion: {question}"
    );
    let (answer, usage) = vision.ask(prompt, &png)?;
    ctx.side.record(
        usage.prompt_tokens,
        usage.completion_tokens,
        usage.cost.unwrap_or(0.0),
    );
    Ok(format!(
        "[{} via {}, {w}x{h}, {} prompt tokens]\n{answer}",
        path.display(),
        vision.name,
        usage.prompt_tokens
    ))
}

pub(crate) struct Look {
    pub vision: Option<Arc<Vision>>,
}

impl Tool for Look {
    fn name(&self) -> &str {
        "image_look"
    }
    fn description(&self) -> &str {
        "Ask a vision model a question about an image file (PNG or JPEG): a render, a screenshot, a texture. \
         Ask specifically (\"is there a red cube left of the sphere?\") to check your own work."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "path": {"type": "string"},
            "question": {"type": "string"}
        }, "required": ["path", "question"]})
    }
    fn access(&self) -> Access {
        Access::Read
    }
    fn subject(&self, args: &Value) -> Option<String> {
        args["path"].as_str().map(str::to_owned)
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let vision = self.vision.as_deref().ok_or(NO_VISION)?;
        let path = resolve(&ctx.root, args["path"].as_str().ok_or("path is required")?);
        let question = args["question"].as_str().ok_or("question is required")?;
        ask(vision, &path, "an image file", question, ctx)
    }
}
