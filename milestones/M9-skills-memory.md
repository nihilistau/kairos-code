# M9 — Skills, memory, notes

The first of the `docs/IDEAS.md` items after the core plan. A session today starts knowing only the project
instructions file. What it learned (how this repo builds, a decision and its reason, how the user likes things
done) is gone at the next session, and a procedure that works (cut a release, set up a Blender scene) has to be
explained again each time.

## Scope
- **Skills**: folders with a `SKILL.md` (front matter `name` and `description`, then instructions) and any
  scripts or references beside it, in the Claude Code layout, so existing skills work unchanged. Looked for in
  the project's `.kc/skills/` and `.claude/skills/`, the user's `~/.kairos-code/skills/`, and `$KC_SKILLS_DIRS`
  (where Kairos can point at its own). The system prompt lists each in one line; a `skill` tool loads one, so a
  skill costs prefill only when used.
- **Memory**: Markdown files in `.kc/memory/` (this project) and `~/.kairos-code/memory/` (every project;
  `$KC_MEMORY_DIR` moves it, so Kairos can share one folder). Each folder's `MEMORY.md` is an index that goes
  into the system prompt; a `memory` tool lists, reads, writes, appends and searches.
- **Notes**: `.kc/notes.md`, a notebook the agent and the user both write in (`notes` tool, `kc notes`,
  `/note`).
- Read once at the start of a session, like the instructions file, so the prefix stays fixed.
- Subagents in a team get the same index and tools. `kc eval` leaves all of it out, so the benchmark doesn't
  depend on what is in one machine's home folder.
- `kc skills`, `kc memory`, `kc notes`; `/skills`, `/memory`, `/note` in the TUI; `--no-knowledge` on `kc run`.

## Done when
- Unit tests cover skill discovery and precedence, front matter, the index in the prompt, the tools (including
  paths that try to leave their folder), and a loop test sees the index, loads a skill and writes memory and
  notes (in plan mode, which refuses writes to the project).
- On the local model (`qwen4-35b-engine`), in a scratch project:
  1. Session 1 is told a fact about the project (a build quirk) and asked to remember it; it writes memory.
  2. Session 2, fresh, is asked to build the project and uses the fact without being told.
  3. A task that a project skill covers loads the skill and follows it.
  The three transcripts' outcomes and the fixed prefix with and without knowledge are in `docs/progress.md`.
