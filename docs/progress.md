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
