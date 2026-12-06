# M2 — Agent loop

## Scope
- The loop: model turn → tool calls → results → next turn, until done, a turn limit, or a budget.
- Tools: read (with line ranges), write, exact-string edit (unique match required), glob, grep, shell
  (PowerShell and bash; timeout; kill the whole process tree), todo list.
- System prompt under 4k tokens including tool schemas. Measure it and print the count.
- Append-only context; log cached tokens per request and warn when the cache hit drops unexpectedly.
- Permissions from the start, modelled on Claude Code: rules of allow / ask / deny per tool and per pattern
  (paths, command prefixes, domains), in user, project and local settings files with a clear precedence;
  modes `default` (ask for writes and commands), `accept-edits`, `plan` (read-only) and `bypass` (sandboxed
  runs only). Headless runs take their rules from flags or settings and refuse instead of prompting. Every
  decision is logged.
- Headless: `kc run -p "..." --cwd DIR --profile X --max-turns N --json-log FILE`.
- `kc eval`: port the test-project runner — copy the spec into a fresh temp dir, run the agent, run the
  hidden tests, write a results row (tests passed, wall time, tokens, prefill/decode time, tool errors,
  repairs).

## Done when
- `kc eval` runs the test-project benchmark with the local model end to end, unattended.
- Its score is recorded in `docs/progress.md` next to the Claude Code / opencode baselines from
  test-project, with time and token counts.
