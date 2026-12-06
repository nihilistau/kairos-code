# M5 — MCP and Kairos

## Scope
- MCP client: stdio and HTTP servers from a config file; their tools join the registry, schemas kept compact.
- MCP server: expose `start_task`, `task_status`, `task_events`, `answer_question`, `cancel_task`, so Kairos
  (or Claude) can hand Kairos Code a job and follow it.
- HTTP/SSE API (`kc serve`) with the same surface for the Kairos UI.
- In Kairos (source of truth: the private `shannon-prime-kairos`; the public `Kairos` repo and
  `D:\Files\Projects\Kairos` are exports that get overwritten), the smallest possible client: Kairos can start a task, show progress, relay
  questions to the user and report the result. Follow that repo's own CLAUDE.md/AGENTS.md rules.

## Done when
- From a Kairos chat, the companion starts a coding task in Kairos Code and reports the outcome.
