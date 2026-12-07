//! The tools against the real apps, no model: `cargo test -p kc-apps -- --ignored`. Each test skips when
//! its app isn't installed.

use kc_apps::Apps;
use kc_tools::{Ctx, Tool};
use serde_json::{Value, json};
use std::sync::Arc;

fn tool(name: &str) -> Option<Arc<dyn Tool>> {
    kc_apps::tools(&Apps::find(), None)
        .into_iter()
        .find(|t| t.name() == name)
}

fn call(t: &Arc<dyn Tool>, ctx: &Ctx, args: Value) -> Result<String, String> {
    let r = t.run(&args, ctx);
    eprintln!(
        "--- {} {args}\n{}",
        t.name(),
        r.as_ref().unwrap_or_else(|e| e)
    );
    r
}

#[test]
#[ignore = "needs Blender"]
fn blender_builds_saves_and_renders_a_scene() {
    let (Some(run), Some(render)) = (tool("blender_run"), tool("blender_render")) else {
        eprintln!("Blender not found; skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx::new(dir.path());

    let err = call(
        &run,
        &ctx,
        json!({"script": "import bpy\nraise ValueError('nope')"}),
    )
    .unwrap();
    assert!(
        err.contains("ValueError: nope") && err.contains("the script raised"),
        "{err}"
    );

    let script = "import bpy\n\
        bpy.ops.mesh.primitive_uv_sphere_add(location=(2, 0, 1))\n\
        print('objects', len(bpy.context.scene.objects))\n\
        bpy.ops.wm.save_as_mainfile(filepath='scene.blend')\n";
    let out = call(&run, &ctx, json!({"script": script})).unwrap();
    assert!(
        out.contains("objects 4") && out.contains("[exit 0"),
        "{out}"
    );
    assert!(dir.path().join("scene.blend").is_file());

    // A relative output path lands in the working folder (Blender alone would put it under the drive root).
    let script = "import bpy\nsc = bpy.context.scene\nsc.render.resolution_x, sc.render.resolution_y = 64, 36\n\
        sc.render.filepath = 'renders/kc-relative-probe.png'\nbpy.ops.render.render(write_still=True)\n";
    let out = call(&run, &ctx, json!({"script": script})).unwrap();
    assert!(
        dir.path().join("renders/kc-relative-probe.png").is_file(),
        "{out}"
    );

    let out = call(
        &render,
        &ctx,
        json!({"blend": "scene.blend", "output": "out/scene.png", "width": 320, "height": 180, "samples": 4}),
    )
    .unwrap();
    assert!(out.contains("objects=2"), "{out}");
    let png = std::fs::read(dir.path().join("out/scene.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG"));

    let err = call(&render, &ctx, json!({"blend": "missing.blend"})).unwrap_err();
    assert!(err.contains("no such .blend"), "{err}");
}

const PROJECT: &str =
    "config_version=5\n\n[application]\nconfig/name=\"t\"\nrun/main_scene=\"res://main.tscn\"\n";
const SCENE: &str = "[gd_scene load_steps=2 format=3]\n\n[ext_resource type=\"Script\" path=\"res://main.gd\" id=\"1\"]\n\n[node name=\"Main\" type=\"Node2D\"]\nscript = ExtResource(\"1\")\n";

#[test]
#[ignore = "needs Godot"]
fn godot_checks_runs_and_captures() {
    let (Some(check), Some(run), Some(capture)) = (
        tool("godot_check"),
        tool("godot_run"),
        tool("godot_capture"),
    ) else {
        eprintln!("Godot not found; skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("game");
    std::fs::create_dir_all(&game).unwrap();
    std::fs::write(game.join("project.godot"), PROJECT).unwrap();
    std::fs::write(game.join("main.tscn"), SCENE).unwrap();
    std::fs::write(
        game.join("util.gd"),
        "class_name Util\nstatic func twice(x: int) -> int:\n\treturn x * 2\n",
    )
    .unwrap();
    std::fs::write(
        game.join("main.gd"),
        "extends Node2D\nvar n = null\nfunc _ready():\n\tprint(\"twice \", Util.twice(21))\n\
         \tvar r := ColorRect.new()\n\tr.color = Color.RED\n\tr.size = Vector2(300, 200)\n\tadd_child(r)\n\
         func _process(_d):\n\tif Engine.get_process_frames() == 5:\n\t\tn.foo()\n",
    )
    .unwrap();
    let ctx = Ctx::new(dir.path());
    let args = json!({"project": "game"});

    // The class_name only resolves after an import, which the first call does.
    let out = call(&check, &ctx, args.clone()).unwrap();
    assert!(out.contains("All 2 scripts parse"), "{out}");

    let out = call(&run, &ctx, json!({"project": "game", "frames": 30})).unwrap();
    assert!(out.contains("twice 42"), "{out}");
    assert!(
        out.contains("Nonexistent function 'foo'") && out.contains("1 error"),
        "{out}"
    );

    std::fs::write(game.join("bad.gd"), "extends Node\nfunc f():\n\tretrun 3\n").unwrap();
    let out = call(&check, &ctx, args.clone()).unwrap();
    assert!(
        out.contains("1 of 3 scripts failed: res://bad.gd") && out.contains("bad.gd:3"),
        "{out}"
    );
    std::fs::remove_file(game.join("bad.gd")).unwrap();

    let out = call(
        &capture,
        &ctx,
        json!({"project": "game", "frames": 5, "output": "shot.png"}),
    )
    .unwrap();
    assert!(out.contains("Saved frame"), "{out}");
    let png = std::fs::read(dir.path().join("shot.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
}
