//! Blender in the background: `blender -b [file.blend] --factory-startup --python script.py`.
//!
//! `--factory-startup` keeps the user's preferences and add-ons out of it, so a script behaves the same
//! on every machine; `--python-exit-code` turns an exception into a failed exit.

use crate::look::{NO_VISION, ask};
use crate::{MAX_OUTPUT, ending, resolve};
use kc_desktop::Vision;
use kc_tools::{Access, Ctx, Tool, ToolResult};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// The exit code Blender gives when the script raises.
const SCRIPT_FAILED: i32 = 3;

pub(crate) fn tools(exe: PathBuf, vision: Option<Arc<Vision>>) -> Vec<Arc<dyn Tool>> {
    let exe = Arc::new(exe);
    vec![
        Arc::new(Run { exe: exe.clone() }),
        Arc::new(Render { exe, vision }),
    ]
}

/// A script file in the temp folder, removed when dropped.
struct TempScript(PathBuf);

impl TempScript {
    fn new(code: &str) -> Result<Self, String> {
        static N: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "kc-blender-{}-{}.py",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, code).map_err(|e| format!("writing the script: {e}"))?;
        Ok(Self(path))
    }
}

impl Drop for TempScript {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Run before the script. Blender writes a render whose output path is relative (and not `//`) under the
/// drive's root, not the working folder; this makes such paths absolute against the working folder when a
/// render starts, for every file the script opens.
const PRELUDE_PY: &str = r#"
import bpy, os
@bpy.app.handlers.persistent
def _kc_output_from_cwd(scene, *_):
    p = scene.render.filepath
    if p and not p.startswith("//") and not os.path.isabs(p):
        scene.render.filepath = os.path.abspath(p)
bpy.app.handlers.render_init.append(_kc_output_from_cwd)
"#;

/// Runs Blender headless on `script`, with `extra` after `--` for the script's `sys.argv`.
fn blender(
    exe: &Path,
    root: &Path,
    blend: Option<&Path>,
    script: &Path,
    extra: &[String],
    timeout_s: u64,
) -> Result<(kc_tools::Captured, String), String> {
    let mut cmd = Command::new(exe);
    cmd.current_dir(root).arg("-b");
    if let Some(b) = blend {
        if !b.is_file() {
            return Err(format!("no such .blend file: {}", b.display()));
        }
        cmd.arg(b);
    }
    cmd.args(["--factory-startup", "--python-exit-code"])
        .arg(SCRIPT_FAILED.to_string())
        .args(["--python-expr", PRELUDE_PY])
        .arg("--python")
        .arg(script);
    if !extra.is_empty() {
        cmd.arg("--").args(extra);
    }
    let done = kc_tools::run_captured(cmd, Duration::from_secs(timeout_s))
        .map_err(|e| format!("could not start Blender ({}): {e}", exe.display()))?;
    let out = log(&done.output);
    Ok((done, out))
}

/// Blender's output without its banner, its exit line and the render's per-tile progress.
fn log(out: &str) -> String {
    let kept: Vec<&str> = out
        .lines()
        .filter(|l| {
            let t = l.trim();
            !(t.is_empty()
                || t == "Blender quit"
                || (t.starts_with("Blender ") && t.contains("(hash "))
                || t.starts_with("Fra:")
                || t.starts_with("Read prefs:")
                // Saving from factory settings warns about Blender's own bundled brush assets.
                || t.contains("cannot be made relative"))
        })
        .collect();
    kc_tools::clip(&kept.join("\n"), MAX_OUTPUT)
}

fn timeout(args: &Value, default: u64) -> u64 {
    args["timeout_s"].as_u64().unwrap_or(default).clamp(5, 1800)
}

struct Run {
    exe: Arc<PathBuf>,
}

impl Tool for Run {
    fn name(&self) -> &str {
        "blender_run"
    }
    fn description(&self) -> &str {
        "Run a Python (bpy) script in Blender, headless, with factory settings: build or change a scene, \
         query it, export. Every run is a fresh Blender: it starts from the factory scene (a cube, a light, \
         a camera) unless `blend` opens a file, and nothing is kept unless the script saves it with \
         bpy.ops.wm.save_as_mainfile(filepath=...). Give the code as `script` or a .py file as `file`. \
         Prints and tracebacks come back. Relative paths are from the project folder. Enum names change \
         between Blender versions: read them from bl_rna instead of guessing, and find shader nodes by \
         type, not name. Render with blender_render."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "script": {"type": "string", "description": "Python code to run."},
            "file": {"type": "string", "description": "A .py file to run instead."},
            "blend": {"type": "string", "description": "A .blend file to open first (default: the factory scene with a cube, light and camera)."},
            "timeout_s": {"type": "integer", "description": "default 300"}
        }})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let temp;
        let script = match (args["script"].as_str(), args["file"].as_str()) {
            (Some(code), None) => {
                temp = TempScript::new(code)?;
                temp.0.clone()
            }
            (None, Some(f)) => resolve(&ctx.root, f),
            _ => return Err("give either `script` or `file`".into()),
        };
        let blend = args["blend"].as_str().map(|b| resolve(&ctx.root, b));
        let t = timeout(args, 300);
        let (done, out) = blender(&self.exe, &ctx.root, blend.as_deref(), &script, &[], t)?;
        let mut end = ending(&done, t);
        if done.status.and_then(|s| s.code()) == Some(SCRIPT_FAILED) {
            end.push_str(": the script raised (traceback above)");
        }
        Ok(if out.is_empty() {
            format!("[{end}, no output]")
        } else {
            format!("{out}\n[{end}]")
        })
    }
}

