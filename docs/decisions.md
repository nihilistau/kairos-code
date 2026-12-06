# Decisions

## 2026-12-07 — Repo layout: two private repos, engine is not a branch, submodule or dependency
Kairos Code lives in `nihilistau/kairos-code` (private) and the engine work in `nihilistau/kairos-code-engine`
(private). `kairos-engine` and `Kairos` on GitHub are one-way exports of the private `shannon-prime-kairos`
(`tools/kairos_export.py`), and the exporter wipes its target on every cut, so a branch there would be erased and
would also land in public clones. Kairos Code reaches the engine only over HTTP (sp-daemon), like llama-server, so a
submodule would make every clone and CI run fetch a CUDA tree it never builds, and a Cargo dependency has nothing to
link. GitHub can't fork a repo into the account that owns it, so the engine "fork" is a new repo. Both start private
because profiles name local drive paths; scrub and flip later if wanted. The `kc eval` results should record the
engine commit when the engine is the backend, which gives the version pinning a submodule would have.

## 2026-12-07 — Engine fork point and merge policy
Fork point: kairos-engine `bbdbad619cf3ed5181c6147d7c71f22ef99b5508` (export of shannon-prime-kairos@11808c3).
- Upstream in: `git fetch upstream && git merge upstream/main` in kairos-code-engine. Export commits are ordinary
  commits, so merges stay clean.
- Wins out: `git format-patch` in kairos-code-engine, then `git am --directory=engine` in shannon-prime-kairos. The
  next export carries them to kairos-engine, and the following upstream merge is a no-op for those files.
- Never commit to kairos-engine directly; the exporter overwrites it.

## 2026-12-07 — Async runtime: tokio
Every crate that needs async (providers streaming, MCP, the HTTP server, shell tools with timeouts) is
network- or process-bound, and reqwest, axum, rmcp and ratatui's async examples all assume tokio. One runtime,
multi-threaded, started in `kc`. Nothing in the agent loop is CPU-heavy enough to want a different model.

## 2026-12-07 — HTTP client: reqwest, TLS decided in M1
reqwest 0.13 is the obvious client for JSON + SSE streaming. Its default TLS is rustls on aws-lc-rs, which
needs cmake (and NASM on some setups) to build on Windows. M0 only talks to `http://127.0.0.1`, so the smoke
test uses reqwest with default features off (no TLS). M1 needs HTTPS for OpenRouter and Anthropic: try the
default features first and measure the clean-build cost on this machine and in CI; fall back to
`rustls-no-provider` + the ring provider, or `native-tls` (SChannel) on Windows, if aws-lc-sys is a pain.

## 2026-12-07 — TUI library: ratatui (with crossterm)
The maintained choice, works in Windows Terminal and conhost through crossterm, and keeps rendering under our
control, which matters for streaming tokens and permission prompts without redrawing the whole screen.
Added when M3 starts, not before.

## 2026-12-07 — Config: one TOML file per profile, strict parsing
Profiles live in `profiles/*.toml` and parse into `kc_core::profile::Profile` with serde +
`deny_unknown_fields`, so a typo or a key in the wrong table fails loudly (it caught `quirks` sitting under
`[sampler]` on the first run). Keys are never in a profile: `[key]` names an env var (wins) and/or a file
read at runtime. CLI flags (`--profile`) select a profile; no layered global config until something needs it.

## 2026-12-07 — Crate layout as in PLAN.md
All eight crates from the plan exist as empty libs under `crates/`, with the binary in `kc-cli` named `kc`.
Shared version, edition (2024) and license come from `[workspace.package]`. Merge crates later if one stays
trivially small.
