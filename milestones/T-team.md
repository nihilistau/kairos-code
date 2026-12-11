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

## T2 — Point out a circle of calls

The T1 rerun (74/75, 5445 s, 222 requests) still had both workers at their 80-turn cap. Worker w1 spent its
last 30 turns in an exact 8-call circle (edit, run a scratch script, read twice, write a trace script, run
it, edit…) with the same output lengths each round. The repeated-call note didn't fire, because the edits
changed what the reads returned.

- When the newest p calls (2 ≤ p ≤ 12) are the p before them again (same tools, same arguments, same order),
  the last result gets a note: you are going in a circle; find out why the result isn't changing and try
  something else, or finish and report. Counted under repeats, logged as `cycle`.
- The window starts over after a note, so the same circle is pointed out again only after two more rounds.

Done when: unit tests for the period finder, a loop test that sees the note, and a team rerun recorded.

## T3 — The orchestrator delegates its code changes

In the T1 and T2 runs the orchestrator made 23 and 27 edits of its own; in the T2 run it ran out of its 60
turns mid-fix and left code that hangs a hidden test. In the first run it made none and its workers did
the work.

- In a team, the orchestrator's writes outside `.kc/` are refused, with a note to delegate the change
  instead. Its note says the same: every change to code or tests goes to a worker, even a one-line fix.
- Shell commands are not limited: it still runs the tests to check a worker's result.

Done when: a loop test shows writes outside the folder refused (including a `..` escape) and writes
inside allowed; three team runs on the engine are recorded against the earlier three (70, 74, 21).

Done 2026-12-11: three runs scored 75, 75 and 74 with no orchestrator edits outside `.kc/`
(`docs/progress.md`). Wall time still swings from 1.7 to 9.5 hours, from workers running to their turn cap.

## T4 — Stop workers that go in circles; change the approach after two failures

T3's third run scored 74/75 but took 9.5 hours (`docs/progress.md`, 2026-12-12). No delegate passed
`max_turns`, so all ten subagents had 80 turns, and six used them all. One worker rewrote a trace script 20
times and edited no source (8 circle notes, 23 repeat notes, none of which changed what it did). Four more
in a row were sent to repair the same hand-written stack machine, which the plan had asked for; the fast runs
kept ordinary recursion and were right first time. The reviewer took 2.5 hours on a suite that already
passed, and edited code.

- A subagent is stopped as stalled at 8 points of repeated work (a call that returned what it returned
  before is 1, a pointed-out circle is 3; `--stall-after`, 0 is off). It gets one last request for a report:
  what works, the failing command and output, what it tried, whether the approach looks wrong.
- After a subagent that didn't finish, the orchestrator's `wait` result says to check the state, quote the
  report in the next brief and pass `max_turns 30` for a known fix. After two in a row it says to change
  the approach: the simplest design that meets the spec, or smaller pieces.
- Reviewers get 30 turns (`--reviewer-turns`) and write only under `.kc/`.
- A command killed at its timeout twice is not run again (any agent, any `timeout_s`); each of the second
  timeout and a refused retry is 3 points.
- The orchestrator's note: whoever builds a piece writes its tests; acceptance checks are commands; a small
  `max_turns` for a known fix.

Done when: a team test shows a stalled worker stopped and reported, the two notes, and a reviewer's write
refused; team runs with T4 are recorded against T3's three (requests, wall time, score).

