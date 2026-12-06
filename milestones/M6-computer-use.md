# M6 — Computer use (Windows)

## Scope
- Observe: screenshot of a window or display (scaled), UI Automation tree as compact text with element ids.
  Prefer the tree; fall back to pixels.
- Act: click / type / key / scroll by element id or coordinate; launch and focus apps.
- Permissions per app, granted interactively; browsers and terminals read-only by default.
- Vision: route screenshots to a vision-capable profile (local vision model or cloud) when the main model
  can't see.

## Done when
- A scripted task passes repeatedly: open an app, change a setting, verify the change from the tree.
