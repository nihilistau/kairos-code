# M4 — Orchestration

## Scope
- Roles: orchestrator/planner, worker, reviewer. Each role picks a profile, so any provider can drive any
  other: an OpenRouter or Claude orchestrator driving local workers, a local orchestrator calling a cloud
  reviewer, or all local.
- Subagents with their own context, spawned by the orchestrator as a tool call with a task brief, the files
  in scope and a budget (turns, tokens, reasoning cap, wall time). They return a structured report.
- Scheduling: the single local slot runs one local subagent at a time — park a subagent's KV with
  llama-server's slot save/restore (`--slot-save-path`) instead of re-prefilling, and measure the swap time.
  Cloud subagents can run in parallel.
- Messaging: a mailbox per agent (JSONL on disk). Subagents can send the orchestrator a question, a progress
  note or a blocker and wait for the answer; the orchestrator can redirect, cancel or hand over more context
  mid-task. Questions the orchestrator can't answer go up to the user (or to Kairos via M5).
- Planning: the orchestrator writes `.kc/plan.md` with tasks, owners and acceptance checks; workers tick
  tasks off; the reviewer checks each against its acceptance check and can send it back with notes.
- Budget controls: max cloud spend per task, max wall time, max reasoning per role.

## Done when
- `kc eval` compares: local-only, cloud orchestrator + local workers, cloud-only. Score, time and cost for
  each are in `docs/progress.md`, alongside the test-project's hand-driven orchestrated result.
