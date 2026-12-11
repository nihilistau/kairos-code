# M11 — Planner

From `docs/IDEAS.md` ("Planner / plan-creation system"). Until now the agent that does the work also plans
it. In the 9.5-hour T3 run that plan asked for a hard design the spec didn't need, and every worker after it
paid. Planning is a few thousand tokens; it can go to a stronger model for cents while the work stays local.

## Scope
- `kc plan "goal"`: a planner agent reads the project and writes `.kc/plan/PLAN.md` (goal, constraints, a
  table of milestones with done-when and who) and `.kc/plan/milestones/M<n>-<name>.md` (scope, done-when
  commands, notes). It thinks, and it can write only its plan folder.
- The planner's rules: one agent's job per milestone; the first builder writes the tests; say what and how
  to check, not how to build; the simplest design that meets the spec.
- It is told what can do the work: every profile (local and free, or cloud and paid, context, whether its
  key is there) and the installed harnesses, and names one per milestone.
- `--planner PROFILE` on `kc run` and `kc eval`: plan first with that profile, then the agent doing the work
  (solo or a team's orchestrator) is told to follow the plan. `kc eval` counts the planner's tokens, cost
  and time in the row, as `…+plan[profile]`.

## Done when
- Unit tests cover the resource list, reading a plan folder in order and the follow note; a loop test shows
  the planner's writes outside its folder refused.
- `kc eval --arm team` with and without `--planner` (a cloud planner over the same workers) is recorded:
  score, requests, wall time, cost.

## Later
- Plans as living documents: agents ticking milestones off, a reviewer checking against them.
- The orchestrator routing each milestone to the profile or harness the plan names (today it has one worker
  profile; the Who column is advice).
