# M3 — Live use

## Scope
- TUI: streaming output, tool calls shown compactly with expand, diff view for edits, a status line with
  context used / cache hit / tok/s, interrupt and steer mid-turn.
- Sessions on disk (JSONL); `kc resume`.
- Permission prompts in the TUI (allow once / always for this project / deny), with "always" writing a rule
  to the project settings; a `/permissions` view to inspect and edit the rules from M2.
- Compaction: summarise older turns into a new prefix only when context passes a threshold; measure what it
  costs (one full re-prefill) and pick the threshold from that.
- Plan mode: the agent explores read-only and writes a plan; the user (or an orchestrator) approves, edits or
  rejects it before any write. Think-then-act split: reasoning on for planning turns, capped or off for
  tool-heavy execution turns.
- Slash commands and project instructions file (`KAIROS.md`, falling back to `CLAUDE.md` / `AGENTS.md`).

## Done when
- A multi-hour session on a real repo runs without restarts.
- Cache-hit rate stays high across normal turns (target > 90% of prompt tokens after the first turn).
