# M7 — Blender and Godot

## Scope
- Blender (5.2 at `D:\Program Files\Blender Foundation\Blender 5.2\blender.exe`): run bpy scripts headless
  (`--background --python`), render a preview image, and optionally a socket add-on for a live session.
- Godot: find or install the editor; headless runs (`--headless --script`, `--check-only`), edit scenes and
  GDScript as text, run the project and capture errors; optionally an editor plugin for live control.
- The agent checks its own work: renders and screenshots go back to a vision-capable profile.

## Done when
- From one prompt each: a small Blender scene rendered to PNG, and a small playable Godot scene that runs
  headless without errors.
