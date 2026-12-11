# Ideas for after M8

Kairos Code is meant to become a primary project: it pulls together the engine, Kairos and the agent work
that's been heading this way. Like the engine and Kairos, it's custom-built for one person and one machine,
a place to play and work out neat tricks rather than a general product. These ideas are for after the
core milestones. Some may move into the plan earlier. Add to this file freely.

## One desktop app: Kairos + Kairos Code
- A desktop app (Claude-app style) that holds both: the companion and the coding/agent workspace, with
  a quick switch between them and shared history, memory and settings.
- Kairos drives Kairos Code: the personal assistant writes the plans, talks to Kairos Code or drives it
  directly, follows progress, answers its questions and reports back. You talk to her; she runs the work.
- Customisable GUI: panels, layouts, themes, what's shown where. Panels for live plans, agents and their
  mailboxes, model/GPU stats (tok/s, cache hit, VRAM), diffs, terminals, screenshots.
- First prototype: the Kairos room (`ui/`, at `kc serve`'s `/room/`), a 3D room with these panels live on
  its walls. Next: diffs, terminals and screenshots as panels; a flat layout beside the 3D one; and a shell
  (Tauri or WebView2) so it runs as an app.

## Planner / plan-creation system
- First cut in M11 (`milestones/M11-planner.md`): `kc plan` and `--planner`. Next: living plans, and routing
  each milestone to the model or harness the plan names.
- A dedicated planner that writes plans in the shape that works best for this setup: milestone files with
  goals and "done when" checks, continuity links, loose on the how. The format proven on asm, Avatar3 and
  Kairos Code itself.
- Knows the available models, their speed and quirks, the GPU budget and costs, and splits work accordingly
  (what runs local, what goes to OpenRouter or Claude, what runs in parallel).
- Plans are living documents: agents update them as they go, the reviewer checks against them.

## Skills, memory, notes
- First cut in M9 (`milestones/M9-skills-memory.md`): skill folders, memory folders with a `MEMORY.md` index,
  and `.kc/notes.md`. Next: Kairos pointing `KC_SKILLS_DIRS` / `KC_MEMORY_DIR` at its own, and the room
  showing memory and notes as panels.
- Skills: folders of instructions and scripts the agent loads when relevant (Claude-style SKILL.md), shared
  between Kairos and Kairos Code.
- Memory: durable facts about projects, preferences and past decisions, shared with Kairos's memory system.
- Notes: a scratchpad / notebook the agents and the user both write to.

## Driving other agents
- First cut in M10 (`milestones/M10-other-harnesses.md`): one-shot runs of Claude Code, Codex, opencode and pi
  as team workers. Next: their streaming protocols, so an external worker can ask the orchestrator questions.
- Use Claude Code, pi, opencode, Grok Code and similar as workers: an adapter that runs them headless, passes
  a brief and reads back the result, so the orchestrator can pick the best harness for a job, not just the
  best model.
- Grok bot integration, and generally being usable wherever the others are (editor integrations, CI,
  GitHub actions).

## Reach
- MCP everywhere: as client and server (M5), plus a catalogue of the servers already in use.
- Mobile / remote control: watch and steer sessions from the phone, approve permission prompts, get
  notified when a task finishes or is blocked. Could tie into the Android "lite" Kairos.
- Remote/cloud execution: hand long jobs to RunPod while the local machine keeps the interactive work.

## Engine tricks to explore
- KV slot parking and restoring as a first-class feature (fast subagent switching).
- Shared prefixes across subagents to cut prefill.
- Speculative / draft models once the hardware allows (MTP didn't pay off on the 2060).
- Further engine work beyond the E-track (see milestones/E-engine.md).
