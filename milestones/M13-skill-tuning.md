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
  - `kc tune --skill FILE --holdout BENCH --holdout-total N`: run the train task and the held-out task with
    the skill (`--runs` each, default 3), show an editor model (`--editor`) a digest of the train runs, take
    one small edit (add, delete or replace one line), run both tasks again, and keep the edit only if the
    held-out runs generate at least `--min-gain` (10%) fewer tokens on average with no drop in mean score
    on either task. Rounds, runs and the result go to `--out` (`skill-N.md`, `tune.jsonl`,
    `SKILL.tuned.md`); the starting file is not changed.
  - Tuned for work, not score (Knack, 2026-12-12): the local model passes 84 of 84 on the ledger and 74-75
    of 75 on the spreadsheet without a skill, so score has no room.
  - The editor is told SkillLens's finding: useful skills name concrete failures with their fix, specific
    actions, and actions to avoid.

## Done when
- First half: tests cover the skill-only index and tool; the ledger tests pass against the reference; one
  real run of the ledger task is in `docs/progress.md`, with and without a hand-written skill.
- Second half: tests cover edits, the keep rule, the run digest and the editor prompt; one `kc tune` run on a
  real model is in `docs/progress.md` with what it kept and rejected.
