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

## 2026-12-07 — HTTP client: reqwest with rustls (aws-lc-rs)
reqwest 0.13 for JSON + SSE streaming. M0 built it without TLS to dodge aws-lc-sys, which needs cmake. In M1
the default rustls + aws-lc-rs provider built cleanly here (cmake from pip is on PATH, no NASM needed, 48 s
cold for the crate) and on both CI runners, so it stays. If a machine without cmake ever matters, switch to
`rustls-no-provider` + ring.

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

## 2026-12-07 — Providers: one enum over three backends, streaming through a callback
`kc_providers::Backend` is an enum (`OpenAi`, `Anthropic`, `SpDaemon`) built from a profile, with one
`chat(req, on_event, cancel)` that streams `StreamEvent`s to a callback and returns a `Completion` (message,
finish reason, usage, client timing, llama-server's own `timings`, repairs). An enum rather than `dyn Trait`
because there are three backends and native async fns aren't object-safe; a callback rather than a `Stream`
because the TUI, `kc ask` and the agent loop all just want to print or forward deltas. Cancellation is a
`tokio_util` `CancellationToken`; dropping the response closes the socket, and llama-server stops generating
when its client goes.

## 2026-12-07 — OpenAI-compatible dialects
OpenAI-shaped servers differ in the parts this harness cares about, so a profile has a `dialect` (inferred
from the URL when absent): `llama-server` sends `chat_template_kwargs.enable_thinking`,
`thinking_budget_tokens`, `cache_prompt` and reads `timings`; `openrouter` sends `reasoning: {max_tokens |
enabled}` and `usage: {include}` and reads cost; `generic` sends neither. Measured on b13024:
`thinking_budget_tokens: 30` cut reasoning from 720 to 55 characters and the model still answered;
`reasoning_budget` (the server flag's name) is ignored per request. Assistant reasoning goes back into history in
the dialect's own field (`reasoning_content` / `reasoning`) so the template re-renders earlier turns unchanged.

## 2026-12-07 — Reasoning budget: server-side where possible, client-side cap otherwise
llama-server, OpenRouter and Anthropic all take a budget, so it's sent. For a `generic` server the client
counts streamed reasoning (one chunk per token on llama.cpp-style servers, characters / 4 when chunks carry
more) and, at the budget, drops the stream and re-asks with thinking off, the partial reasoning quoted in a
user message. The result is flagged `reasoning_capped` and the footer says so. Caveat found live: OpenRouter
without a `reasoning` field hides reasoning text entirely, so a client-side cap can't see it there. That's
fine, because OpenRouter takes a server-side budget.

## 2026-12-07 — Tool calls: native tools plus repair, never a failed turn
Tools are sent natively. llama-server with `--jinja` already constrains tool calls with its lazy grammar,
and OpenRouter / Anthropic return structured calls. Everything that comes back goes through
`kc_providers::repair`:
- lenient JSON (fences, text around the object, trailing commas, cut-off strings and brackets, single quotes,
  Python literals, double-encoded strings);
- tool-name matching (case, separators, edit distance 2 with no tie);
- argument names (close spellings, a key containing exactly one missing property such as `file_path` to `path`,
  or one unknown and one missing required key);
- type coercion from the schema;
- calls written into the text (`<tool_call>` JSON, Qwen's `<function=..><parameter=..>` XML, fenced JSON,
  bare JSON).

Each fix is a line in `Completion::repairs`, so `kc eval` can count them. A call to an unknown tool is dropped
with a repair line, not an error.

## 2026-12-07 — Anthropic backend tested through llama-server
llama-server also serves `/v1/messages`, so `profiles/qwen4-35b-local-anthropic.toml` exercises the Anthropic
backend without an Anthropic key, and its stream is a recorded fixture. For the official API the backend
lifts system messages, merges consecutive tool results into one user turn, enforces the 1024-token thinking
minimum, and drops temperature / top_p / top_k while thinking, as the API requires. There's no Anthropic
profile yet because there's no key on this machine.

## 2026-12-07 — sp-daemon: stub only, its API is not OpenAI-shaped
kairos-engine's daemon (kairos-code-engine `tools/sp_daemon/src/routes.rs`) serves `POST /v1/chat` and
`/v1/chat/stream` (SSE `data:` frames, `[DONE]`, and named `kairos` / `recall` / `cancelled` events), plus
`/v1/abort/:id`, `/v1/tokenize`, `/v1/embed`, `/v1/metrics` and `/v1/events`. Requests take `messages` or
`prompt` / `prompt_tokens`, `max_tokens`, `stop`, `tool_names` (engine-enforced tool grammar) and `sampling`,
plus engine-only knobs (`eot_bias`, `raw_logits`, `byteexact`, `attn_spans`, `replay`). There is no
`/v1/chat/completions`. The `SpDaemon` backend returns "unsupported" until the engine runs Qwen4 (E1/E2). E2
will either add an OpenAI + Anthropic surface to the daemon (its plan says so) or this backend will map onto
`/v1/chat/stream`. Decide then, by whichever keeps the engine's extra knobs reachable.
