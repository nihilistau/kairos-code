# Progress

## 2026-12-06 — plan written
- PLAN.md, CLAUDE.md and milestones M0–M8 created.
- Benchmark of the local model as a coding agent is running in `D:\Files\Projects\test-project`; its
  results feed `docs/model-notes.md` in M0.
- Next: M0.

## 2026-12-07 — M0 groundwork
- Cargo workspace with the eight crates from PLAN.md; `kc` prints its version. Release build 16 s warm.
- Profiles: `qwen4-35b-local` (128k, thinking off, 16k budget) and four OpenRouter benchmark models, context
  lengths from OpenRouter's `/models`. Strict TOML parsing, tested over every shipped profile.
- `kc-providers` reads llama-server's `timings` (prefill/decode/cached); offline fixture test plus an ignored
  smoke test that sends the same prefix twice and expects the second to hit the KV cache.
- CI: fmt, clippy -D warnings, test on windows-latest and ubuntu-latest.
- `docs/model-notes.md` has the benchmark snapshot; `docs/decisions.md` has runtime, HTTP, TUI and config.
- Smoke test (after a power cut; llama-server restarted with the 128k / q8 KV launch from model-notes, model
  loaded in ~50 s), 277-token prompt, same prefix twice:

  | Run | Request | Prefilled | Cached | Prefill | Decode |
  |---|---|---|---|---|---|
  | cold (first after load) | 1 | 277 | 0 | 23 tok/s, 12.2 s | 5.5 tok/s |
  | cold | 2 | 18 | 259 | 45 tok/s | 9.4 tok/s |
  | warm | 1 | 18 | 259 | 77 tok/s | 42.9 tok/s |
  | warm | 2 | 18 | 259 | 94 tok/s | 44.6 tok/s |

  The first request after a load is slow while the expert cache fills (12 s for 277 tokens), so `kc` should warm
  the server on start, as PLAN.md says. Prefix reuse works: `timings.cache_n` and
  `usage.prompt_tokens_details.cached_tokens` agree. Tiny prompts make the tok/s figures noisy; real prefill
  numbers come from the M1 footer check.
- Next: M1 (providers, `kc ask`, reasoning control).

## 2026-12-07 — M1 talk to models (PR 2)
- Backends: OpenAI-compatible (`llama-server`, `openrouter` and `generic` dialects), Anthropic Messages, and an
  sp-daemon stub. Streaming with tools, cancellation, usage and timing. Reasoning on/off plus a budget,
  enforced client-side where the backend can't cap it. Tool-call repair. `kc ask` with a stats footer.
- Measured on llama-server b13024: per-request `thinking_budget_tokens: 30` cut reasoning from 720 to 55
  characters and the model still answered.
- `kc ask` works against the local server and OpenRouter (DeepSeek v4.1 Flash, 1.7 s; Qwen4 with a 300-token
  budget, 74 reasoning tokens, 0.8 s).
- Offline: 7 recorded / damaged stream fixtures and a mock-server test for streaming, the client-side cap
  and cancellation.
- Still to run: the footer-vs-server timing check and the local tool-call test (`tests/live.rs`). After the
  power cut, test-project's `phase-local2.ps1` run took the server's only slot, and a request from here queued
  for 2–8 minutes behind it.

## 2026-12-07 — M2 agent loop (PR 3, in progress)
- Tools, permissions (settings layers, rules, modes, compound-command splitting), the agent loop, `kc run`
  and `kc eval`.
- The fixed prefix (system prompt + 7 tool schemas) is **1050 tokens**, measured with llama-server's
  `/apply-template` + `/tokenize`. The target was < 4k.
- First `kc eval` (pipeline check on OpenRouter while the GPU was busy), staged arm, `qwen/qwen4-35b-a3b`
  with a 16k reasoning budget: **75/75** in **831 s**. 98 requests, 126 tool calls, 0 tool errors, 0 repairs,
  194k output tokens (142k of them reasoning), 10.9M prompt tokens (98% cached), $0.12 on OpenRouter.

  | Arm | Model | Hidden tests | Wall | Requests / turns | Output tokens | Prompt tokens |
  |---|---|---|---|---|---|---|
  | kc staged | qwen4-35b-a3b (OR) | 75/75 | 831 s | 98 | 194k | 10.9M (98% cached) |
  | Claude Code staged | qwen4-35b-a3b (OR) | 75/75 | 1928 s | 86 turns | 306k | 1.09M + 4.5M cache reads |
  | one-shot, think 16k | qwen4-35b-a3b (OR) | 75/75 | 247 s | 1 | 51k | 1.5k |

- What it showed: the context grew to 215k tokens, and about two thirds of it was earlier turns' reasoning
  being sent back. That would not fit the local 128k window. The loop now drops reasoning from history by
  default (`keep_reasoning: false`), which costs only a re-prefill of the newest turn, since the KV cache still
  matches up to the previous prompt.
- Next: the same eval with the local model once the GPU is free. That is M2's "done when".

## 2026-12-07 — M2 local eval (done when: met)
- `kc eval -P qwen4-35b-local --arm staged`, unattended on the local server (128k context, thinking off):
  **73/75** in **4519 s** (75 min). 59 requests, 58 tool calls (2 errors, 1 refused), 2 repairs, 0 cache
  warnings, 82k output tokens, 4.36M prompt tokens of which 99.6% were cached. llama-server's own time:
  prefill 168 s, decode 4333 s. The two failures: a parse error that raised instead of returning `#PARSE!`,
  and an empty CLI `eval` output.
- No local Claude Code staged run has finished yet (the 23:39 run died in the power cut and the 03:00 rerun
  was stopped at 04:52), so the comparison is against the OpenRouter rows above and the local one-shot runs
  (0/75 thinking, 23/75 no thinking).

  | Arm | Model | Hidden tests | Wall | Requests | Output tokens | Prompt tokens |
  |---|---|---|---|---|---|---|
  | kc staged | qwen4-35b local | 73/75 | 4519 s | 59 | 82k | 4.36M (99.6% cached) |
  | kc staged | qwen4-35b-a3b (OR) | 75/75 | 831 s | 98 | 194k | 10.9M (98% cached) |
  | one-shot, no think | qwen4-35b local | 23/75 | 1317 s | 1 | 32k | 1.5k |

- What it showed:
  - Only the plan and implement steps ran. The implement step stopped at a 99k-token prompt with "context full",
    and the test and review steps then stopped at once. The loop kept a full `max_tokens` (32k) free before
    each request, so it gave up with a quarter of the 128k window unused.
  - The plan step took 45 minutes: the first `write` of PLAN.md hit the 32k output cap mid-call, and the model
    then wrote the plan twice more through the shell (12.5k and 11.8k tokens). Decode is ~19 tok/s here, so
    long single outputs dominate the wall time; prefill was under 4% of it.
- Fixed since: the loop now estimates the next prompt (last prompt + last output, exact from usage, plus new
  messages at 3 characters a token), stops only when under 4096 tokens are left, and cuts `max_tokens` to the
  room that remains. Not re-measured yet. Steps 3 and 4 will still run out of room on this task until
  compaction (M3).
- Re-run with the fix (15:39): **74/75** in **3958 s** (66 min), all four steps ran. 108 requests, 106 tool
  calls, 0 errors, 0 repairs, 0 cache warnings, 64k output tokens, 6.93M prompt tokens (99% cached); prefill
  554 s, decode 3351 s. Plan 694 s, implement 1580 s (hit the 60-turn limit), tests 1638 s, review 46 s (stopped
  with the window full). The one failure: `=1="1"` returned `#VALUE!` instead of 0.

  | Run | Hidden tests | Wall | Requests | Output | Steps |
  |---|---|---|---|---|---|
  | before the fix | 73/75 | 4519 s | 59 | 82k | Done / ContextFull / ContextFull / ContextFull |
  | after the fix | 74/75 | 3958 s | 108 | 64k | Done / MaxTurns / Done / ContextFull |

- Next: M3. Compaction is what the review step needs; the 60-turn limit per step may also want raising for
  local runs.

## 2026-12-07 — M3 live use (PR 4, in progress)
- TUI (`kc`, `kc chat`): streaming text, reasoning folded to one line, tool calls as one line each with output and
  diffs expanding on ctrl+o, a diff for every `edit` (`similar`), a status line (profile, mode, context used,
  per-turn cache hit, prefill and decode tok/s, elapsed). Esc interrupts; typing while the agent works queues the
  message and it goes in before the next request. Warms the server on start (one-token request with the fixed
  prefix): 28 s cold after a long idle, after which the first real turn finds the prefix cached.
- Permission prompts in the input box (y once, a always, n no, or type a reason); "always" writes the suggested rule
  to `.kc/settings.toml`. `/permissions` lists mode, rules and their files; `/allow`, `/ask`, `/deny`, `/unrule` edit
  them without losing comments.
- Sessions: JSONL in `~/.kairos-code/sessions/<project>/`; `kc sessions`, `kc resume [N|id]`, `/sessions`,
  `/resume`, `/clear`. `kc run` saves one too (`--no-session` to skip).
- Compaction (auto at 75% of the window, `--compact-at`, `/compact`), plan mode with approval (`/plan`, then y),
  thinking on for plan turns and off for execution turns, `/think`, project instructions from
  `KAIROS.md` / `CLAUDE.md` / `AGENTS.md`. `kc run` prints one line per request with the cache hit.
- Tests: 9 agent-loop tests against a scripted server (approvals once/always/deny, steering, compaction + session
  replay, the compaction guard, plan-mode thinking) and 2 TUI tests that drive the app in-process with keys and render
  it to a test terminal (approval, plan review, diff, queued messages).
- Live, local server, a small real task (extend stats.py, write and run 33 unittest tests):

  | Run | Compactions | Requests | Prompt (cached) | Out | Wall | Result |
  |---|---|---|---|---|---|---|
  | no compaction | 0 | 13 | 51k (93%) | 2.9k | 182 s | tests pass |
  | forced at 4.6k, first version | 8 | 23 | 149k (56%) | 21.9k | 1256 s | tests pass, compacted every turn |
  | forced, tail sized to threshold | 8 | 32 | 108k (71%) | 11.3k | 700 s | tests pass, re-read loop |
  | forced, latest turn always kept | 1 | 12 | 37k (83%) | 3.2k | 198 s | tests pass |

  Per-turn cache hit on normal turns was 94–99%; the dips are the first turn (system prompt only), turns after large
  tool output (new tokens, not a miss) and the turn after a compaction. No cache warnings in any run. Cost per
  compaction is in decisions ("Compaction threshold").
- Not yet done for M3's "done when": a multi-hour session on a real repo in the TUI. The TUI has been started
  against the local server (renders, warms, exits with the resume hint) and driven in tests, but not used by hand
  for a long session yet.
- Next: that long session (on this repo), fixing whatever it turns up, then M4.

## 2026-12-07 — M3 long session, first attempt (dogfood)
- `kc run` on a worktree of this repo, local server, three tasks from a prompt file (a `fetch` tool with
  `Fetch(domain)` rules, a TUI `/export`, tests for `summarize`/`system_prompt`). Stopped by hand after 63
  requests and ~45 min on task 1 with **no file edited**: it read nearly every file of the workspace whole, hit the
  75% threshold, compacted (3 times: 105k→18k in 245 s, 98k→13k in 146 s, 100k→8k in 124 s), then read the same
  files again. The summaries were good (task, a 7-step plan, key facts), so the loss was after them: the carried
  todo list still said "reading in progress", the note ended with a bare "Continue from here." and CLAUDE.md says
  to read PLAN.md first.
- Fix: the compaction note now says to trust the summary, not re-read what it covers or redo finished steps
  (docs included), update a stale todo list and read only the lines about to change; the system prompt says to
  grep large files and read just those lines.
- Run 2 (with that fix): after its first compaction it went straight to editing, so the note works. But all three
  tasks ran into the 150-turn limit (6927 s, 455 requests, 26M prompt tokens at 98% cached, 7 compactions of
  78-152 s each). Task 1 left a sound fetch tool and domain rules with one wrong test it never saw fail; tasks 2
  and 3 changed nothing. Three causes:
  - `cargo test 2>&1 | Select-Object -Last 25` was refused headless: the `&` in `2>&1` split the line and the
    bare `1` matched no allow rule (20 refusals). Fixed in the splitter.
  - The model circled through the same five `Select-String` searches, identical arguments and output, for most
    of tasks 2 and 3. A call whose result is the same as the same call before now says so and asks for the next
    step (`repeats` in the stop line).
  - PowerShell 7 wraps `Select-String` matches in escape codes even into a pipe; shell output is now stripped
    of them and `NO_COLOR` is set.
