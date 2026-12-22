# Changelog

What changed, release by release. Measurements and the reasons behind each change are in `docs/progress.md` and
`docs/decisions.md`.

Versioning: each finished milestone is a `0.0.x` release, tagged on `main` when its PR merges (M0 = 0.0.1 …
M8 = 0.0.9). `0.1.0` is the first public cut, at the end of the plan, with READMEs. After that, minor versions
for new capabilities (the `docs/IDEAS.md` work) and patch versions for fixes.

## Unreleased

- **`kc-start.ps1 -Engine` turns drafting on** (`--draft 31`; `KC_DRAFT` changes it, 0 turns it off). File rewrites
  on kairos-code-engine go from 38 to 104 tok/s at 128k. It needs an engine built from kairos-code-engine PR 18 or later.
- **Default request limit raised from 60 to 200** (`kc run`, `kc eval`, `kc tune`, `kc serve`; the TUI was
  already at 200). In the 2026-12-17 harness comparison, 60 cut the spreadsheet benchmark short: 67 and 70/75 at
  60, against 72/75 uncapped (153 requests, 25 min). `--max-turns` still sets it. Eval rows from before this
  change were made at 60; pass `--max-turns 60` to compare like with like.
- **Kept reasoning counts toward compaction.** With `keep_reasoning` on, the compaction threshold counts
  reasoning tokens, and compaction drops reasoning from every kept turn except the newest. The default is
  still off.
- **`kc tune` (M13).** Tunes one skill file from scored runs: an editor model sees how runs of a train task
  went and proposes one small edit; it is kept only if runs of a held-out task generate at least 10% fewer
  tokens with no drop in score on either task. A tuning run that is killed carries on from the same
  `--out` folder.
- **A second benchmark and `kc eval --skill` (M13, first half).** `eval/bench-ledger` is a double-entry
  ledger with 84 hidden tests (`--bench eval/bench-ledger --hidden-total 84`). `--skill FILE` gives the run one
  skill and nothing else from skills, memory or notes; the row's arm ends in `+skill[name]`.
- **Planner (M11).** `kc plan "goal"` writes `.kc/plan/PLAN.md` and a file per milestone (scope, done-when
  commands), knowing which profiles and harnesses can do the work. `--planner <profile>` on `kc run` and
  `kc eval` plans first, on a stronger model if you like, and the agent doing the work follows the plan.
- **Long jobs and whole output (M12).** `shell` with `background: true` starts a command with its output in
  `.kc/jobs/job-N.log` and returns at once; the new `job` tool shows the log's end and the exit code, waits or
  stops it. Shell output over 30,000 characters is still cut, and the whole of it is saved under `.kc/out/`
  and named in the cut. `--meter` ends each turn with the turn count, context use and time so far.
- **Teams stop workers that go in circles (T4).** A subagent with 8 points of repeated work is stopped and
  reports (`--stall-after`); the orchestrator is told how to hand the piece on and, after two unfinished
  subagents in a row, to change the approach. Reviewers get 30 turns (`--reviewer-turns`) and write only under
  `.kc/`. A command killed at its timeout twice is not run a third time, whatever timeout it asks for.
- **The room is a working app.** Two views of the same panels: the 3D room and a standard layout with a
  sidebar and columns of panels that can be added, closed, folded, dragged and resized. The Kairos Code panel
  shows a thread live (messages, tool calls with their results, permission prompts and questions answered in
  place, a box to start a task or say more to a running one). The Agents panel shows who is working, a pulse
  when mail passes, expandable messages and each agent's own work. New Sessions and Activity panels, a top bar
  with what is running, notifications and settings. `kc serve` adds `/v1/desk/sessions`, session and agent
  transcripts, `active` flags on teams and agents, and `POST /tasks/{id}/tell`.
- **Slot parking says when it turns itself off.** A failed slot save (no `--slot-save-path`, or its folder
  missing) used to switch parking off silently, and a team then re-prefilled every handover; now the agent
  that finds it off warns, with the server's error.
