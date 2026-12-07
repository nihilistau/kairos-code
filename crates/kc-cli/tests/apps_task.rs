//! M7's one-prompt tasks, against real Blender and Godot and a real model, so `--ignored`:
//!
//! ```text
//! cargo test -p kc-cli --test apps_task -- --ignored --nocapture --test-threads 1
//! ```
//!
//! Each round gives `kc run --apps` one prompt in an empty folder, then checks the result itself, not
//! through the model: the saved .blend's objects and colours and the rendered PNG for Blender; for Godot,
//! that every script parses, a headless run of the main scene has no errors, and holding the right-arrow
//! action moves something. `KC_APPS_RUNS` (default 1) and `KC_APPS_PROFILE` (default
//! openrouter-qwen4-35b-a3b, which also reads the images) change it; with `KC_APPS_KEEP` set, each round's
//! folder is kept and its path printed.

use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

fn tool(name: &str) -> Option<std::sync::Arc<dyn kc_tools::Tool>> {
    kc_apps::tools(&kc_apps::Apps::find(), None)
        .into_iter()
        .find(|t| t.name() == name)
}

fn call(name: &str, dir: &Path, args: Value) -> Result<String, String> {
    tool(name)
        .expect("app tool")
        .run(&args, &kc_tools::Ctx::new(dir))
}

/// Keeps a round's folder when `KC_APPS_KEEP` is set.
fn finish(dir: tempfile::TempDir) {
    if std::env::var_os("KC_APPS_KEEP").is_some() {
        println!("    kept {}", dir.keep().display());
    }
}

fn runs() -> u32 {
    std::env::var("KC_APPS_RUNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
}

/// Runs `kc run --apps` with one prompt in `dir`; returns stderr and seconds taken.
fn kc(dir: &Path, rule: &str, prompt: &str) -> (String, f64) {
    let profile =
        std::env::var("KC_APPS_PROFILE").unwrap_or_else(|_| "openrouter-qwen4-35b-a3b".into());
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let t0 = Instant::now();
    let out = Command::new(env!("CARGO_BIN_EXE_kc"))
        .current_dir(&repo)
        .env("KC_HOME", dir.join(".kc-home"))
        .args([
            "run",
            "-P",
            &profile,
            "--apps",
            "--no-mcp",
            "--max-turns",
            "40",
        ])
        .args(["--mode", "accept-edits", "--allow", rule])
        .arg("--json-log")
        .arg(dir.join(".kc-home").join("run.jsonl"))
        .arg("--cwd")
        .arg(dir)
        .args(["-p", prompt])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    for l in stderr
        .lines()
        .filter(|l| l.starts_with('>') || l.starts_with("stop:") || l.starts_with("Apps:"))
    {
        println!("    {}", l.chars().take(300).collect::<String>());
    }
    println!(
        "    answer: {}",
        String::from_utf8_lossy(&out.stdout)
            .chars()
            .take(600)
            .collect::<String>()
    );
    (stderr, t0.elapsed().as_secs_f64())
}

/// Every object in the .blend, with its type and the base colour of its first material.
const INSPECT_PY: &str = r#"
import bpy, json
out = []
for o in bpy.context.scene.objects:
    col = None
    mat = o.active_material
    if mat is not None:
        col = list(mat.diffuse_color)[:3]
        if mat.use_nodes and mat.node_tree:
            n = next((n for n in mat.node_tree.nodes if n.type == "BSDF_PRINCIPLED"), None)
            if n is not None:
                col = list(n.inputs["Base Color"].default_value)[:3]
    out.append({"name": o.name, "type": o.type, "color": col})
print("KC_SCENE " + json.dumps(out))
"#;

fn colours(scene: &Value) -> Vec<[f64; 3]> {
    scene
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|o| {
            let c = o["color"].as_array()?;
            Some([c[0].as_f64()?, c[1].as_f64()?, c[2].as_f64()?])
        })
        .collect()
}