/// Renders the scene's camera view to a PNG and prints what was rendered. Arguments come as JSON after `--`.
const RENDER_PY: &str = r#"
import bpy, json, sys
a = json.loads(sys.argv[sys.argv.index("--") + 1])
sc = bpy.context.scene
if a.get("camera"):
    cam = bpy.data.objects.get(a["camera"])
    if cam is None or cam.type != "CAMERA":
        raise RuntimeError("no camera object named %r; cameras: %s" % (a["camera"], [o.name for o in bpy.data.objects if o.type == "CAMERA"]))
    sc.camera = cam
if sc.camera is None:
    raise RuntimeError("the scene has no active camera: add one or name one with `camera`")
if a.get("frame") is not None:
    sc.frame_set(int(a["frame"]))
r = sc.render
r.resolution_x, r.resolution_y, r.resolution_percentage = a["width"], a["height"], 100
r.image_settings.file_format = "PNG"
r.filepath = a["output"]
if a.get("samples"):
    if hasattr(sc, "eevee") and hasattr(sc.eevee, "taa_render_samples"):
        sc.eevee.taa_render_samples = a["samples"]
    if hasattr(sc, "cycles"):
        sc.cycles.samples = a["samples"]
bpy.ops.render.render(write_still=True)
objs = [o for o in sc.objects if o.type not in ("CAMERA", "LIGHT")]
print("KC engine=%s camera=%s frame=%d objects=%d lights=%d" % (r.engine, sc.camera.name, sc.frame_current, len(objs), sum(1 for o in sc.objects if o.type == "LIGHT")))
print("KC objects: " + ", ".join("%s (%s)" % (o.name, o.type) for o in objs[:40]))
"#;

struct Render {
    exe: Arc<PathBuf>,
    vision: Option<Arc<Vision>>,
}

impl Tool for Render {
    fn name(&self) -> &str {
        "blender_render"
    }
    fn description(&self) -> &str {
        "Render a .blend file's camera view to a PNG (with the file's engine and lights), and with `question` \
         have a vision model check the image: ask what you meant to make (\"a red cube on a grey floor, \
         lit from the left?\"). Use it to check a scene before you call it done."
    }
    fn schema(&self) -> Value {
        json!({"type": "object", "properties": {
            "blend": {"type": "string"},
            "output": {"type": "string", "description": "PNG to write (default: next to the .blend, same name)."},
            "width": {"type": "integer", "description": "default 960"},
            "height": {"type": "integer", "description": "default 540"},
            "camera": {"type": "string", "description": "Camera object to render from (default: the scene's)."},
            "frame": {"type": "integer"},
            "samples": {"type": "integer", "description": "Fewer is faster (default: the file's)."},
            "question": {"type": "string", "description": "What to ask the vision model about the render."},
            "timeout_s": {"type": "integer", "description": "default 600"}
        }, "required": ["blend"]})
    }
    fn access(&self) -> Access {
        Access::Exec
    }
    fn run(&self, args: &Value, ctx: &Ctx) -> ToolResult {
        let blend = resolve(
            &ctx.root,
            args["blend"].as_str().ok_or("blend is required")?,
        );
        let output = match args["output"].as_str() {
            Some(o) => resolve(&ctx.root, o),
            None => blend.with_extension("png"),
        };
        if let Some(dir) = output.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
        }
        let dim = |k: &str, d: u64| args[k].as_u64().unwrap_or(d).clamp(16, 4096);
        let params = json!({
            "output": output.to_string_lossy(),
            "width": dim("width", 960),
            "height": dim("height", 540),
            "camera": args["camera"].as_str(),
            "frame": args["frame"].as_i64(),
            "samples": args["samples"].as_u64(),
        });
        let script = TempScript::new(RENDER_PY)?;
        let t = timeout(args, 600);
        let (done, out) = blender(
            &self.exe,
            &ctx.root,
            Some(&blend),
            &script.0,
            &[params.to_string()],
            t,
        )?;
        let end = ending(&done, t);
        if !done.status.is_some_and(|s| s.success()) || !output.is_file() {
            return Err(format!("render failed:\n{out}\n[{end}]"));
        }
        let summary: Vec<&str> = out.lines().filter_map(|l| l.strip_prefix("KC ")).collect();
        let mut text = format!(
            "Rendered {} [{end}]\n{}",
            output.display(),
            summary.join("\n")
        );
        if let Some(q) = args["question"].as_str() {
            let vision = self.vision.as_deref().ok_or(NO_VISION)?;
            let what = format!("a Blender render of {}", blend.display());
            text.push_str("\n\n");
            text.push_str(&ask(vision, &output, &what, q, ctx)?);
        }
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_drops_banner_and_progress() {
        let out = "Blender 5.2.1 LTS (hash 9e2066aef7ef built 2026-08-25)\nRead blend: x.blend\nFra:1 Mem:12M | Rendering\nhello\n\nBlender quit\n";
        assert_eq!(log(out), "Read blend: x.blend\nhello");
    }
}
