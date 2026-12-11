# M12 — Long jobs, whole output, a meter

From `docs/IDEAS.md` ("From Freehand and the AgentOpt papers"). Three things that harness does which fit kc's
append-only context, and which the T4 runs showed kc needs: a worker lost 25 minutes running one timing
command three times at growing timeouts.

## Scope
- Background jobs. `shell` takes `background: true`: the command starts with stdout and stderr going to
  `.kc/jobs/job-N.log` and the call returns at once. `job` with an id shows the end of the log and whether
  it runs or its exit code; `wait_s` (up to 600) waits for it; `stop: true` kills its tree; no id lists the
  agent's jobs. Jobs still running when their agent ends are killed. The timeout message points at it.
- Whole output on disk. Shell output over 30,000 characters is cut as before, and the whole of it is written
  to `.kc/out/<hash>.txt`, named in the cut, so the model greps the file instead of running the command
  again. The name is the content's hash: the same output names the same file.
- A meter. With `--meter` the last tool result of each turn ends with
  `[turn 12 of 80 | context 25% full | 12m34s so far]`. It is appended, so the cached prefix is unchanged.
  Off by default until an eval shows it helps.

## Done when
- Tests cover a job started, waited for, stopped and listed, jobs killed with their agent, the saved output
  and its stable name, and the meter leaving earlier messages unchanged.
- `kc eval --arm team` with and without `--meter` is in `docs/progress.md`, and a live run shows a model
  using `background` and `job` for a long command.