#[test]
#[ignore]
fn kc_builds_and_renders_a_blender_scene() {
    if tool("blender_run").is_none() {
        eprintln!("Blender not found; skipped");
        return;
    }
    let mut passed = 0;
    for round in 1..=runs() {
        let dir = tempfile::tempdir().unwrap();
        let (stderr, secs) = kc(
            dir.path(),
            "Blender",
            "Using Blender, build a small scene: a grey ground plane, a red cube resting on it, a yellow \
             sphere beside the cube, a light, and a camera that sees all of it. Save it as scene.blend in \
             this folder and render it to scene.png. Check the render shows the scene you meant before you \
             finish.",
        );
        let blend = dir.path().join("scene.blend");
        let png = std::fs::read(dir.path().join("scene.png")).unwrap_or_default();
        let scene = call(
            "blender_run",
            dir.path(),
            json!({"script": INSPECT_PY, "blend": "scene.blend"}),
        )
        .ok()
        .and_then(|o| {
            o.lines()
                .find_map(|l| l.strip_prefix("KC_SCENE "))
                .and_then(|j| serde_json::from_str::<Value>(j).ok())
        })
        .unwrap_or(Value::Null);
        let meshes = scene
            .as_array()
            .map_or(0, |a| a.iter().filter(|o| o["type"] == "MESH").count());
        let has_camera = scene
            .as_array()
            .is_some_and(|a| a.iter().any(|o| o["type"] == "CAMERA"));
        let cols = colours(&scene);
        let red = cols.iter().any(|c| c[0] > 0.5 && c[1] < 0.3 && c[2] < 0.3);
        let yellow = cols.iter().any(|c| c[0] > 0.5 && c[1] > 0.4 && c[2] < 0.3);
        let looked = stderr.contains("question") || stderr.contains("image_look");
        let ok = blend.is_file()
            && png.starts_with(b"\x89PNG")
            && meshes >= 3
            && has_camera
            && red
            && yellow;
        passed += u32::from(ok);
        println!(
            "round {round}: {} in {secs:.0} s: png {} bytes, {meshes} meshes, camera {has_camera}, red {red}, \
             yellow {yellow}, checked the render with vision {looked}",
            if ok { "PASS" } else { "FAIL" },
            png.len(),
        );
        if !ok {
            println!("scene: {scene}\n--- stderr ---\n{stderr}");
        }
        finish(dir);
    }
    assert_eq!(passed, runs());
}

/// Loads the main scene, holds the right-arrow action for a second, and prints which nodes moved right.
const PLAY_GD: &str = r#"extends SceneTree
var frames := 0
var start := {}
var scene: Node
func _initialize():
	scene = load(ProjectSettings.get_setting("application/run/main_scene")).instantiate()
	root.add_child(scene)
func _all(n: Node) -> Array:
	var out := [n]
	for c in n.get_children():
		out += _all(c)
	return out
func _process(_delta) -> bool:
	frames += 1
	if frames == 10:
		for n in _all(scene):
			if n is Node2D:
				start[n.get_path()] = n.global_position
		Input.action_press("ui_right")
	if frames == 70:
		Input.action_release("ui_right")
		var moved := []
		for n in _all(scene):
			if n is Node2D and start.has(n.get_path()) and n.global_position.x > start[n.get_path()].x + 5:
				moved.append(str(n.name))
		var labels := []
		for n in _all(scene):
			if n is Label:
				labels.append(n.text)
		print("KC_MOVED ", moved)
		print("KC_LABELS ", labels)
		return true
	return false
"#;

#[test]
#[ignore]
fn kc_makes_a_playable_godot_scene() {
    if tool("godot_run").is_none() {
        eprintln!("Godot not found; skipped");
        return;
    }
    let mut passed = 0;
    for round in 1..=runs() {
        let dir = tempfile::tempdir().unwrap();
        let (stderr, secs) = kc(
            dir.path(),
            "Godot",
            "Make a small playable Godot 4 game in this folder (project.godot here, main scene set): the \
             player is a square moved with the arrow keys (the ui_left/ui_right/ui_up/ui_down actions), \
             there are coins to collect, and a label shows the score. It must run headless without errors; \
             check that, and check it looks right, before you finish.",
        );
        let check = call("godot_check", dir.path(), json!({})).unwrap_or_else(|e| e);
        let run = call("godot_run", dir.path(), json!({"frames": 300})).unwrap_or_else(|e| e);
        std::fs::write(dir.path().join("kc_play_test.gd"), PLAY_GD).unwrap();
        let play = call(
            "godot_run",
            dir.path(),
            json!({"script": "kc_play_test.gd", "frames": 200}),
        )
        .unwrap_or_else(|e| e);
        let parses = check.contains("scripts parse.");
        let clean = run.contains("; no errors,");
        let moved = play
            .lines()
            .find_map(|l| l.strip_prefix("KC_MOVED "))
            .is_some_and(|m| m != "[]");
        let label = play
            .lines()
            .find_map(|l| l.strip_prefix("KC_LABELS "))
            .is_some_and(|m| m != "[]");
        let ok = parses && clean && moved && label;
        passed += u32::from(ok);
        println!(
            "round {round}: {} in {secs:.0} s: parses {parses}, runs clean {clean}, moves {moved}, label {label}",
            if ok { "PASS" } else { "FAIL" }
        );
        if !ok {
            println!("check: {check}\nrun: {run}\nplay: {play}\n--- stderr ---\n{stderr}");
        }
        finish(dir);
    }
    assert_eq!(passed, runs());
}
