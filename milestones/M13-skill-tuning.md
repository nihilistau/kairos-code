# M13 — Skills tuned from scored runs

From `docs/IDEAS.md` ("From Freehand and the AgentOpt papers"). SkillOpt trains one skill file from scored
runs with small edits, kept only when a held-out score improves. `kc eval`'s hidden tests are that gate, but
with one task a skill would be fitted to the spreadsheet spec. So the first half is a second task and a way
to score a run with a skill.

## Scope
- First half (this milestone's first PR):
  - `eval/bench-ledger`: a plain-text double-entry journal (parser with exact error messages and line
    numbers, balances, register, monthly sums, a report, canonical text, a CLI, a speed test). 84 hidden
    tests, checked against a reference implementation that is not in the repo.
  - `kc eval --skill FILE`: the file goes to the run folder's `.kc/skills/<name>/SKILL.md`; the agent (and
    team subagents) get the skill index and the `skill` tool, not memory or notes. The arm is named
    `…+skill[name]`.
- Second half:
  - `kc skill tune`: run the train task with the skill, show an editor model what failed and how the run
    went, take a small edit (add, delete or replace lines), and keep it only if the held-out task's score
    does not drop and the two together improve. Several runs a side, because single runs vary widely.
  - The rule for skills kc writes for itself, from SkillLens: concrete failure mechanisms with their fix,
    specific actions, a list of actions to avoid.

## Done when
- First half: tests cover the skill-only index and tool; the ledger tests pass against the reference; one
  real run of the ledger task is in `docs/progress.md`, with and without a hand-written skill.
- Second half: a tuned skill beats the starting skill on the held-out task over at least three runs a side.
