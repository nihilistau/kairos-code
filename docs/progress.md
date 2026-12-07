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