- Run 3 (all fixes): **all three tasks done**, 202 requests, 5132 s (85 min), one compaction (99k -> 5k, 74 s),
  0 repeats, 8 refusals (none for test commands), 96-97% of prompt tokens cached, decode 16-20 tok/s.

  | Task | Requests | Wall | Result |
  |---|---|---|---|
  | fetch tool + `Fetch(domain)` rules | 44 | 1185 s | done; review found 2 bugs offline tests couldn't (requested the host, no TLS) |
  | TUI `/export` | 70 | 1781 s | done, with tests |
  | `summarize` / `system_prompt` tests | 88 | 2166 s | done, 11 tests |

  fmt, clippy and all 88 tests passed on its tree without help. PR 5 has its work unedited plus a review commit.
  This meets M3's "a long session on a real repo"; done headless with `kc run`, not by hand in the TUI.

## 2026-12-07 — M4 orchestration, cloud-only arm
- `kc eval --arm team -P openrouter-glm-5.3 --worker openrouter-qwen4-35b-a3b --max-spend 3`: **75/75, 1613 s,
  $0.35** (orchestrator $0.27, 72 requests, 98% cached; three subagents, 95 requests, 149k output tokens).
- All three subagents (implementation, tests, review) ran out of turns: the orchestrator gave them 40, 30 and 25.
  Their "reports" were their last half-sentence ("(no report)", "let me diagnose:"), so the orchestrator redid
  the finishing work itself; the score is mostly GLM's. Fix: a subagent that stops on a budget gets one more
  tool-free request for a handover (done, checked, left, next), and the orchestrator note says to leave
  `max_turns` alone unless a piece is small.
- Reruns, one fix each (GLM-5.3 orchestrator, Qwen4 workers, both OpenRouter, `--max-spend 3`):

  | Run | Fix in | Score | Wall | Spend | What the workers did |
  |---|---|---|---|---|---|
  | 1 | — | 75/75 | 1613 s | $0.35 | all three out of turns, half-sentence reports |
  | 2 | handover report | 0/75 | 630 s | $0.54 | 21k reasoning tokens then empty answers, taken as done; orchestrator out of turns |
  | 3 | empty turn is not the end | 74/75 | 1853 s | $0.24 | implementer still empty after two nudges; tests and review fine |
  | 4 | reasoning backstop at 1.5x budget | 75/75 | 837 s | $0.59 | both reported properly |

  OpenRouter's Qwen4 doesn't keep to `reasoning.max_tokens`: 16k ran to 21-29k and ended with no content. The
  stream is now cut at 1.5x the budget and re-asked with thinking off, as already done for backends with no cap.
  One run each, so the spread between runs is not known yet.

## 2026-12-08 — M4 local arms, slot parking, edge-case suite
- Local arms, first runs (server without `--slot-save-path`, so every handover re-prefilled):

  | Arm | Score | Edge | Wall | Spend |
  |---|---|---|---|---|
  | local-only (Qwen4 local orchestrator and workers) | 75/75 | 64/74 | 4217 s | $0 |
  | hybrid (GLM-5.3 orchestrator, Qwen4 local workers) | 73/75 | 66/74 | 6272 s | $0.16 |
  | cloud-only, run 4 (from above) | 75/75 | 72/74 | 837 s | $0.59 |

- Restarted llama-server with `--slot-save-path` (same command otherwise). Measured on 18.9k tokens: prefill
  98.6 s (192 tok/s; `-ncmoe 40` keeps experts on the CPU), save 0.55 s (435 MB file), restore 0.7 s, after
  which 18,875 of 18,879 tokens were cached. A handover that restores instead of re-prefilling saves about
  5 s per 1k tokens of history.
- Local-only rerun with parking: **69/75, edge 64/74, 5431 s**. Slot: 3 handovers, 2 saves (11.9 s), 1 restore
  (1.4 s). Prefill 495 s against 715 s before; decode 4710 s against 3411 s. The orchestrator delegated the
  whole job to one worker, which used its 80 turns; the orchestrator then debugged with 65 `python -c` calls of
  its own until it ran out too, leaving SUM over ranges broken. One run each, so the score and wall time
  differences are the trajectory, not parking. Parking worked, but with one worker there was one restore.
- The first parked attempt failed: D: was full and the first save failed, so parking switched off. Slot
  files run to 1-3 GB each; `target/slots` needs room.
- The worker's 3 GB save at the end was wasted: it had finished. Finished agents are now retired and their KV
  dropped (see decisions).
- Reviewed the local-only run's code by hand: sound design (no-recursion dependency walk, memoised, cycles
  through ranges caught), but `ROUND(1250,-2)` gives 1250, a 3,000-term formula raises `RecursionError` out of
  `get()`, and there are leftovers from its rewrites. None of it is caught by the 75 tests, so there is now a
  second hidden suite, `test_edge.py`, scored apart (decisions, 2026-12-08). Edge scores of the earlier runs:

  | Run | Main | Edge |
  |---|---|---|
  | kc staged, Qwen4 cloud | 75/75 | 72/74 |
  | kc staged, Qwen4 local (two runs) | 73, 74 | 73, 68 |
  | kc team, cloud-only (runs 1, 3, 4) | 75, 74, 75 | 70, 70, 72 |
  | Claude Code staged: GLM-5.3 / DeepSeek V4.1 Flash | 75 / 75 | 74 / 74 |
  | Claude Code staged: MiMo V2.6 Pro / Qwen4 cloud / Qwen4 local | 75 / 75 / — | 73 / 73 / 71 |

  The most common failures: a 3,000-term formula crashing (13 of 21 runs), complex numbers from `(-8)^(1/3)`,
  full reads of a 5,000-cell chain taking 40-160 s, and `="a1"=1` giving `#VALUE!`.
- Next: M4 PR and v0.0.5, then M5. The local orchestrator handing one worker the whole job is the M4 weakness
  to take into later work.

## 2026-12-08 — M5 MCP and Kairos
- MCP client (`kc-mcp`): stdio and streamable-HTTP servers from `.mcp.json` files; their tools join the agent,
  the TUI and subagents (`--mcp-config`, `--no-mcp`). Server pings are answered, pagination followed, `.cmd`
  shims run through `cmd /C` on Windows, a server's process tree is killed on drop.
- MCP server and task service (`kc-server`): `kc mcp` (stdio) and `kc serve` (HTTP + SSE + `/mcp`) with
  `start_task`, `task_status`, `task_events`, `answer_question`, `cancel_task`, `list_tasks`. Tests: a scripted
  model asking a permission and an `ask_user` question over HTTP; cancel over MCP; token auth; the real
  `kc mcp` binary end to end over stdio.
- Kairos (`shannon-prime-kairos` 5065b2d, 0.9.6): a `kairos-code` entry in `mcp_servers.json` pointing at
  `kc serve`'s `/mcp`, group `delegate`, risk `machine`, shipped `"enabled": false`; the bridge now skips such a
  server before connecting. Its gates pass (G-MCP-TRUST 66/66 with a new §12, G-OFFLEDGER 17/17, G-CLAIM,
  G-DOCS-TRUE, G-REAL-HER, G-DURABILITY, G-MEMORY-LIFECYCLE, G-MCP-SHADOW, G-MCP-POOL, h_mcp_server).
- Checked against a live `kc serve`: fastmcp 3.4.4's `Client` lists and calls the tools; Kairos's bridge mounts
  all six. End to end through the bridge with `-P openrouter-qwen4-35b-a3b`: write and run fizzbuzz.py, ask the
  user for a name, add it. Three permission questions and one `ask_user` came back as events and were answered;
  done in 5 turns, 8 s, $0.0006, file correct.
- Not done: the companion itself driving it from a Kairos chat. That needs the companion stack up (its model
  holds the GPU, so `kc serve` should use a cloud profile), the entry set to `"enabled": true`, and
  `SP_MCP_TOOLS=1`. The bridge path it would use is the one tested above.
- CI's Ubuntu job hung in `cargo test` for 50 minutes: MCP servers weren't started in a process group of
  their own, so `kill_tree` (which kills the group on Unix) missed them and dropping a client waited forever.
  Fixed (own group, plus a direct kill); the suite passes on Linux under WSL (117 tests). CI jobs now time
  out after 30 minutes.
- Next: M5 PR and v0.0.6, then M6.

## 2026-12-08 — M6 computer use (Windows)
- `kc-desktop`: `desktop_windows`, `desktop_tree`, `desktop_act` (invoke, select, toggle, expand, collapse,
  set_value, click, type, key, scroll, focus, close), `desktop_launch` (ShellExecute without error dialogs),
  `desktop_look` (screenshot + question to a vision profile). Built on the `uiautomation` crate; one worker
  thread owns the COM objects. Windows only; elsewhere `--desktop` warns and adds nothing, and the crate builds.
