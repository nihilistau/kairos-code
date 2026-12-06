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
