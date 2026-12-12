# Kairos Code — plan

A local-first coding and agent harness in Rust. It drives a model on the RTX 2060 (llama.cpp now, the
kairos-engine later), can hand work to cloud models when that's the better call, and can be driven by
Kairos itself. Beyond code it reaches the desktop: shell, computer use, Blender and Godot.

It's custom-built, like the engine and Kairos: suited to one person and this machine, a place to play and
work out neat tricks rather than a general product. It's meant to become a primary project, the place
where the engine, Kairos and the agent work come together. Longer-range ideas (a combined Kairos + Kairos
Code desktop app, Kairos driving it as a personal assistant, a planner system, skills/memory/notes, driving
Claude Code / pi / Grok Code as workers, mobile control) live in `docs/IDEAS.md`.

This plan sets goals and constraints, not implementations. The agent building it should make the calls
and record them in `docs/decisions.md`.

## Why build one instead of using Claude Code / opencode / pi

The existing harnesses are built for fast cloud models with huge prefill budgets. On this machine the
costs are different, and the harness should be shaped around them:

| Cost on this rig | What it means for the harness |
|---|---|
| Prefill ~300 tok/s at long context, decode ~34–37 tok/s (Qwen4-35B-A3B, see `docs/model-notes.md`) | A 20k-token system prompt costs ~60 s before the first token. Keep the fixed prefix small (target < 4k tokens) and compact tool schemas |
| llama-server reuses the KV cache only for an unchanged prefix | Context is **append-only**. Never rewrite, reorder or re-render earlier messages; no per-turn timestamps in the system prompt. Compaction is a deliberate, rare event |
| One GPU, one fast slot | Subagents run one at a time. Park and resume their KV with llama-server's slot save/restore instead of re-prefilling |
| Expert cache needs warming; first request is slower | Keep the server resident; warm it on start |
| Local models fumble tool-call formats more than frontier models | Constrain tool calls with JSON schema / grammar where the backend supports it, and repair malformed calls instead of failing the turn |
| Some steps are better done by a stronger model | Route by role: an orchestrator on OpenRouter or Claude can plan and drive local subagents, which message back with questions and reports |
| Thinking models will spend their whole output budget reasoning about a big task | Reasoning on/off and a reasoning budget per request and per role; think in planning turns, act in execution turns |

## Shape

A Cargo workspace. Suggested crates — rename or merge as the work shows:

- `kc-core` — the agent loop, messages, tool registry, permission policy, session store, compaction
- `kc-providers` — OpenAI-compatible chat (llama-server, LM Studio, OpenRouter), Anthropic Messages,
  and the kairos-engine sp-daemon. Streaming, tool calls, usage/timing capture, per-model quirk profiles
- `kc-tools` — read / write / exact-string edit / glob / grep / shell (PowerShell + bash, with timeouts and
  process-tree kill) / web fetch / todo list
- `kc-mcp` — MCP client (use any MCP server) and MCP server (so Kairos or Claude can drive Kairos Code)
- `kc-desktop` — Windows computer use: screen capture, UI Automation tree, input. Read-first, act-second
- `kc-apps` — Blender (run bpy scripts / a socket add-on) and Godot (headless runs, scene/script edits,
  editor plugin) bridges
- `kc-cli` — `kc` binary: TUI (ratatui), headless `kc run -p "..."`, `kc eval`
- `kc-server` — HTTP/SSE API over sessions, for the Kairos UI

## Principles

1. **Measure first, every milestone.** `kc eval` (from `test-project`) is the scoreboard: hidden tests
   passed, wall time, tokens in/out, prefill vs decode time, tool-call error rate. A change that doesn't
   move the scoreboard or a named capability isn't done.
2. **Prefix discipline is a feature.** Log cache-hit tokens per request; treat a drop as a bug.
3. **The model is a profile, not a constant.** Context size, thinking on/off, tool-call format, sampler
   settings and known quirks live in `profiles/*.toml`.
4. **Plain files are the state.** Sessions, plans and logs are JSONL/Markdown on disk, readable by people
   and by other agents. No database until it hurts.
5. **Permissions default to ask** for anything that writes outside the project, runs an unlisted command,
   or touches the desktop. A `--yolo` flag exists for sandboxed runs.
6. **Kairos is a client, not a dependency.** Kairos Code runs without Kairos; Kairos drives it through MCP
   or the HTTP API.

## Milestones

| # | Goal | Done when |
|---|---|---|
| M0 | Groundwork | Workspace builds on Windows; CI runs; provider smoke test against the local llama-server; `docs/model-notes.md` holds the measured numbers |
| M1 | Talk to models | `kc ask` streams from llama-server, OpenRouter and Anthropic with usage + timing; profiles load |
| M2 | Agent loop + permissions | Allow/ask/deny rules and modes in place; `kc run -p` completes the test-project spec headless with the local model; hidden-test score recorded |
| M3 | Live use | TUI, resumable sessions, compaction, permission prompts; cache-hit rate reported per turn |
| M4 | Orchestration | Planner/worker/reviewer roles, subagents with parked KV slots, model routing; eval compares local-only vs mixed |
| M5 | MCP + Kairos | MCP client + server; Kairos starts a task, watches progress and reads results |
| M6 | Computer use | Screenshot, UIA tree, click/type on Windows, gated by per-app permission; completes a scripted desktop task |
| M7 | Blender + Godot | Agent builds a small Blender scene and a small Godot scene from a prompt, verified by render / headless run |
| M8 | Polish | Packaging, docs, eval dashboard, the harness used to work on itself |
| M9 | Skills, memory, notes | Skills load when relevant; a fact saved in one session is used in the next; a notebook shared with the user |
| M10 | Other harnesses as workers | A team hands work to Claude Code, Codex, opencode or pi as well as to kc agents |
| M11 | Planner | `kc plan` writes milestone files for a goal; a cloud planner over local workers is measured |
| M12 | Long jobs, whole output, a meter | Background shell jobs with a log, cut output saved whole, `--meter`; measured on a team eval |
| M13 | Skills tuned from scored runs | A second benchmark, `kc eval --skill`, and `kc tune`: small skill edits kept only when a held-out task takes less work |
| M14 | Git and GitHub | `git` and `github` tools with reads that don't ask, a Git panel in the room, `/git` in the TUI |

### Engine track (parallel)

The kairos-engine doesn't run the Qwen4 architecture yet. The plan is to fork it for Kairos Code, add Qwen4 and
everything llama.cpp does for it, add Strata-style build/placement features, and **beat llama.cpp on this
machine**. Milestones E0–E5 are in `milestones/E-engine.md`. The harness doesn't wait for it: it uses
llama-server until the engine overtakes it.

Each milestone has a file in `milestones/` with scope and acceptance checks. `docs/progress.md` is the
running log: what was done, what was measured, what's next.

## Inputs already on disk

- Local model: `D:\Files\Models\Qwen4-35b-A3-Uncensored\Qwen4-35B-A3B-Uncensored-AD-IQ4_XS-trunk.gguf` + `F:\llama-ple\Qwen4-35B-A3B-Uncensored-AD-PLE.gguf`
  served by `D:\llama.cpp\b13024-cu124\llama-server.exe` (launch lines in `docs/model-notes.md`).
  It exposes `/v1/chat/completions` and Anthropic-style `/v1/messages`.
- Benchmark project and results: `D:\Files\Projects\test-project`.
- Kairos (Python harness, the eventual client): `D:\Files\Projects\Kairos`.
- OpenRouter key: `~/.kairos-code/keys/openrouter.txt` (or `OPENROUTER_API_KEY`) — read at runtime, never copied into
  this repo, logs or commits.