- Permissions per app: `Screen(app)` / `Desktop(app)`; browsers and terminals read-only unless named; mouse,
  keys and screenshots refused unless the window is in front. `kc run`, the TUI and `kc serve` take `--desktop`
  and `--vision PROFILE`; profiles can say `vision = true` (set for the OpenRouter Qwen4, MiMo and DeepSeek
  profiles, which take images per OpenRouter's model list).
- Providers: a message can carry images (OpenAI content parts, Anthropic base64 blocks). Refusals now show what
  was refused (`> desktop_launch: {"app":"ms-settings:colors"} refused (...)`).
- The scripted task (`crates/kc-cli/tests/desktop_task.rs`, `--ignored`): reset Calculator's theme to "Use
  system setting" and close it; `kc run --desktop -P openrouter-qwen4-35b-a3b --allow 'Desktop(calc*)'` opens
  Calculator and sets its App theme to Dark; the test reads the theme from the tree; then puts it back.
  - First runs: 1/1, then 2/3, then 4/5 twice. Failures: `invoke` on a radio button fell back to a mouse click
    that didn't land (now: invoke tries select, toggle and expand first, and every action reports the element's
    state after); a stale element id after a subtree read showed as a permission refusal (now resolved through
    the window); the model read "its app theme" as the Windows theme and tried ms-settings and a registry
    edit, all refused by the per-app rules (the prompt now says Calculator's own Settings).
  - After the fixes: **10/10**, 13.8 requests on average (12-16), 23.6 s (17-37 s), 5 refusals in all (launch
    attempts through URIs and the shell), no mouse clicks. Earlier rounds cost $0.0014-0.0035 each.
- `desktop_look` checked against a known screen: after typing 12+30= in Calculator it answered "42" and "dark
  gray" (right on both); 381 prompt tokens for a 418x675 window.
- Keys: `+` on its own and `ctrl++` work, symbol words (`plus`, `equals`) map to their keys, and an unknown key
  name gets a list of the valid ones instead of the parser's "Error Input Format".
- Not done: the local model hasn't run the task (llama-server is off); vision tokens aren't in the run totals.
- Released as 0.0.7. Next: M7 (Blender and Godot).

## 2026-12-08 — M7 Blender and Godot
- `kc-apps`: `blender_run` (bpy script, headless, factory settings), `blender_render` (a .blend's camera view
  to PNG), `godot_check` (parse every GDScript file), `godot_run` (headless at a fixed 60 fps; the main scene
  for N frames, or a SceneTree test script until it quits; errors and warnings parsed and folded),
  `godot_capture` (a rendered frame from the movie maker, window off-screen), `image_look`. Renders and frames
  take a `question` for the vision profile. `--apps` loads them (in `kc run`, the TUI and `kc serve`); the apps
  are found through `KC_BLENDER` / `KC_GODOT`, `PATH`, or `Program Files` (newest version). Rules: `Blender`,
  `Godot`. Installed for this: Godot 4.7.2 (SHA-512 checked) at `D:\Program Files\Godot`.
- The shell tool's process runner (timeout, process-tree kill) is now `kc_tools::run_captured`, shared with
  the app tools; `Vision::ask` moved into kc-desktop's portable part so the apps use it on any OS.
- Tool tests against the real apps, no model (`cargo test -p kc-apps -- --ignored`): a raising script comes
  back with its traceback and exit 3, a scene saves and renders (about 2 s at 320x180), a class_name script
  resolves after the automatic import, a runtime error repeated every frame shows once with a count, a parse
  error names its file and line, and a frame saves as PNG.
- Found on the way:
  - Blender writes a render whose output path is bare and relative (`scene.png`) under the drive root, not
    the working folder. An agent run left a `C:\scene.png` that way. A prelude now makes such paths
    absolute against the working folder.
  - Headless Godot ran 48 physics steps in 120 frames, so the agent's pickup test didn't fire; `--fixed-fps
    60` makes it one step a frame (and faster).
  - The default 300-frame cap cut off the agent's own test scripts; scripts now run until they quit.
- The one-prompt tasks (`crates/kc-cli/tests/apps_task.rs`, `--ignored`, `-P openrouter-qwen4-35b-a3b`,
  which also reads the images), each checked by the test itself:
  - Blender ("a grey ground plane, a red cube resting on it, a yellow sphere beside the cube, a light, and a
    camera"; the test reads the .blend's meshes, camera and material colours and the PNG): **5/5**. Four
    rounds took 3-4 requests and 14-22 s, about $0.001 each. One took 9 requests and 57 s; it lost its first
    render to the drive-root bug, before the fix. Every round asked the vision model about its render.
  - Godot ("a square moved with the arrow keys, coins to collect, a label with the score"; the test parses
    the scripts, runs the main scene for 300 frames with no errors allowed, and holds `ui_right` to see
    something move): before the frame-rate fix 1/1 in 38 requests; after it, at a 40-request cap 3/4 (the
    failure ran out of requests mid-edit, others used 19-40), at a 60-request cap **3/3**, 15-29 requests,
    47-215 s, $0.003-0.005. The agents wrote their own SceneTree tests and checked a frame with the vision
    model, which caught two real bugs (a coin spawned on the player; "You win!" showing before any coin
    spawned).
- `--apps` adds 6 tools and about 1150 tokens to the fixed prefix (1102 → 2251); with `--desktop` too, 2930.
- Linux: builds and the suite passes under WSL (Linux clippy runs in CI). The tools work wherever the apps
  run, but have only been run on Windows.
- Not done: a live socket into a running Blender or Godot editor (the plan's optional part); the local model
  hasn't run the tasks (llama-server is off); vision tokens still aren't in the run totals.
- Released as 0.0.8. Next: M8 (polish).

## 2026-12-08 — M8 polish
- Packaging: the six shipped profiles are compiled into `kc` (files on disk still win); `kc profiles` (and
  `--json`) shows each with its origin and whether its key resolves; `kc update` reads the repo's tags with
  `git ls-remote` (the repo is private, so it uses git's own credentials). `install.ps1` built and installed
  into a scratch prefix in 1m50s and the installed `kc` ran from there; `install.sh` did the same under WSL.
- `kc dashboard` / `eval/dashboard.html`: score and wall-time charts per arm with hover readouts, arm filter,
  summary tiles and the full table; checked in the browser with no console errors. `kc eval` rebuilds it.
- Docs: `docs/profiles.md` (where kc looks, every field, adding one) and `docs/api.md` (`kc serve` and
  `kc mcp`), checked against the code.
- Vision accounting: tools' vision calls now reach the run totals, spend cap and log. A Blender round's stop
  line showed `vision 2 requests (1307 in, 206 out)`, total $0.0013.
- Dogfood: three `kc run` sessions on this repo (`-P openrouter-qwen4-35b-a3b`), asked to add the vision
  totals and then `kc profiles --json`. What broke, and what changed:
  - Runs are exploration-heavy: runs 1 and 3 hit the 60-request cap, most of it reading; run 1 stopped
    mid-change. The code it did write was close (run 3's `--json` is merged, with one test rewritten).
  - `Shell(cargo *)` was written as a rule and didn't match: it now means `Shell(cargo:*)`.
  - `cargo test | Select-Object -Last 40` asked though cargo was allowed: output filters in a pipeline now
    pass with the rest of the command.
  - It replaced `docs/decisions.md` with a few paragraphs via `write` (restored from git): `write` now keeps a
    copy of a file it mostly drops and points at `edit`.
  - It summed vision usage cumulatively, counting requests twice; the fix drains the counter instead.
  - It wrote a test that sets an environment variable with `unsafe` while other tests read the environment;
    rewritten to use a temp key file.
  - It edited the eval CSV's columns, which other tools read (reverted), and left a scratch note in a crate
    (removed). Reviewing every diff is still needed.
  - On Windows, `kc` run from `target\debug` can't rebuild itself (the exe is locked): dogfood from an
    installed copy.
  - `eval::tests::scores_a_python_run` failed once under load and passed on reruns; watching it.
- Not done: the done-when (a fresh machine installs and passes `kc eval` with a local model from the README
  alone) isn't checked. llama-server is off on this machine, the README comes with 0.1, and the eval tasks
  live in a separate benchmark folder (test-project) that isn't in this repo.
- The OpenRouter profiles named a key file on this machine; they now read `~/.kairos-code/keys/openrouter.txt`
  (or `OPENROUTER_API_KEY`). One request through the new path: 0.9 s, $0.00001. `kc ask` now takes `-P`
  like the other commands.
- Released as 0.0.9. Next: 0.1.0 (READMEs, the fresh-machine check).

## 2026-12-08 — 0.1.0: README and the fresh-machine check
- `README.md` for this repo, and a section at the top of kairos-code-engine's README saying what the fork is
  for, its targets, its status and the upstream policy (kairos-code-engine#1).
- The benchmark is in `eval/bench` and built into `kc`, so `kc eval` no longer needs the benchmark folder on
  this machine.
- M8's done-when, checked as far as this machine allows: in WSL (Ubuntu 22.04) with an empty home, a `git
  clone` of the branch, `./install.sh`, then the README's steps. `kc profiles` said the key was missing, then
  found it from `OPENROUTER_API_KEY`; `kc ask` answered; `kc eval -P openrouter-qwen4-35b-a3b --arm single`
  scored **75/75 hidden, 72/74 edge** in 390 s, 35 requests, $0.03. Two fixes came out of it: `kc eval` ran
  `python`, which Ubuntu doesn't have (now `python3` off Windows), and `install.sh` copied from a Windows
  checkout had CRLF endings (`.gitattributes` now keeps `*.sh` LF).
- Not checked: the same with the local model (llama-server is off), and a fresh Windows machine (the Windows
  install script ran into a scratch prefix on this one in M8).
- Released as 0.1.0. Next: the engine track (E0).

## 2026-12-08 — Engine track E0: build and baseline
- kairos-code-engine builds on Windows: the math core (MinGW gcc 15.2), the CUDA kernels (CUDA 13.2, VS2019
  host compiler, sm_75), then `sp-daemon` with `wire_cuda_backend`. It only builds against the private
  core (`shannon-prime-kairos/core`): the public `shannon-prime-system` submodule lacks
  `sp_matmul_register_ext` and `sp_moe_register_ext`, which the CUDA code calls, and `qwen36_state_new`,
  `qwen36_step` and `sp_model_to_gemma4_moe`, which the daemon links (see decisions).
- `bench/bench.py` in the engine repo sends the llama.cpp bench's requests (warm-up, 128-token count, two
  256-token stories, a ~4k-token summarise) to llama-server or sp-daemon and reads each server's own
  timings; `bench/run-daemon.ps1` starts the daemon with an env file of engine settings.
- Gemma4-26B-A4B (Kairos's model, Q4_K_M `.sp-model`) with Kairos's engine settings (6 GB expert cache,
  batched prefill, fp16 KV), two runs: decode **35.8 / 37.4** and **36.3 / 39.8 tok/s**, 4k prefill
  **970 / 986 tok/s** (4371 tokens in 4.4-4.5 s), 9.97 GB VRAM. The engine's own record from 2026-10-20 was
  35.5 tok/s and 4204 tokens in 5.95 s.
- What carries over to Qwen4-35B-A3B:
  - expert streaming with a GPU expert cache (decayed-frequency eviction) and a CPU path for misses;
  - batched prefill, ring/fp16 KV, prefix and rolling snapshots;
  - the daemon and its tokenizer plumbing.
  
  The core already has a Qwen3.6 (qwen35moe) forward: Gated DeltaNet + gated full attention + MoE, the same
  30/10 layer split, top-1 exact against llama.cpp, with O(1)-state decode. But its serving lane is
  CPU-orchestrated with GPU GEMV hooks: about 6 tok/s, greedy only, prefill by stepping (0.16 s/token).
  The fast GPU decode path exists only for Gemma4.
- The daemon speaks its own `/v1/chat` (SSE text deltas), not the OpenAI API, and kc's `sp-daemon` backend
  is still a stub, so kc can't drive it yet (E2's server work).
- Next: E1. Load Qwen4's GGUF (trunk + PLE shards) through `sp_transcode`, find what Qwen4 adds over Qwen3.6
  (the sparse-attention layers, the PLE table), and match llama.cpp's logits on a fixed prompt set.

## 2026-12-08 — Engine track E1: Qwen4 forward pass
- `tools/qwen4` in kairos-code-engine ([PR #3](https://github.com/nihilistau/kairos-code-engine/pull/3)) is a
  from-scratch Rust implementation of `qwen4exp`. It covers hyper-connections (4 streams), 30 Gated DeltaNet
  layers, 10 gated attention layers with QSA selection, the 256-expert MoE with a shared expert, and the n-gram
  PLE block from the separate PLE GGUF. It has two forms: an f32 CPU reference, and a CUDA decoder (PTX via the
  driver API, experts paged into a VRAM LRU cache). Its BPE tokenizer matches `llama-tokenize` on 10 cases,
  covering code, CRLF, Unicode, emoji, control tokens and tool-call markup.
- Against llama.cpp b13024's CUDA build, 5 × 128 tokens of `bench/e1/text.txt`:

  | | mean KL | top-1 | PPL |
  |---|---|---|---|
  | CPU reference | 0.0280 | 90.8% | 4.972 |
  | CUDA decoder | 0.0274 | 92.7% | 4.929 |
  | llama.cpp's own CPU build | 0.0255 | 92.4% | 4.863 |

  The base PPL is 4.746. Per-tensor traces against `llama-eval-callback` show 1-10% drift that grows layer by
  layer with no structural break, which is activation precision. At 4k context (one chunk), QSA selection
  against dense attention gives PPL 5.210 vs 5.206 (llama.cpp 5.230), with KL 0.025 for both.
- GPU decode after an 11-token prompt, 256 tokens: 7.7 → **32.7 tok/s** (llama.cpp 37.3).
  - Warp-contiguous matvec loads: 12.8 → 21.8.
  - The IQ4_XS table moved out of `__constant__` memory (2.6× on the expert matvec) and the per-layer
    sync dropped: 23.6.
  - `--ram-experts`, which holds all 17.4 GB of experts in RAM, page-locked up to the driver's ~15 GB limit:
    32.7. The model is on a USB SSD and expert misses read through the mapping ran at 0.7-1.2 GB/s; from RAM
    it is 10 GB/s. Start-up is then 47 s.
  - Per token, 19.9 ms is GPU work and the rest is mostly ~1,240 kernel launches (about 9 µs each under
    WDDM) issued after each layer's routing sync. The hit rate is 92% with 2,084 VRAM slots.
- Next: E2. Remove the per-layer host sync: device-side expert lookup, with misses read straight from
  page-locked RAM. Then the token becomes a CUDA graph, and comes batched prefill, the OpenAI-compatible
  server and KV quant.

## 2026-12-08 — Engine E2, part 1: device-side expert cache, graphs, dp4a, the server

- The per-layer host sync is gone. With `--ram-experts` each expert is in a VRAM slot or in page-locked
  mapped RAM; `expert_lookup` (one 1024-thread block, LRU argmin) and `expert_swap` (victim to tmp,
  newcomer in, victim back out on a side stream) run on the GPU. Slots carved from 256 MiB chunks instead
  of one allocation each: 2,084 → 3,632 slots, hit rate 92% → 96.5%.
- Decode after an 11-token prompt, 256 tokens (tok/s): chunked slots 37.6 (synced path), device cache 35.3,
  + CUDA graph 37.4, side-stream write-back 36.7, dp4a 35.4. The step is now bound by `cuGraphLaunch`
  (about 4.8 ms of CPU for ~1,400 nodes) and a ~2.3 ms gap between tokens, not by GPU work.
- dp4a Q8_0 matvecs: ~300 GB/s against ~210, and closer to llama.cpp: KL 0.0274 → 0.0266 (5 × 128);
  one 2048-token chunk at 4k: KL 0.0203, PPL 5.2264 (llama.cpp 5.2295), top-1 93.0%.
- `qwen4 serve` (port 8090) speaks llama-server's dialect; the Rust chat-template render matches the
  Jinja on 4 cases. New built-in profile `qwen4-35b-engine`. `kc run -P qwen4-35b-engine` fixed the
  calc.py task in 4 requests: prompt 5,295 tokens (72% cached across requests, 91-95% on follow-ups),
  158 out, prefill 67 s, decode 9 s.
- Measured weak spots: prefill is token-at-a-time, ~22 tok/s (llama.cpp 359); decode falls to 17-19 tok/s
  at ~1.3k cells, because `attn_decode` walks the cells serially in 16 blocks.
- Next: batched prefill (GEMM, batched GDN, experts grouped), then split-K attention decode.

## 2026-12-08 — Engine E2, part 2: batched prefill

- Prefill runs in 256-token chunks inside super-chunks of up to 4096, layer by layer: int8 dp4a matrix
  kernels (8 tokens per pass), one kernel each for the GDN, conv and PLE recurrences, an online-softmax
  attention kernel, and QSA selection on the device (bisection on score bits). Experts are grouped on the
  CPU after the routing ids come down; missing ones are copied by the copy engine on a side stream while
  the attention half runs.
- A 2048-token prompt (seconds): token by token 68.9, batch 256 21.1, batch 512 17.9, + staging 15.3,
  + overlap 13.5-14, final with the arena 15.0 (137 tok/s; llama.cpp 359).
- Against llama.cpp: 5 × 128 KL 0.0257, PPL 4.856, top-1 92.7%; one 4096-token chunk KL 0.0228, PPL 5.266,
  top-1 93.2% (token-by-token decoder 0.0203, CPU reference 0.0248).
- The first version took its buffers from the expert cache and decode fell 30.2 → 24.4 tok/s; with the
  arena decode is 26.4 (91.0% hits, 3,553 slots) against 30.2 (93.3%, 3,602), and 16.2 against 17.4 after
  a 2k prompt. These baselines are lower than part 1's because the trunk now loads from D:, measured after
  a restart.
- Profile of the 2048-token prefill: dense Q8_0 products 5.6 s, expert products 4.2 s, attention 0.8 s.
- `qwen4 serve` now prefills through this path: a chat request ran at 26.8 tok/s prompt (38 tokens) and
  21.5 tok/s decode.
- Next: a tensor-core (mma) int8 GEMM for prefill, split-K attention decode, then device QSA in the
  decode graph.

## 2026-12-08 — Engine E2, part 3: prefill on the tensor cores

- Int8 `mma.sync` m8n8k16 kernels for the prefill products. On random Q8_0 weights at 256 tokens: about
  10 TOPS against 1.5 for dp4a, with results matching to 1e-6 relative.
- A 2048-token prompt, step by step (seconds): 15.0 at the start; tensor cores for Q8_0 10.1; for the
  experts (Q4_K, Q5_K, IQ4_XS) 7.8; staging ring 7.1; expert grouping on the GPU 6.9; parallel PLE reads
  6.2; positioned PLE reads 5.9. That is 347 tok/s, against llama.cpp's 359.
- Profiles found the idle time:
  - First, ~78 ms waits per layer for expert copies (12.4 GB at 6.1 GB/s per 2048 tokens). A ring lets
    the next layer's copies overlap the current one.
  - Then ~236 ms per chunk reading PLE rows: 4096 rows of 80 bytes, each a page fault on the 12.8 GB
    mapping, about 40 µs even when cached. Positioned reads fixed that.
  - What remains: 4.5 s of kernels (expert products 2.2 s, dense 0.8 s, attention 0.8 s).
- Against llama.cpp:
  - 5 × 128 tokens: KL 0.0222, top-1 94.0%.
  - One 4096-token chunk: KL 0.0208, PPL 5.2271 (llama.cpp 5.2295), top-1 93.1%.
  - Determinism: 19 of 20 repeated 4k runs gave results bit-identical to a prefill with no staging. The
    one outlier (PPL 5.2253) was an early ring build and did not recur; the same flakiness was seen
    before a restart in part 2.
- Decode after an 11-token prompt: 27.4 tok/s, up from 26.4. Each token's PLE rows are now cheaper.
- Through `qwen4 serve`, a 714-token prompt prefilled at 202 tok/s.
- Split decode attention (16 blocks per head, merged by online softmax) and QSA selection on the device,
  so the decode graph stays on past 2k cells. Decoder KL at 4k: 0.0200, against 0.0203 before.
  - After a 1500-token prompt: 24.5 → 28.7 tok/s.
  - On a chat prompt: 32.6 against 30.2 tok/s. Greedy outputs diverge after ten tokens (the summation
    order changed), so the miss counts differ too.
  - After a 2048-token prompt: 17.4 → 17.9 tok/s only.
- The assumption in part 1 was wrong. Long-context decode is slow because of expert-cache misses, not
  attention: 64 tokens after a 2048-token prompt spent 2.2 s of 3.7 s in `expert_swap` (82% hits, ~45
  misses per token) and 0.09 s in attention. A batched prefill also leaves the cache colder than a
  token-by-token one (82% against 86% hits at 2k; 92% against 96% at 1.5k), because the arena's slots
  are emptied.
- The cache is now warmed after a prefill: the experts chosen by the last 4 prompt tokens are brought in.
  Decode after 1500 tokens went 28.7 → 30.7 tok/s (hits 92.5% → 93.8%); after 2048, 17.9 → 18.6.
  Windows of 16 and 64 tokens raise decode to 33.4 and 36.3 but add 0.4 and 1.7 s to the prefill. With
  prefill plus 128 tokens counted, 4 and 16 tie, so 4 keeps the time to first token lowest.
- Next:
  - KV quantisation, which frees VRAM for cache slots (the 32k-cell KV is ~640 MB in f16);
  - then long context.

## 2026-12-08 — Engine E2, part 4: KV quantisation, long context, expert size classes

- `--kv q8|q4`: int8 or 4-bit values with an f16 scale per 32. One 4096-token chunk against llama.cpp:
  f16 KL 0.0208, q8 0.0210, q4 0.0336 (top-1 93.1, 93.1, 91.5%).
- Expert size classes, with slots and host spots per class:
  - 8k: 3553 → 4164 slots.
  - 32k f16: 3239 → 3861 slots.
  - 32k q8: 3374 → 4022 slots.
- Decode on the same 256 tokens (`--force`), after a short chat prompt, against llama.cpp's targets:
  - 32k f16: 32.0 → 34.4 tok/s.
  - 32k q8: 34.8 tok/s (target 37.3).
  - 128k q8: 32.3 tok/s (target 35.6). It did not start before.
  - 256k q4: 31.4 tok/s (target 34.3). It did not start before.
- The QSA indexer's raw keys are now a 2112-position ring; it is part of the saved server state.
- PLE reads go through 16 file handles: Windows serialises reads on a synchronous handle, so the
  parallel reads had been sequential. 4096 rows: ~150 ms → ~20 ms.
- Prefill:
  - 2048 tokens: 5.6 s.
  - 4096 tokens (llama.cpp's own KL tokens): 12.5–13.0 s, about 320 tok/s against 359. Attention is
    4.8 s of that, 0.8 s at 2k.
  - Tried one block per (KV head, token) serving all 8 query heads. It matched the old kernel to 1e-7
    but was slower (15.6 s), so it was dropped.
  - The next step is tensor-core attention over a tile of tokens.
- A 1e-7 rounding difference moved the KL against llama.cpp from 0.0222 to 0.0257 (5 × 128),
  presumably by tipping near-tied expert choices. KL differences under ~0.004 are noise.
- `--force` decodes a given token list. Before it, A/B decode numbers compared different text: greedy
  outputs diverge after a few tokens whenever the arithmetic changes.


## 2026-12-08 — Engine track E2 part 5: tensor-core prefill attention

- `attn_prefill_tc` is f16 `mma.sync` m16n8k8 over tiles of 16 cells, one block per (KV head, token),
  with 4 warps merged at the end. Scores are S^T = K Q^T, cells × 8 heads, so nothing is padded.
- Measured on a 4096-token prompt (the bench text repeated). The f32 kernel takes 11.2–11.7 s and
  the tensor-core kernel 9.1–9.5 s, about 440 tok/s against llama.cpp's 359. On llama.cpp's 4k KL
  chunk, the whole chunk drops from 24.7 to 22.7 s; that time includes scoring on the CPU.
- KL against llama.cpp at 4k, f32 → tensor cores:
  - f16 KV: 0.0208 → 0.0211.
  - q8 KV: 0.0210 → 0.0221.
  - q4 KV: 0.0336 → 0.0349.

  These are within routing noise. P and V are rounded to f16, as in llama.cpp's flash attention.
- Next in E2: the Anthropic `/v1/messages` endpoint, constrained (JSON-schema) output, slot
  save/restore, failing cleanly when VRAM runs out, and a benchmark against llama.cpp.

## 2026-12-08 — Engine track E2 part 6: server features, memory limits, benchmark

- **Anthropic Messages API:** `/v1/messages` (streaming or not) and `/v1/messages/count_tokens`. A request is
  translated onto the chat path (system, tool_use/tool_result, thinking with a budget, stop_sequences); the
  output comes back as thinking/text/tool_use blocks and Anthropic's stream events. Tested live with a tool
  round trip and with streaming plus thinking and a stop sequence.
- **Stop strings** on both endpoints.
- **Fix:** a second request after a decode crashed the engine thread (`cuStreamWaitEvent` on an event
  last recorded inside the decode graph's capture, in the post-prefill expert warming). The KL and bench
  runs never decode before a prefill, so they missed it.
- **JSON-schema output:** `response_format`, llama-server's `json_schema` and Anthropic's `output_format`.
  Each sampled token is checked against a schema prefix checker. When the check fails, the token is drawn
  again from the masked logits. Decode under a schema ran 20–33 tok/s, against 28.7 unconstrained. Two
  problems seen live and fixed:
  - the model padded with tabs and blank lines, so whitespace is limited;
  - a masked re-draw split a UTF-8 character, so strings must be whole UTF-8.
- **Slot save/restore:** `/slots/0?action=save|restore|erase` with `--slot-save-path`. After a restart,
  a 723-token conversation restored in 0.12 s (86 MB), and its next turn ran 5 prompt tokens instead of
  728 (0.66 s against 2.8 s), with the same greedy output.
- **VRAM overflow:** a context that does not fit now stops with an error before allocating it. The error
  gives the sizes, the largest context that fits (about 300k tokens with f16 KV on 12 GB) and the `--kv`
  setting that helps. Before, it was a `cuMemAlloc` panic. A page-lock failure is an error too. No
  silent spill to system memory was seen: WDDM allocations fail.
- **Against llama.cpp**, with its bench workloads (`bench/bench.py`):

  | Context, KV | Decode, warm | First request | Prefill 4k |
  |---|---|---|---|
  | 32k, q8 | 39.2 tok/s (target 37.3) | 36.4 (33.6) | 368 tok/s (359) |
  | 128k, q8 | 34.2 (35.6) | 33.2 (31.5) | 353 (296) |
  | 256k, q4 | 32.3 (34.3) | 29.9 (29.3) | 355 (306) |

  Seven of nine targets are beaten. The two that are not, warm decode at 128k and 256k, are bound by
  expert-cache misses.
- E2 is done. Next is E3 (build profiles, PLE I/O modes, auto-tune). Then E4: the long-context decode gap,
  starting with the expert-cache policy (frequency-aware eviction, prefetch from the router logits).

## 2026-12-08 — Engine track E3: run profiles, tune, PLE read modes

- `qwen4 tune` writes `<trunk>.profile.json`, with presets compact (32k), balanced (128k, the default)
  and ultra (256k). Each preset is built to choose its KV type and expert placement, and the PLE modes
  are timed end to end. On this machine, in 2 minutes:

  | preset | KV | expert slots | decode on random tokens |
  |---|---|---|---|
  | compact | q8 | 4021 | 43.5 tok/s |
  | balanced | q8 | 3361 | 27.3 |
  | ultra | q8 | 2466 | 24.4 |

  Every preset page-locks the experts in RAM and uses PLE read. Random tokens are the hard case for
  both caches, so these numbers sit below the bench text's.
- `serve`/`--gpu` take `--profile [--preset]`, and flags override it (`--no-ram-experts` is new).
  Tested: the default, a preset switch, flag overrides, and an unknown preset (a clean error).
- `--ple-mode read|direct|mmap|ram` and `--bench-ple`. End to end on the Optane:
  - prefill at 4096 tokens: read 9.0–9.3 s, mmap 9.2–9.6 s, direct 10.3–10.7 s, ram 9.1 s;
  - decode: read 24.7 tok/s, mmap 24.2, direct 24.4, ram 23.3.

  Read stays the default.
- The CUDA context is destroyed with the model, so tune can build several models in one process.
- Deferred, with reasons:
  - **Per-tensor quant choices at build time.** These need a GGUF requantiser; the engine reads the
    file as published.
  - **PLE prefetch.** PLE reads are about 0.3 s of a 9 s prefill at 4k, and decode cannot know the
    next token's rows before sampling. Overlapping them with layer 0 would save at most ~2%, so it waits
    for E4's profiling.
- Next is E4: close the long-context decode gap (128k: 34.2 against 35.6 tok/s; 256k: 32.3 against
  34.3). It is bound by expert-cache misses, so the cache policy comes first: frequency-aware eviction,
  and prefetch from the router logits.

## 2026-12-08 — Engine track E4, part 1: the KV cache lends its tail to the expert cache

- Measured first: forcing the expert-slot count at 32k shows decode follows slots (4022 slots 24.7
  tok/s, 3686 23.2, 3600 23.1, 3362 22.2 on the forced test). The long-context gap was the VRAM the
  KV cache reserves, not attention.
- KV cells past the first 4096 of each attention layer's K and V buffers are now expert slots until
  the context reaches them: 140 more at 32k q8, 620 at 128k q8, 680 at 256k q4. Rows are taken back
  before a prefill, decode step or slot restore writes into them; a new conversation lends rows back
  once they start more than 16384 cells past what it keeps.
- Greedy output is unchanged: identical tokens with and without lending for 256 decoded tokens, for a
  96-token decode that reclaims a row mid-way, and for a 28k / short / 14k / 28k request sequence on the
  server (except the first request, see below).
- llama.cpp bench, first run on a fresh server (llama.cpp in brackets):

  | Context, KV | Decode, warm | First request | Prefill 4k |
  |---|---|---|---|
  | 32k, q8 | 38.7 (37.3) | 36.1 (33.6) | 362 (359) |
  | 128k, q8 | 35.4 (35.6), was 34.2 | 34.5 (31.5) | 361 (296) |
  | 256k, q4 | 36.3 (34.3), was 32.3 | 33.3 (29.3) | 364 (306) |

  Runs vary by about ±1.5 tok/s. Four fresh 128k servers gave 35.4, 36.9, 36.5 and 35.7 warm (mean
  36.1 against llama.cpp's single 35.6) and a mean of 34.6 on the first request. 128k is ahead on
  average, but within the noise.
- Tried and dropped:
  - LFU with dynamic aging in place of LRU: 19.7 misses per token against 16.2 (4k prompt, 512
    tokens, 128k q8);
  - a 256 MiB VRAM margin instead of 512: 148 more slots, no speedup clear of the noise, and at 128
    MiB decode got slower (WDDM pressure, likely).
- Found while testing: **batched prefill with tensor-core attention is not deterministic.** The same
  4096-token prompt gives top probability 0.857–0.875 across runs; with `QWEN4_NO_TC_ATTN` it is 0.825
  every time. Mean KL against llama.cpp at 4k: 0.0209–0.0211 against 0.0208, so quality barely moves.
  At 2000 tokens it goes away when the next layer's expert prefetch can't overlap a layer's MoE, or when
  the staging copies are synchronous. At 4096 tokens those changes are not enough. The expert pointers,
  ring positions and buffer ranges were checked and don't overlap, so the cause is still open. Known
  issue in the engine README.
- Next in E4: find the prefill race, then `kc eval` against llama-server. Expert prefetch from the
  router logits is the remaining decode idea; at 128k about 12 misses per token remain.

## 2026-12-09 — Engine track E4 done: `kc eval` against the engine; E5: the engine is the default

- `kc eval`, staged arm, engine at 128k q8 with KV lending (`qwen4-35b-engine`):
  - First run: **71/75** in 5995 s. All four steps hit the turn limit, with 91 repeated tool calls;
    late in step 4, one identical `python -c` call ran 73 times at ~90k tokens of history.
    llama-server's runs since repeat logging was added had none.
  - A recall check at 79k tokens found long-range attention sound. A fact at the start of the prompt
    came back correctly with lending, without it (`QWEN4_NO_LEND`), with f32 attention, and with the
    fix below. A 400-token greedy reply matched exactly between the fixed build and the run without
    lending; the unfixed build with lending went its own way.
  - The prefill-determinism session (engine PR #12) found the cause of the run-to-run variation:
    `movmatrix.trans` in `attn_prefill_tc` gave wrong values on the RTX 2060. In each launch, one V
    value of one tile was wrong (7–50 outputs per launch, off by up to 2.8×), not rounding noise, and a
    90k prefill has many launches. A two-shuffle transpose fixes it at no cost (4k prefill 9.9 s either
    way). A rarer variation, from host-to-device copies during compute, remains:
    `QWEN4_SERIAL_STAGING=1` removes it at about 14% of prefill speed, so it is off by default.
  - Rerun with the fix: **74/75** (edge cases 72/74), 1 repeated call, 5168 s.

  | Run | Score | Edge | Wall | Requests | Generated | Decode | Uncached prompt |
  |---|---|---|---|---|---|---|---|
  | llama-server 128k (12-07 05:18) | 73/75 | 73/74 | 4519 s | 59 | 82k | 19.0 tok/s | 18k in 168 s |
  | llama-server 128k (12-07 15:39) | 74/75 | 68/74 | 3958 s | 108 | 64k | 19.1 tok/s | 61k in 554 s |
  | engine, before the fix | 71/75 | 66/74 | 5995 s | 241 | 100k | 20.4 tok/s | 196k in 1012 s |
  | engine, with the fix | 74/75 | 72/74 | 5168 s | 133 | 90k | 20.8 tok/s | 179k in 795 s |

  The engine is faster per token in decode and in prefill. Wall time is longer because this run
  generated more and prefilled more uncached tokens (one compaction, then re-reads). Those are the
  model's own choices at temperature 0.6, which vary from run to run as much as the llama-server rows
  do.
- E5: `qwen4-35b-engine` is now the default profile (`profile::DEFAULT`, used by every command and by
  `kc profiles`), at 128k context. `qwen4-35b-local` (llama-server) is the fallback. README and
  `docs/profiles.md` updated.
- Porting upstream: of this track's work, KV-tail lending is the piece that fits kairos-engine (its
  Gemma global layers keep long KV caches, and it has an expert arena). The transpose fix applies only
  if its prefill uses `movmatrix`. Both go through the private shannon-prime-kairos repo, whose
  exports overwrite kairos-engine, so that is the owner's call and has not been started.
- Next: the engine track is done. Remaining ideas: expert prefetch from the router logits (about 12
  misses per token at 128k), and the copy-during-compute variation if it shows up anywhere that
  matters.

## 2026-12-09 — 0.2.0 tagged; team arm on the engine; T1: workers know their budget

- Released 0.2.0 (tag `v0.2.0` on main): the engine is the default local profile.
- Team arm on the engine (orchestrator and workers both `qwen4-35b-engine`, subagents parked in engine
  slot files): **70/75** (edge cases 64/74) in **15854 s**.

  | Run | Score | Edge | Wall | Requests | Generated | Prefill | Decode |
  |---|---|---|---|---|---|---|---|
  | llama-server team (12-07 22:14) | 75/75 | 64/74 | 4217 s | 148 | 71k | 715 s | 3411 s |
  | llama-server team (12-08 01:21) | 69/75 | 64/74 | 5431 s | 161 | 92k | 495 s | 4710 s |
  | engine team (12-09 16:44) | 70/75 | 64/74 | 15854 s | 563 | 215k | 2905 s | 11530 s |

  Six of the seven workers ran to their 80-turn cap and the orchestrator to its 60. Their late turns were
  real work, just not asked for: more edge-case scratch scripts, more tests. The 5 failures: `#NAME?`,
  `#REF!` for `=AAA1`, a cycle's dependents, `1e+20` formatting and the 2 s big-sum timing.
- Parking is not the cause. 375 handovers: 370 saves in 244 s and 367 restores in 168 s (about 0.5 s
  each, 209 MB for an 11k-token slot), 3% of the run. A round-trip check on the engine (prompt A, save,
  a longer prompt B, restore, continue A for 300 greedy tokens; serial staging on) gave a continuation
  identical to never parking, and so did parking twice with B growing in between. Sampling settings are
  the same as llama-server's.
- T1 (`milestones/T-team.md`): a subagent's note now says how many turns it has and that it stops once the
  brief's check passes. At three quarters of its turns (`TEAM_NUDGE_AT`) it gets one note with the turns
  left; the orchestrator of a team gets the same. Solo runs don't, so the staged arm stays comparable.
- Next: rerun the team arm on the engine with T1 and compare requests, wall time and score.

## 2026-12-09 — T1 measured; T2: circles of calls

- Team arm on the engine with T1: **74/75** (edge cases 70/74) in **5445 s**, 222 requests, 87k generated
  (prefill 924 s, decode 4450 s). Against the 12-09 16:44 run: score up from 70, wall time down 66%, requests
  down 61%. That is in the llama-server team range (69–75/75, 4217–5431 s, 148–161 requests). The
  orchestrator used two workers this time instead of seven, so part of the gain is its own choice.
- Both workers still ran to 80 turns and the orchestrator to 60. Worker w1's last 30 turns were an exact
  8-call circle repeating with identical output lengths. The engine's sampler is not the cause: it seeds from
  the clock per request and applies llama.cpp's order (top-k, top-p, min-p, then temperature). The model was
  low-entropy in that spot, and nothing in the history said so: the edits changed the reads, so the
  repeated-call note stayed quiet.
- T2: a circle of 2–12 calls that repeats, same arguments in the same order, now gets a note on its last
  result. Applies to solo runs too, like the repeated-call note.
- Next: rerun the team arm with T2.

## 2026-12-10 — T2 run; the scorer counts a hung run

- Team arm on the engine with T1 and T2: **21/75** (edge cases 26/74) in 7758 s, 142 requests. The
  orchestrator delegated to one worker and then did most of the evaluator itself, running out of its 60
  turns mid-fix. The code it left hangs on one of the hidden tests: pytest got through 59 of 75 (21
  passed, 38 failed) before the 600 s kill. The circle note fired once (in the worker), the budget note
  once each.
- The scorer read only pytest's summary line, so the hung run first scored 0/75. It now writes a note to
  `_score.txt` when it kills the tests and falls back to the progress marks (`.`, `F`, `E`) printed so
  far; `results.csv` has the corrected 21.
- Three engine team runs: 70/75 (no T1), 74/75 (T1), 21/75 (T1+T2). Two llama-server team runs: 75 and
  69. A single team run says little: the orchestrator's choices (seven workers, two, one and doing the
  work itself) swing the result more than anything measured here. T1 and T2 stay in as harness hygiene,
  with tests, but there is no measured gain to claim for them yet.
- Next: the team arm needs several runs per change to say anything. Before spending GPU hours on that,
  look at the orchestrator's choices: when it codes itself instead of delegating, it runs out of turns.

## 2026-12-10 — The Kairos room (desktop app prototype)

- `ui/`: the Kairos room, the first prototype of the desktop app from `docs/IDEAS.md`. Seven live panels
  on the walls of a WebGL2 room: Shannon, her chat, her world, plans, Kairos Code tasks, agents and
  mailboxes, and the GPU. Moved from the Kairos-World prototype; its layout and panels are unchanged.
- `kc serve` hosts it at `/room/` (`--ui`, else `ui/dist`) and adds `/v1/desk/{plans,mail,gpu}`
  (`kc-server/src/desk.rs`, ported from the prototype's Python) and a `/kairos/…` pass-through to the
  Kairos gateway (`--kairos`). Tasks come straight from `/tasks`. With `--token`, a `kc_token` cookie
  works like the bearer header, so the room's pictures load.
- Checked: `cargo test` (4 desk unit tests, 2 room integration tests with a stand-in Kairos gateway),
  and the room in headless Chrome 158 against this repo with a stand-in gateway (CSS 3D mode): the panels filled with live data.
- Next: diffs, terminals and screenshots as panels, a flat layout, and a desktop shell.

## 2026-12-10 — The room: arrange the walls, no World panel

- The World panel is gone (Knack: not needed for now). Six panels hang in seven spots: three on the back
  wall, two on each side wall.
- Arrange (A): click a panel, then another panel to swap them or an empty spot (shown only while
  arranging) to move it there, or pick a spot from the list, including "Off the walls". Saved in the
  browser (`kc-room-layout`). Panels take the size of their spot. `room3d.js` now moves, resizes and hides
  panels in place (`refresh()`), so the WebGL context lives on.
- `docs/img/kairos-room.gif` for the README: recorded in headless Chrome 158 (SwiftShader, HTML-in-Canvas)
  against this repo, with a sample team mailbox, a stand-in `nvidia-smi` and three sample tasks.
- Checked in headless Chrome, both render modes: swapping by clicks, moving to an empty spot, hiding, and the
  layout surviving a reload.

## 2026-12-10 — `kc room`: the room as a desktop window; eval teams on the Agents wall

- `kc room` (crate `kc-room`): the room in its own WebView2 window on Windows, a browser tab elsewhere.
  It takes `kc serve`'s flags and serves the room until the window closes. If something already listens on
  `--listen`, it uses that `kc serve`. The webview keeps its data (the saved layout) in
  `<KC_HOME>/room-webview`.
- `install.ps1` builds the room into `<Prefix>\bin\ui` when Node is there, and adds a "Kairos" Start
  menu shortcut for `kc room`.
- The Agents panel now also lists `kc eval` team mailboxes (`<temp>/kc-eval-*-team`, project "eval"). Until
  now it only saw session teams, so the T3 team runs never showed.
- Checked: `cargo test`, clippy (Linux, and `kc-room` against x86_64-pc-windows-msvc; the full Windows
  build runs in CI). On Beast (Windows, RTX 2060): `kc room` opened a native "Kairos" window with the 3D
  room in HTML-in-Canvas mode, every panel live (GPU at 97% busy, 11.5 GB VRAM), and the Agents wall
  listing six `kc eval` teams.

## 2026-12-10 — M9 skills, memory, notes (in progress)

- All of M0–M8 and the engine track are done, and T3's code is in; T3 has two of its three team runs (75/75,
  75/75, 12-10 03:16 and 05:01). The third, 12-10 09:23, was killed from outside after 88 minutes (the kc and
  engine logs stop together with no error, while the session that started them ended); it is being rerun.
- M9 (`milestones/M9-skills-memory.md`), the first `docs/IDEAS.md` item: `kc_core::knowledge`. Skills in the
  Claude Code layout from `.kc/skills/`, `.claude/skills/`, `~/.kairos-code/skills/` and `KC_SKILLS_DIRS`,
  listed one line each in the system prompt and loaded with the `skill` tool. Memory in `.kc/memory/` and
  `~/.kairos-code/memory/` (`KC_MEMORY_DIR`), each `MEMORY.md` in the prompt, a `memory` tool to list, read,
  write, append and search. The notebook `.kc/notes.md` with the `notes` tool, `kc notes` and `/note`.
  `kc skills`, `kc memory`, `/skills`, `/memory`; `--no-knowledge` on `kc run`. Team subagents get the same.
  `kc eval` leaves it out.
- Fixed prefix in an empty project: 792 tokens without knowledge, 1090 with (the `memory` and `notes`
  schemas), 1182 with one skill.
- Checked: 9 unit tests in `knowledge.rs` and a loop test (skill loaded, memory and notes written in plan
  mode, a project write refused); fmt, clippy, the whole suite.
- Next: the live check on the engine (remember a fact, use it in a fresh session, follow a skill).


## 2026-12-11 — The room becomes a working app

- Knack: the desktop app was only status; the agents and mail were a static screen. It should be live,
  clickable, show messages passing and the code window's ongoing work, and have a standard layout beside 3D.
- Server (`kc-server`): `/v1/desk/sessions` (projects and their sessions), `/v1/desk/sessions/{project}/{id}`
  (a session as conversation items), `/v1/desk/teams/{team}/agents/{agent}` (an agent's run log as the same
  items), `active` on teams and agents (files written in the last 20 s), `POST /tasks/{id}/tell`.
- UI: a shared store and panel registry; `Room.jsx` (3D) and `Workspace.jsx` (standard layout: sidebar,
  columns, drag to move, dividers to resize, fold, fill, close, add, several code windows); a live thread view
  (tool calls pair with their results, runs of calls fold, questions answered in place, "n new" when scrolled
  up); the agent graph with pulses; Sessions and Activity panels; top bar pills, notifications with pop-ups,
  settings. `ui/demo/demo.py` is a stand-in model and a team that keeps talking, for working on the room.
- Checked: `cargo test` (new tests for sessions, transcripts, agent logs, tell), clippy, `node --test
  ui/src/layout.test.js` (layout moves and resizes, event folding). Driven in headless Chrome 158 against
  `kc serve` and the demo: both views render (the room in HTML-in-Canvas mode), a permission prompt answered
  from the thread let the task finish, a follow-up started a task, a session opened in a second code window,
  a panel dragged to another column, a column resized, view switched with V and back with the layout kept.
- Not yet: resuming a finished session from the GUI; streaming a reply token by token (text arrives per turn).
- README pictures redone: `docs/img/kairos-room.gif` (the camera walks to the code window, the agents and the
  sessions list, then switches to the layout view) and four stills. Recorded in headless Chrome 158 against
  `ui/demo/demo.py`, which now also stands in for Kairos (profile, room, portrait, chat) and writes a stand-in
  `nvidia-smi`. The GIF steps the room's clock one frame per screenshot, so the camera is smooth under
  software rendering. The top bar no longer wraps in a narrow window.


## 2026-12-10 — M10 other harnesses as workers (in progress)

- M9 merged (PR 27). Its live check on the engine waits for the GPU (the T3 team run).
- M10 (`milestones/M10-other-harnesses.md`): `kc_config::harness` (TOML files: command with `{brief}` /
  `{brief_file}` or stdin, text or JSON output with dotted field paths; built in `claude-code`, `codex`,
  `opencode`, `pi`; `.kc/harnesses/` and `~/.kairos-code/harnesses/` first) and `kc_core::harness` (one process
  per brief in the project folder, process-tree kill on cancel or the wall limit, `.cmd` shims through `cmd`
  on Windows). `--worker harness:<name>` / `--reviewer harness:<name>`; a bare name that is no profile but a
  harness works too. External workers can't ask questions; `tell` and `reply` say so. Cost counts toward
  `--max-spend`. `kc harnesses` lists them and whether each is installed.
- The `pi` and `codex` files follow their docs (pi 1.9 `--print`, piped stdin prepended; `codex exec -`); the
  `opencode` one is unverified (its docs host isn't reachable from the build machine).
- Checked: 3 tests in `kc_config::harness`, 3 in `kc_core::harness` (JSON fields, failures with stderr, a
  stand-in process with stdin and file briefs, a missing program, cancelling a `sleep 30`), and a team test
  with a stand-in harness worker (`delegate` in the background, `tell` refused, `wait` gets the report, cost
  in the spend); fmt, clippy, the whole suite.
- Next: the live check, a local orchestrator with `--worker harness:claude-code` on a small task on Beast.

## 2026-12-11 — T3's third run killed again; parking that turns off now says so

- The rerun of T3's third team run (12-11 03:47) was killed at 13:10, 9 h 23 m in, when the Claude desktop
  app updated itself (System log: its service stopped, package installed 13:12): every process started from a
  Claude Code session died with it, detached or not. The 12-10 09:23 run's silent death was most likely the
  same. Scored as it stood: 69/75 hidden, 61/74 edge, 264 requests, 4 workers; not in `results.csv`.
- It was slow because the launch skipped creating `D:/Files/kc-slots`: the engine's first slot save failed,
  parking turned itself off without a word, and with two workers delegated at once every handover
  re-prefilled (253 of 264 requests at 0% cache, late turns 2–4 minutes each). The orchestrator made no edits
  outside `.kc/` (one write to `PLAN.md` refused), so T3's rule held.
- Fix: when a slot save fails and parking turns off, the agent that next takes the slot gets a warning with
  the server's error (shown and logged once). Test: `parking_turns_off_when_the_server_cannot_save`.
- Next: rerun T3's third run with the slot folder in place and the app's auto-update held off.

## 2026-12-11 — M9 live check on the engine (done when: met)

- On Beast, branch build, `qwen4-35b-engine` at 128k q8, scratch project with a package `mathx` and one wrong
  test, headless `kc run --mode accept-edits --allow "Shell(python:*)" --no-session`:
  1. Told "tests must be run with `python -m pytest -p no:cacheprovider -q`; remember it": wrote
     `.kc/memory/testing.md` and a `MEMORY.md` line pointing to it (3 requests, 21 s).
  2. Fresh session, "Run the tests and fix any failure.": its first command was the remembered one,
     unprompted; fixed the test, 2 passed (7 requests, 41 s, 83% cache).
  3. With a `changelog` skill in `.kc/skills/`, "Add a function `double(x)` with a test": added both, ran the
     tests, then loaded the skill on its own and added a line to `CHANGELOG.md` (12 requests, 97 s). The line
     was dated 2025-07-14: the model doesn't know the date. The skill tool's result now gives today's date.
- Fixed prefix: 800 tokens with `--no-knowledge`, 1098 with knowledge in an empty project, 1149 with memory,
  1251 with the skill.
- M10 on Beast: `kc harnesses` found `claude.EXE`, `codex.EXE` and `pi`; opencode isn't installed. `pi` resolved
  to the extensionless script beside `pi.cmd`, which Windows can't start: lookup now tries `PATHEXT` first.
  The Claude Code worker run waits for its login on Beast.

## 2026-12-11 — T3 done: three team runs with the orchestrator kept to `.kc/`

- Third run (12-11 15:04, slot folder in place): **74/75** (edge cases 69/74), ended `Done`. The one failure is
  `test_name_errors` (an IndexError). The orchestrator made no edits outside `.kc/`; a write to `PLAN.md` and an
  edit to `sheet/evaluator.py` were refused, and it kept its plan in `.kc/`.

  | Run | Score | Edge | Wall | Requests | Generated | Orchestrator's own code edits |
  |---|---|---|---|---|---|---|
  | engine team, no T1 (12-09 16:44) | 70/75 | 64/74 | 15854 s | 563 | 215k | 0 |
  | T1 (12-09 21:37) | 74/75 | 70/74 | 5445 s | 222 | 87k | 23 |
  | T1+T2 (12-09 23:13) | 21/75 | 26/74 | 7758 s | 142 | 125k | 27 |
  | T3 (12-10 03:16) | 75/75 | 73/74 | 6271 s | 230 | 99k | 0 |
  | T3 (12-10 05:01) | 75/75 | 68/74 | 15652 s | 499 | 233k | 0 |
  | T3 (12-11 15:04) | 74/75 | 69/74 | 34210 s | 679 | 531k | 0 |

- The score is steady now (75, 75, 74 against 70, 74, 21): T3's done-when is met. The cost is not: wall time
  ranges from 1.7 to 9.5 hours. In the long run ten subagents were used and six of them (w2–w7) ran to their
  80-turn cap one after another; 97% of prompt tokens were cached (prefill 4539 s) and parking worked (10
  saves, 10 restores, about 0.4 s each), so the time is decode: 28592 s for 531k tokens.
- Next for the team track: workers that run to the cap. The orchestrator sends a failing piece to a fresh
  80-turn worker each time; a smaller default budget for fix-up briefs, or a handover that the next worker
  starts from, would cut the long runs.

## 2026-12-12 — M10 live check: a Claude Code worker (done when: met)

- On Beast, `kc run -P qwen4-35b-engine --worker harness:claude-code --max-spend 2 --mode accept-edits
  --allow "Shell(python:*)"` in a scratch project with one failing test, started from inside a Claude Code
  session (its `CLAUDE_*` variables set): the local orchestrator (12 requests) planned, delegated once and ran
  the tests itself; the Claude Code worker fixed `shapes.py` and reported in 19.6 s, 6 turns, $0.33 of the $2
  cap. 2 tests passed. 98 s in all. The brief and report are in the team's `mail.jsonl`.
- Before `env_remove`, the same setup failed with "Not logged in": `claude` took the parent session's
  variables over its own login.
- Not exercised: the `.cmd` path (Claude Code on Beast is a native `claude.exe`), and the `pi`, `codex` and
  `opencode` files against the real programs.
- Next: the team track's long runs (workers that run to their turn cap); the remaining `docs/IDEAS.md` items
  (planner, phone control).

## 2026-12-12 — Where T3's 9.5 hours went; T4

- From the 12-11 15:04 run's logs: no delegate passed `max_turns` (all ten subagents had 80 turns; six used
  them all). The orchestrator's plan asked for a fully iterative evaluator; w2 built a stack machine that
  evaluated nothing (5209 s), w3 traced it without editing source (6480 s, 8 circle notes, 23 repeats), and
  w4–w7 repaired one push-order bug through 131 edits (9784 s). About 21.5k of the 34.2k seconds went on that
  one design. No test suite existed until w9; workers judged by reading a smoke script's output. The reviewer
  took 8946 s on a suite that passed before and after, and edited `evaluator.py` three times.
- The fast run (12-10 03:16, 6271 s) had three agents: w1 built everything with its own tests and ordinary
  recursion per cell, a reviewer, and one fix-up worker.
- T4 (`milestones/T-team.md`): subagents stopped as stalled at 8 points of repeated work, with a last report;
  `wait` tells the orchestrator how to hand an unfinished piece on, and after two in a row to change the
  approach; reviewers get 30 turns and write only under `.kc/`; the orchestrator's note asks for tests from
  whoever builds a piece. Test: `stalled_workers_are_stopped_and_reviewers_do_not_write`.
- Next: team runs with T4. Behaviour (requests, who stalls, score) can be checked on OpenRouter's
  qwen4-35b-a3b with the GPU idle, then one run on the engine for wall time.

## 2026-12-12 — T4 on OpenRouter: three team runs, no clear win

Three `kc eval --arm team` runs on `openrouter-qwen4-35b-a3b` (orchestrator and workers), T4 build, $0.47 in
all. The baseline had `--stall-after 0 --reviewer-turns 80`; it still had T4's `wait` notes and orchestrator
note, which no flag turns off.

| run | hidden | edge | wall s | requests | generated | agents | hit a turn cap | cost |
|---|---|---|---|---|---|---|---|---|
| base (0142) | 74/75 | 69/74 | 3009 | 298 | 201,584 | 7 + reviewer | 4 | $0.2049 |
| T4 (0143) | 74/75 | 65/74 | 1127 | 232 | 83,831 | 5 | 3 | $0.0716 |
| T4 (0144) | 69/75 | 65/74 | 9313 | 253 | 144,523 | 7 + reviewer | 4 | $0.1953 |

- The stall stop fired in no run. Every early end was a turn cap. Three runs spread from 19 minutes to 2.6
  hours cannot separate T4 from run-to-run variation, so T4 is not shown to cut wall time.
- What did change against the 12-11 engine run: the orchestrator passed `max_turns` on most delegates (base 6
  of 8), and after the "in a row" note the baseline's orchestrator had a worker replace an over-complicated
  evaluator with a simple one. In 0144 it only narrowed the brief. Reviewers took 23, 0 and 5 turns.
- 0144's time went on w5 (4231 s of 9313): it ran one timing command (SUM over 9,999 cells) three times, killed
  at 300 s, 600 s and 600 s, after measuring that SUM was quadratic. The repeat check missed it because
  `timeout_s` and the "killed after" text differed. Fixed after these runs: a command killed at its timeout
  twice is not run again (test `a_command_that_timed_out_twice_is_not_run_a_third_time`). Not yet run on a
  real model.
- 0144's six hidden failures: `1000.0` for `1000`, a `#NAME?` case, three `#REF!` cases (A0, A10000, AAA1) and
  `1e+20` printed in full.
- Next: team runs with the timeout fix; the planner (M11) with and without `--planner`.

## 2026-12-12 — M11 planner

- `kc_core::planner` (the role note with the plan format and rules, the list of profiles and harnesses that can
  do the work, reading a plan folder, the note that tells the working agent to follow it) and `kc plan`.
  `--planner PROFILE` on `kc run` and `kc eval` plans first; `kc eval` adds the planner's usage to the row and
  names the arm `…+plan[profile]`. The planner writes only `.kc/plan/`.
- Checked: 2 unit tests, a loop test (a write to `src/` refused, the plan read back); fmt, clippy, the suite.
- Next: `kc eval --arm team` with and without a cloud planner.

## 2026-12-12 — M11 on OpenRouter: team runs with and without a planner

Four more `kc eval --arm team` runs on `openrouter-qwen4-35b-a3b`, build 81232e9 (T4, the timeout fix, the
planner), $0.63 in all. Two had `--planner openrouter-glm-5.3`.

| run | hidden | edge | wall s | requests | generated | agents | hit a turn cap | cost |
|---|---|---|---|---|---|---|---|---|
| no planner (0428) | 75/75 | 70/74 | 4584 | 308 | 227,722 | 10 | 5 | $0.2201 |
| no planner (0429) | 75/75 | 71/74 | 1303 | 243 | 78,933 | 5 | 2 | $0.0866 |
| planner (0430) | 75/75 | 68/74 | 2545 | 186 | 137,240 | 6 | 1 | $0.1468 |
| planner (0431) | 74/75 | 69/74 | 1281 | 220 | 121,531 | 6 | 0 | $0.1758 |

- The planner took 9 requests, about 52 s and $0.02 each time, and wrote PLAN.md with 5 and 6 milestones.
  Both plans asked for a work stack only for the dependency walk, not the AST-level stack machine of the
  12-11 run.
- With a planner: 42 and 21 minutes, 1 turn cap in two runs. Without: 76 and 22 minutes, 7 caps. Scores are
  the same but for one hidden test. Two runs a side is a hint, not a result: the seven runs of this build
  spread from 19 minutes to 2.6 hours.
- 0431 followed the plan closely (one worker per milestone, in order, 5 of 6 briefs naming `.kc/plan`), passed
  no `max_turns` and hit no cap. 0430 bundled several milestones per worker and named the plan in one brief
  only. The follow note now says one milestone per agent and to name the milestone file in each brief; not
  rerun since.
- The stall stop fired in none of the seven runs and no command timed out twice, so neither the stop nor the
  timeout refusal has been seen working on a real model. Every early end was a turn cap.
- In both no-planner runs the first worker died on its first request with OpenRouter's "error decoding
  response body"; the orchestrator delegated again.
- Not measured: wall time on the engine, where the local runs took 1.7 to 9.5 hours.

## 2026-12-12 — M12: long jobs, whole output, a meter (in progress)

- `shell` `background: true` and the `job` tool (`kc-tools/src/jobs.rs`), cut output saved under `.kc/out/`,
  `--meter` (`Config::meter`, passed on to subagents). Rule name `Job`.
- Checked: unit tests for jobs (start, wait, stop, list, killed with the agent), the saved output, the meter
  line; a loop test that the meter leaves earlier messages unchanged. fmt, clippy, tests pass.
- Next: team evals with and without `--meter`; a live check that a model uses `background` for a long command.

## 2026-12-12 — M12 live check on OpenRouter (qwen4-35b-a3b)

Six small headless runs in a scratch project, build 9d25ffa, $0.0049 in all.

- Long command: asked to write a script that prints for 3 minutes, run it and write a README meanwhile. The
  model started it with `shell background: true`, wrote the README while it ran, called `job` three times and
  reported the last line correctly. 7 requests, 186 s (the job ran 180 s), no timeout.
- `job` with `wait_s: 5` on a running job returned "running, 6s so far"; `stop: true` returned "stopped after
  7.1s". A job left running when kc exited was gone afterwards (no process, log stops after one line).
- Whole output: a 20,000-line output was cut; the model's next call was a grep of the named `.kc/out` file,
  which gave the right line, and it did not run the command again. Two earlier prompts never produced big
  output: the model filtered at the source.
- The meter could not be seen in the logs: the line was added after the tool's log entry was written. A
  `meter` log event now records it. Whether it changes behaviour is for the team evals.
- Merged on the live check alone (Knack, 2026-12-12). The team evals with and without `--meter` were prepared
  on Beast but not run, so the second half of M12's done-when is open: the meter stays off by default and its
  effect is unmeasured, as is the follow note's "one milestone per agent" change from M11.

## 2026-12-12 — M13, first half: a second benchmark and `kc eval --skill`

- `eval/bench-ledger` (spec and 84 hidden tests, counting parametrised cases). The tests pass against a
  reference implementation written alongside (84 passed in 0.9 s), which is not in the repo.
- `kc eval --skill FILE` (`knowledge::skills_only`, `Agent::cfg_knowledge`). Test:
  `skills_only_is_the_index_and_the_tool`. fmt, clippy, tests pass.
- Not yet: any model run on the ledger task, with or without a skill. `kc skill tune` is the second half.

## 2026-12-12 — M13: the ledger task on the local engine, with and without a skill

Two `kc eval --bench eval/bench-ledger --hidden-total 84 --arm single -P qwen4-35b-engine` runs on Beast,
build c6e9fb6. These rows are the ledger task, not the spreadsheet; the arm column does not say so.

| run | hidden | wall s | requests | generated | stop |
|---|---|---|---|---|---|
| plain (0923) | 84/84 | 1948 | 60 | 31,196 | MaxTurns |
| `--skill spec-to-python` (0955) | 83/84 | 1356 | 39 | 21,947 | Done |

- The skill was never loaded: no `skill` call in the log, no NOTES.md, tests written at turn 17 after the
  code. So the second run is a second plain run, and 84 against 83 is one run each. (Corrected later the
  same day: this was a bug in `--skill`, not the model. See the `kc tune` entry below.)
- The one failure: `t.postings` held `Posting` objects, not tuples. The spec said "list of (account: str,
  amount: Decimal)"; it now says tuples.
- The task is too easy to tune a skill for score: the local model passes all 84 on the single arm, as it
  passes 74-75 of 75 on the spreadsheet. A skill could only show up in turns and time, where single runs
  differ by tens of percent anyway. `kc skill tune` (the second half) is on hold for that reason.

## 2026-12-12 — M13, second half: `kc tune`

- `kc tune` (`crates/kc-cli/src/tune.rs`): baseline runs, then per round one edit from the editor, runs of
  both tasks, keep or reject; writes `skill-N.md`, `tune.jsonl` and `SKILL.tuned.md` under `--out`.
- Checked: 5 unit tests (parsing an edit out of an answer, applying edits and refusing ones that touch the
  name or hit several lines, the keep rule, reading a results row and a log digest, the editor prompt).
  fmt, clippy, tests pass. The loop itself has not run against a model.

## 2026-12-12 — First `kc tune` run: killed, and it showed `--skill` never reached the prompt

`kc tune … -P qwen4-35b-engine --rounds 1 --runs 2` on Beast (build 722a1b2). The Claude app updated at
13:09 and killed it after 5 of 8 runs, before the edit's held-out runs.

| run | task | hidden | requests | generated | wall s |
|---|---|---|---|---|---|
| r0-train-1 | spreadsheet | 69/75 | 60 (MaxTurns) | 26,714 | 1506 |
| r0-train-2 | spreadsheet | 68/75 | 60 (MaxTurns) | 28,030 | 1598 |
| r0-hold-1 | ledger | 84/84 | 25 | 16,779 | 976 |
| r0-hold-2 | ledger | 84/84 | 60 (MaxTurns) | 20,387 | 1314 |
| r1-train-1 | spreadsheet | 62/75 | 60 (MaxTurns) | 28,015 | 1567 |

- No run loaded the skill, and the editor's one edit (a wider description) changed nothing. The cause was
  mine: `kc eval --skill` set the knowledge section after the agent was built, and the system prompt is
  built in `Agent::new`, so the skill index never reached the model. It had a `skill` tool and nothing
  saying which skills exist (the 68-token prefix growth was the tool alone). `cfg_knowledge` now rebuilds
  the system prompt; test `knowledge_set_after_the_agent_is_made_reaches_the_system_prompt`.
- So every "with skill" run so far (the 0955 ledger run and these five) is a run without a skill, and the
  skill index heading I had changed on the strength of the 0955 run is back to its M9 wording.
- What the runs do show: on the single arm with 60 turns the local model scores 62-69 of 75 on the
  spreadsheet and always runs out of turns, and 84 of 84 on the ledger. The spreadsheet has room on score
  after all at this budget.
- `kc tune` now carries on in the same `--out` folder: runs with a results row are not run again, a folder
  without one is cleared, and a saved edit (`edit-N.json`) is reused.
- Not yet: any run where the skill is really offered.

## 2026-12-12 — Second `kc tune` run: the skill is loaded; the editor's edit could not be applied

`kc tune … -P qwen4-35b-engine --rounds 1 --runs 2` on Beast, build 3e55ec9, 2 h 15 min, local engine.

| run | task | hidden | requests | generated | wall s | skill loaded |
|---|---|---|---|---|---|---|
| r0-train-1 | spreadsheet | 72/75 | 60 (MaxTurns) | 29,857 | 1743 | call 1 |
| r0-train-2 | spreadsheet | 75/75 | 60 (MaxTurns) | 46,081 | 2694 | call 1 |
| r0-hold-1 | ledger | 76/84 | 60 (MaxTurns) | 26,547 | 1653 | call 2 |
| r0-hold-2 | ledger | 82/84 | 41 | 28,847 | 1730 | call 2 |

- With the index in the prompt all four runs loaded the skill at their first or second call, and three then
  did what it says (NOTES.md, tests, then code).
- Against the runs that never saw the skill (same model, single arm, 60 turns): spreadsheet 72 and 75
  against 62, 68 and 69, with more tokens (29.9k and 46.1k against 26.7k to 28.0k); ledger 76 and 82 against
  84, 84 and 84, also with more tokens. Two runs a side: the skill may help the harder task and cost turns
  on the easier one, and nothing here is settled.
- No edit was tested. The editor (the same local model) quoted a step and its continuation line as `find`,
  and `apply` matched single lines only, twice. `find` may now quote a few consecutive lines, the prompt
  says to copy the line exactly, and an unusable round is written to `tune.jsonl`.
- r0-hold-2 printed nothing for an empty journal's report; the spec now says the last two lines are printed.

## 2026-12-12 — `kc tune` end to end on the local engine: two edits tried, none kept

The run above carried on in the same folder (the four baseline runs were reused, as intended) with
`--rounds 2 --runs 2`, build d384cf8, the ledger spec held at its 3e55ec9 text. 8 more runs, about 5 h;
7.3 h of engine time for the whole tune. The editor was the same local model.

| | score | generated | requests | wall s |
|---|---|---|---|---|
| start, train (spreadsheet) | 98.0% | 37,969 | 60.0 | 2218 |
| round 1, train | 65.3% | 43,347 | 60.0 | 2854 |
| round 2, train | 84.7% | 32,700 | 60.0 | 1890 |
| start, held out (ledger) | 94.0% | 27,697 | 50.5 | 1692 |
| round 1, held out | 97.0% | 28,078 | 60.0 | 1844 |
| round 2, held out | 97.6% | 25,689 | 54.5 | 1586 |

- Round 1 added "write each module as one complete file in a single write call". Rejected: held-out tokens
  +1%, train score down. The model mostly ignored it (28 and 30 edit calls in two of the four runs). One
  train run's hidden tests were killed at 600 s with 37 finished, so its score counts a slow build as failures.
- Round 2 replaced the final "read the spec again" step with ticking NOTES.md. Rejected: held-out tokens
  -7.2%, under the 10% bar, and train score down, most of it one run with broken operator precedence (56/75).
- The loop works as built: resume, the edit format with multi-line `find`, the gate, the files it leaves.
  What it shows about tuning on this setup is less encouraging. Spreadsheet scores with one and the same
  skill ran from 56 to 75 (and 37 with the test timeout); with two runs a side a score drop cannot tell a
  bad edit from a bad run, and the gate is right to refuse. The editor's reasons cited counts the logs do
  not bear out ("edits outnumber writes 3:1", "9 reads of the spec"; every run read SPEC.md once). The
  digest now carries the SPEC.md read count and the prompt says to use only the numbers given.
- To get an edit accepted or refuted for real this needs 4 or more runs a side, which is a day per round on
  the 2060, or a cloud profile with `--parallel`.
## 2026-12-12 — Models in the room's settings; the IQ2_S quant

- Settings > Models (PR 37): pick the profile new tasks use (and per task in the new-task box), see every
  profile with local servers checked live and cloud keys checked, add profiles from OpenRouter's model list
  or for GGUF files found in named folders (headers read for name, quant, split parts). New profiles go in
  `~/.kairos-code/profiles`. Server side in `kc-server/src/models.rs`, five routes under `/v1/desk/models`.
- New quant (Qwen4-35B-A3B GSQ-RCO IQ2_S) against the IQ4_XS on llama-server b13024, same flags: decode
  41 vs 24 tok/s, prefill at 11k 318 vs 171 tok/s; kc eval single arm 70/75 in 25 min vs 47/75 in 73 min,
  one run each (details in `docs/model-notes.md`).
- Next: repeat evals before switching the default; IQ1/IQ2/IQ3 and Q6_K kernels in kairos-code-engine if the
  IQ2_S stays ahead; starting or swapping the local server from the room.


## 2026-12-12 — M14: git and GitHub

- `git` tool: reading commands run without asking (plan mode too), the rest ask; `Shell(git ...)` rules cover
  it. `github` tool: pull requests, issues, checks, comments and merges for the repository `origin` points
  at; reads run without asking. Both are offered only in a repository, so eval prompts are unchanged.
- The room has a Git panel (off the walls by default; in the standard view and the panel menu): branch,
  ahead/behind, changed files, recent commits and open pull requests per desk project, from `/v1/desk/git`.
- `/git` in the TUI shows the same summary; `/git ARGS` runs git.
- Measured: the two schemas add ~1,300 characters to the prefix in a GitHub repository (the built-in tools
  are ~3,500). Tests: argument splitting, read-only classification, permission verdicts, a real commit and
  summary, the `github` tool against a stand-in API, `/v1/desk/git`. Against github.com: `pr_list` and
  `pr_view 36` on this repository gave the list and the merged PR with its body.
- Not yet: a live session on Beast using them with the local model.

## 2026-12-13 — Local speed: the IQ2_S on llama-server, n-gram drafting, two slots

- The local default is now `qwen4-35b-local`: the GSQ-RCO IQ2_S quant on llama-server b13024, with
  `--moe-cache-mib 6656 --spec-type ngram-mod` (flag sweep in `docs/model-notes.md`: 45 tok/s on fresh code,
  119 on a file rewrite, 384 prefill). The kairos-code-engine server is stopped; its profile stays.
- Profile `slots` and `qwen4-35b-local-2slots`: team agents take a llama-server slot each, so two can decode
  at once (62.5 tok/s together against 39 alone in the bench).
- Team arm, sheet task, default 60/80 turns, one run each:

  | | hidden | edge | wall | requests | generated | prefill s | decode s | decode tok/s |
  |---|---|---|---|---|---|---|---|---|
  | engine, IQ4_XS (12-09 to 12-11, six runs) | 21–75 | 26–70 | 5445–34210 s | 142–679 | 87k–531k | 814–4539 | 4450–28592 | 18–20 |
  | llama-server IQ2_S, one slot (12-13 02:42) | 0 (73*) | 0 | **4543 s** | 219 | 105k | 999 | 3027 | 34.7 |
  | llama-server IQ2_S, two slots (12-13 04:35) | 74 | 70 | 8966 s | 293 | 182k | 1919 | 6702 | 27.2 |

  \* The one-slot run's `sheet/__init__.py` never exported `format_value`, so the hidden tests failed to
  import and it scored 0. With that one line added to a copy, 73/75 passed. The code was fine; the
  orchestrator's final check missed the export.
- Two slots did not help this run. The orchestrator put every piece in `sheet/__init__.py` and delegated
  with `background: false` each time, so the workers still ran one at a time. With the second slot the
  MoE cache shrinks to 5 GB, and decode fell from 34.7 to 27.2 tok/s overall. The run also generated 73% more
  tokens. The orchestrator kept its own slot (8 handovers, 0 saves), which saves only ~40 s. One slot stays
  the default; the two-slot profile is there for work that splits across files.
- Next: a team prompt or plan step that splits the package into modules owned by different workers, so two
  slots have something to run side by side; more team runs on the one-slot setup to know its score spread.

## 2026-12-13 — Team workers side by side on two slots

- With more than one slot, the orchestrator note now asks for modules with one owner each, the interfaces
  between them written into `.kc/plan.md` first, and pieces on different files started together with
  `background: true`. With one slot the note is unchanged.
- Team arm on `qwen4-35b-local-2slots`, build 77daab9, one run: **74/75 hidden, 69/74 edge, 3109 s (52 min)**,
  176 requests, 62k generated. The orchestrator wrote the plan, then delegated four pieces in the background
  (`model.py`; `formula.py` with `display.py`; `cli.py` with `__main__.py`; `tests/test_perf.py`), then one
  foreground fix. The llama-server log shows both slots busy at once for 1,102 s of the 3,112 s, and 3,981
  slot-seconds of work in that time (1.28x). 12 handovers, 5 saves (11 s), 4 restores (7 s).

  | team run, IQ2_S | hidden | edge | wall | requests | generated |
  |---|---|---|---|---|---|
  | one slot (02:42) | 0 (73*) | 0 | 4543 s | 219 | 105k |
  | two slots, old note (04:35) | 74 | 70 | 8966 s | 293 | 182k |
  | two slots, side by side (08:36) | 74 | 69 | **3109 s** | 176 | 62k |

  \* missing export, see the entry above.
- One run each, and team runs vary a lot run to run (the old note's two-slot run generated 3x the tokens of
  this one), so the wall times rank nothing for certain. What the run does show: with the new note the
  orchestrator splits the work and both slots run at once, which the old note never got it to do.
- Next: more two-slot team runs to see the spread; whether the room's team tasks should default to two slots.

## 2026-12-16 — `kc tune` on OpenRouter: three edits tried, none kept

`kc tune --skill eval/skills/spec-to-python.md --holdout eval/bench-ledger --holdout-total 84
-P openrouter-qwen4-35b-a3b --rounds 3 --runs 4 --parallel 4` on Beast, build 3ef0f76, editor the same
model. 32 runs, about 1.5 h, $0.67 on OpenRouter. Gate: held-out tokens down 10% or more, no score drop.

| | train score | train generated | held-out score | held-out generated | verdict |
|---|---|---|---|---|---|
| start | 71.3% | 41,754 | 73.8% | 17,265 | |
| round 1: step 6, small input first, full size once in the background | 81.7% | 31,582 | 97.3% | 21,263 | rejected (+23%) |
| round 2: drop the NOTES.md list of rules | 58.7% | 79,867 | 97.0% | 19,260 | rejected (+12%) |
| round 3: tests as one data table | 90.3% | 43,984 | 84.5% | 16,166 | rejected (-6.4%) |

- The start's held-out score is low because one run's tests failed to collect (0/84); the other three
  scored 82-83. Every edit beat it on held-out score, so all three were rejected on tokens.
- Held-out tokens per run under one and the same skill ran from 7.4k to 33.9k (4.5x). With 4 runs a side the
  mean moves by more than the 10% bar on noise alone, so this gate cannot tell a 10% saving from luck. Train
  tokens spread even wider (19k to 120k).
- Next: either many more runs a side (cheap here: about $0.02 a run) or a gate on a less noisy measure.
