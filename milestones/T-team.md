# Track T — Team runs on the local model

The team arm on the engine (2026-12-09) scored 70/75 but took 15854 s, 563 requests and 215k generated
tokens, against 148–161 requests on llama-server. Six of seven workers and the orchestrator ran to their
turn caps. Slot parking was not the cause: a save → other prompt → restore round trip gives a
bit-identical 300-token greedy continuation, and the 737 saves and restores cost about 412 s in all. The
workers did real work to the end: more edge-case scripts, more tests, nothing the brief asked for.

## T1 — Workers know their budget and stop when the check passes

- A subagent's system note says how many turns it has, and that it stops and reports once the brief's
  check passes; extra tests or scratch scripts beyond the brief are out of scope.
- Three quarters of the way through its turns, the agent gets one note: how many turns are left, finish
  the brief's check and report.
- The same nudge reaches the orchestrator in a team run.
- Off for solo runs, so the staged arm's numbers stay comparable.

Done when: unit tests cover the note and the nudge (sent once, at the right turn, not when off); the team
arm on the engine is rerun and its requests, wall time and score are in `docs/progress.md` next to the
12-09 run.