- **Other harnesses as workers (M10).** `--worker harness:claude-code` (also `codex`, `opencode`, `pi`) hands a
  team's pieces to another harness: one headless run per brief, its output the report, its cost in the spend.
  Harnesses are TOML files (`harnesses/`, `.kc/harnesses/`, `~/.kairos-code/harnesses/`); `kc harnesses` lists
  them and whether each is installed.
- **Skills, memory and notes (M9).** Skills (`SKILL.md` folders, Claude Code's layout) from `.kc/skills/`,
  `.claude/skills/`, `~/.kairos-code/skills/` and `KC_SKILLS_DIRS`, listed in the prompt and loaded with the
  `skill` tool. Memory in `.kc/memory/` and `~/.kairos-code/memory/`, with each `MEMORY.md` in the prompt and a
  `memory` tool. A notebook, `.kc/notes.md`, shared with the user (`notes` tool, `kc notes`, `/note`). New
  commands `kc skills`, `kc memory`, `kc notes`; `/skills` and `/memory` in the TUI; `--no-knowledge` on `kc run`.
  `kc eval` leaves them out.
- **Team agents know their turn budget.** A worker's note gives its turns and tells it to stop once the
  brief's check passes; at three quarters of the budget, workers and the orchestrator get one note with the
  turns left. Solo runs are unchanged.
- **Circles of tool calls are pointed out.** When the newest 2–12 calls repeat the ones before them with the
  same arguments, the agent is told it is going in a circle.
- **`kc eval` scores a run whose tests hang.** When pytest is killed after 600 s, the score comes from the
  progress marks it printed instead of 0.
- **A team's orchestrator delegates its code changes.** Its writes outside `.kc/` are refused with a note to
  hand the change to a worker.

## 0.2.0 — 2026-12-09 — The engine is the default
- Engine track E1: Qwen4-35B-A3B runs in kairos-code-engine (`tools/qwen4`, CPU reference and CUDA decoder),
  matching llama.cpp's logits within its own CPU/GPU spread; decode 32.7 tok/s on the RTX 2060.
- Engine track E2, part 1: device-side expert cache, CUDA graphs and dp4a bring decode to 35-37 tok/s;
  `qwen4 serve` is an OpenAI-compatible server, and the new built-in profile `qwen4-35b-engine` points kc at it.
- Engine track E2, later parts, and E3: batched prefill on the tensor cores, quantised KV (q8/q4) to 256k,
  prompt-cache slot files, server features; `qwen4 tune` writes run profiles, and PLE rows have selectable read
  modes. Details in kairos-code-engine's CHANGELOG.
- Engine track E4: the KV cache lends its unused tail to the expert cache (128k decode 34.2 → 36.1 tok/s, 256k
  32.3 → 36.3). A wrong transpose in prefill attention, found by the eval, is fixed. `kc eval` against the
  engine at 128k: 74/75, against llama-server's 73–74/75.
- **`qwen4-35b-engine` is the default profile** (128k context, `qwen4 serve` on port 8090). `qwen4-35b-local`
  (llama-server) is the fallback: pass `-P qwen4-35b-local` or set `KC_PROFILE`.

## 0.1.0 — 2026-12-08 — First cut
- `README.md`: what kc is, the eval numbers, install, profiles and keys, commands, permissions, layout.
- The benchmark is in the repo (`eval/bench`) and built into `kc`, so `kc eval` runs anywhere; `--bench` points
  at another one.
- `kc eval` uses `python3` off Windows, where there is often no `python`.
- `*.sh` files are checked out with LF on every platform, so `install.sh` runs from a Windows checkout in WSL.

## 0.0.9 — 2026-12-08 — M8 polish
- The shipped profiles are built into `kc`, so an installed copy runs without a checkout; files on disk still
  win. `kc profiles` (and `--json`) lists them with where each came from and whether its key is found.
- `kc update` says whether a newer release is tagged.
- `kc dashboard` builds `eval/dashboard.html` from the eval results; `kc eval` rebuilds it after each run.
- `install.ps1` and `install.sh` build and install `kc` into `~/.kairos-code/bin` (or a prefix you give).
- Run totals and the stop line count vision requests made by tools, and the spend cap includes them.
- Permission rules: `Shell(cargo *)` means the same as `Shell(cargo:*)`; a pipeline's output filters
  (`Select-Object -Last N`, `head`, `tail`, `wc`, `Out-String`) need no rule of their own.
- `write` reports the old and new line counts, and keeps a copy when a rewrite drops most of a file.
- A key file path in a profile can start with `~`. The OpenRouter profiles read
  `~/.kairos-code/keys/openrouter.txt` (or `OPENROUTER_API_KEY`), so they work on any machine.
- `kc ask` takes the profile as `-P`, like the other commands (`-p` still works).
- Docs: `docs/profiles.md` and `docs/api.md` (the `kc serve` HTTP API and `kc mcp`).

## 0.0.8 — 2026-12-08 — M7 Blender and Godot
- `--apps` (in `kc run`, the TUI and `kc serve`) gives the agent Blender and Godot, whichever is installed
  (found through `KC_BLENDER` / `KC_GODOT`, `PATH`, or `Program Files`):
  - `blender_run` runs a bpy script headless with factory settings; `blender_render` renders a .blend's camera
    view to PNG.
  - `godot_check` parses every GDScript file; `godot_run` runs a project or a SceneTree test script headless
    at a fixed 60 fps and reports its errors and warnings, repeats folded; `godot_capture` saves a rendered
    frame.
  - Renders and frames can be checked by the vision model (`question`); `image_look` asks about any image.
- Permission rules `Blender` and `Godot`; the runs ask until one allows them.
- `--vision` now serves `--apps` as well as `--desktop`.

## 0.0.7 — 2026-12-08 — M6 computer use (Windows)
- `--desktop` (in `kc run`, the TUI and `kc serve`) gives the agent the desktop: `desktop_windows`,
  `desktop_tree` (the UI Automation tree as text, with element ids and state), `desktop_act`, `desktop_launch`
  and `desktop_look`.
- `desktop_look` asks a vision model about a screenshot: `--vision PROFILE`, or the main profile if it has
  `vision = true`.
- Permission rules per app: `Screen(app)` to look, `Desktop(app)` to act. Browsers and terminals are read-only
  unless a rule names them.
- Messages can carry images (OpenAI and Anthropic formats).
- Refused tool calls show what was refused.

## 0.0.6 — 2026-12-08 — M5 MCP and Kairos
- MCP client: servers from `.mcp.json` (user dir, project root, `--mcp-config`), stdio or HTTP; tools are
  `mcp__<server>__<tool>` and ask for permission unless a rule allows them (`mcp__server` allows a whole server).
  `--no-mcp` turns them off.
- `kc mcp`: Kairos Code as an MCP server over stdio, with `start_task`, `task_status`, `task_events`,
  `answer_question`, `cancel_task` and `list_tasks`.
- `kc serve`: the same over HTTP, with events as server-sent events and MCP at `/mcp`. Loopback by default;
  `--token` (or `KC_SERVE_TOKEN`) for bearer auth, required off loopback.
- Tasks can ask the user (`ask_user`), and permission prompts become questions a client answers.
- Kairos: a `kairos-code` MCP entry (disabled until enabled) that points at `kc serve`.
- Fix: on Linux, closing an MCP client no longer hangs waiting for its server.

## 0.0.5 — 2026-12-08 — M4 orchestration
- Teams: `--worker PROFILE` (and `--reviewer`) makes the main agent an orchestrator with `delegate`, `wait`,
  `reply`, `tell` and `cancel`; subagents ask questions or send progress through `message_orchestrator`. Mailbox
  and per-agent logs in `<session>-team/`. Budgets: `--worker-turns`, `--worker-minutes`, `--max-spend`.
- Local agents take turns on llama-server's slot, with KV parked and restored between them (slot save/restore).
- `kc eval --arm team`: the single prompt to an orchestrator with subagents; the row sums every agent's tokens.
- `kc run`: several tasks in one session (`-p` repeated, `--prompt-file`) and `--resume`.
- A subagent that runs out of turns, tokens or context writes a handover report before it stops.
- A finished subagent's KV is dropped instead of parked.
- `kc eval` also scores a second hidden suite of edge cases (`scoring/test_edge.py`, 74 tests) when the benchmark
  has one: `edge_passed` / `edge_total` columns, `_score_edge.txt`.
- Measured: cloud-only 75/75 (837 s, $0.59), local-only 75/75 (4217 s, $0), hybrid 73/75 (6272 s, $0.16).
- `fetch` tool with `Fetch(domain)` permission rules and the TUI's `/export`, written by `kc` itself in the M3
  long session.

### Fixes from the first long sessions
- After a compaction the model is told to trust the summary and go on, not re-read what it covers.
- A call that returns exactly what the same call returned before says so (counted as `repeats`).
- A turn with no answer and no tool call no longer ends the task; the model is asked to go on (twice).
- Reasoning is cut at 1.5x the budget even on backends that cap it themselves (OpenRouter overshot to 29k).
- `2>&1` no longer splits a command for permission matching; shell output is stripped of escape codes.

## 0.0.4 — 2026-12-07 — M3 live use
- `kc` / `kc chat`: an interactive TUI (ratatui) with streaming output, one-line tool calls that expand (ctrl+o),
  diffs for edits, and a status line with context used, per-turn cache hit and prefill/decode speed. Esc interrupts;
  messages typed while the agent works go in before its next request. Warms the server on start.
- Permission prompts: allow once, always (written to `.kc/settings.toml`), or deny with a reason. `/permissions`,
  `/allow`, `/ask`, `/deny`, `/unrule` view and edit rules, keeping the files' comments.
- Sessions saved as JSONL under `~/.kairos-code/sessions/`; `kc sessions`, `kc resume [N|id]`, `/sessions`,
  `/resume`, `/clear`. `kc run` saves one too (`--no-session` to skip).
- Compaction: automatic at 75% of the context (`--compact-at`), or `/compact`; keeps the latest turn and turns itself
  off if it can't get under the threshold.
- Plan mode with approval (`/plan`, then `y`); thinking on for planning turns, off for execution turns; `/think`.
- Project instructions from `KAIROS.md`, `CLAUDE.md` or `AGENTS.md` in the system prompt.
- `kc run` prints one line per request with the cache hit and speed.
- Not yet met: M3's multi-hour session on a real repo.

## 0.0.3 — 2026-12-07 — M2 agent loop
- Tools: read, write, exact-string edit, glob, grep, shell (PowerShell / bash, timeouts, process-tree kill), todo.
- Permissions modelled on Claude Code: allow / ask / deny rules in user, project and local settings and flags;
  modes default, accept-edits, plan, bypass (`--yolo` only).
- The agent loop: append-only context, cache-hit check per request, context-limit handling, reasoning dropped from
  history. `kc run -p` (headless) and `kc eval` (the test-project benchmark): 74/75 on the local model.

## 0.0.2 — 2026-12-07 — M1 providers
- Backends: OpenAI-compatible (llama-server, OpenRouter, generic dialects), Anthropic Messages, sp-daemon stub.
  Streaming, cancellation, usage and timing; reasoning on/off with a budget; tool-call repair.
- `kc ask` with a stats footer.

## 0.0.1 — 2026-12-07 — M0 groundwork
- Cargo workspace, model profiles (`profiles/*.toml`), llama-server timing smoke test, CI on Windows and Linux.
