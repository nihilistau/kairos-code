# M10 — Other harnesses as workers

From `docs/IDEAS.md` ("Driving other agents"). A team's workers are kc agents on a model profile. Sometimes
the better worker is another harness: Claude Code for a hard change, Codex or pi for a second opinion. The
orchestrator should be able to pick a harness as well as a model.

## Scope
- A harness is a TOML file: the command line, where the brief goes (`{brief}`, `{brief_file}` or stdin),
  and how to read the result (plain text, or fields of a JSON object: report, error flag, cost, tokens,
  turns). Built in: `claude-code`, `codex`, `opencode`, `pi`. Files in `.kc/harnesses/` and
  `~/.kairos-code/harnesses/` add more or override them.
- `--worker harness:<name>` (and `--reviewer`) runs that role in the harness: one process per `delegate`, in
  the project folder, its output the report. It can't ask questions (`tell` and `reply` say so); `cancel`
  and the wall-clock limit kill its process tree. Its cost counts toward `--max-spend`.
- Windows: npm's `.cmd` shims (`claude.cmd`, `pi.cmd`) are found through `PATHEXT` and run through `cmd`.
- `kc harnesses` lists them and whether each program is installed.

## Done when
- Unit tests cover the files, placeholders, JSON fields, failures and cancelling; a team test runs a stand-in
  harness as a worker through `delegate`, `tell` and `wait`.
- On Beast, a team run with a local orchestrator and `--worker harness:claude-code` finishes a small task in
  a scratch project; the report, cost and wall time are in `docs/progress.md`.
