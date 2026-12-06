# CLAUDE.md — Kairos Code

Read `PLAN.md` first, then the current milestone in `milestones/` and the tail of `docs/progress.md`.

- Language: Rust (stable), Cargo workspace. Windows is the primary target; keep Linux building.
- Work one milestone at a time. When a milestone's checks pass, append to `docs/progress.md` (date, what
  changed, numbers measured, what's next) and move on.
- Record design choices with a one-paragraph reason in `docs/decisions.md`. Revisit them freely.
- Run `cargo fmt`, `cargo clippy -- -D warnings` and `cargo test` before calling anything done.
- Anything that talks to a real model is an integration test behind `--ignored` or a feature flag, so the
  normal test suite runs offline.
- Never write API keys into the repo, logs, fixtures or commit messages. Keys come from files or env vars
  named in `profiles/`.
- The local llama-server holds the GPU. Don't start a second one; check `http://127.0.0.1:8080/health`
  (or the port in the active profile) and use what's there.
- Measured numbers beat assumptions: if a change is meant to make things faster or better, run `kc eval`
  (from M2 on) and put the before/after in `docs/progress.md`.
- Don't add conventions nobody asked for (labels, badges, boilerplate headers).
