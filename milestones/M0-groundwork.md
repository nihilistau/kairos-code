# M0 — Groundwork

## Scope
- Cargo workspace with the crates from PLAN.md (empty is fine), `kc` binary that prints its version.
- GitHub Actions: fmt, clippy, test on windows-latest and ubuntu-latest.
- `profiles/qwen4-35b-local.toml` with the llama-server URL, context size, thinking default, sampler
  settings; `profiles/openrouter-*.toml` for the OpenRouter models used in the benchmark.
- `docs/model-notes.md`: copy in the measured numbers and quirks from `D:\Files\Projects\test-project`
  (results and notes), plus the server launch lines.
- A smoke test (ignored by default) that sends one chat request to the local server and prints
  prompt/decode timing and cached-token count.

## Done when
- `cargo build --release` and CI are green.
- The smoke test reports timings against the running local server.
- `docs/decisions.md` exists with the first entries (async runtime, HTTP client, TUI library, how config
  is loaded).
