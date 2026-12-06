# Progress

## 2026-12-06 — plan written
- PLAN.md, CLAUDE.md and milestones M0–M8 created.
- Benchmark of the local model as a coding agent is running in `D:\Files\Projects\test-project`; its
  results feed `docs/model-notes.md` in M0.
- Next: M0.

## 2026-12-07 — M0 groundwork (smoke test pending)
- Cargo workspace with the eight crates from PLAN.md; `kc` prints its version. Release build 16 s warm.
- Profiles: `qwen4-35b-local` (128k, thinking off, 16k budget) and four OpenRouter benchmark models, context
  lengths from OpenRouter's `/models`. Strict TOML parsing, tested over every shipped profile.
- `kc-providers` reads llama-server's `timings` (prefill/decode/cached); offline fixture test plus an ignored
  smoke test that sends the same prefix twice and expects the second to hit the KV cache.
- CI: fmt, clippy -D warnings, test on windows-latest and ubuntu-latest.
- `docs/model-notes.md` has the benchmark snapshot; `docs/decisions.md` has runtime, HTTP, TUI and config.
- Smoke test not run yet: the test-project benchmark is using the single llama-server slot, and a request now
  would evict its KV cache and skew its numbers.
