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

## 2026-12-07 — New crate kc-config; kc-core holds the loop
The agent loop needs the providers and the tools, and the providers need profiles. Profiles therefore moved
out of `kc-core` into a dependency-free `kc-config`, which also holds the settings files. The graph is now
`kc-config <- kc-providers, kc-tools <- kc-core <- kc-cli`. `kc-tools` doesn't depend on the providers: a
tool gives its name, description and JSON schema, and `kc-core` turns those into `ToolDef`s.

## 2026-12-07 — Tools are synchronous and return text
Tools run on a blocking thread (`spawn_blocking`) and return `Result<String, String>`. A failure is text
for the model, not a crash; the loop counts it as a tool error. Limits:
- `read`: 2000 lines, 2000 characters per line.
- `grep` / `glob`: 200 results. Both respect `.gitignore` and skip hidden folders.
- `shell`: output keeps the head and tail up to 30k characters.

`edit` needs a unique match unless `replace_all` is set. It matches LF text against CRLF files, since models
write `\n` while Windows files often have `\r\n`. `shell` runs `pwsh` (falling back to `powershell`) on
Windows and `bash` elsewhere, with a timeout (default 120 s, max 30 min). On timeout it kills the whole tree:
`taskkill /T /F` on Windows, a process group on Unix. Tested with a child that spawns a grandchild.

## 2026-12-07 — Permissions modelled on Claude Code
Rules are `Tool` or `Tool(pattern)` and come from four layers:
- `~/.kairos-code/settings.toml` (user)
- `.kc/settings.toml` (project)
- `.kc/settings.local.toml` (local)
- `--allow/--ask/--deny/--mode` (flags)

The mode comes from the highest layer that sets one. Rules are pooled, and deny beats ask beats allow,
whatever the layer. That way a project can't override a user's deny, and a flag can't silently override a
project's deny.

Rule names: `Read` covers read/glob/grep, `Edit` covers write/edit, plus `Shell` and `Todo`. Path patterns
are globs relative to the project root (or absolute, or `~/`). Command patterns are exact, or `prefix:*`
matching whole words.

Compound commands are split on `&&`, `||`, `;`, `|` and newlines outside quotes. Every part needs its own
allow, and any part can trigger a deny. So `Shell(cargo test:*)` doesn't allow `cargo test && rm -rf ~`.

Modes:
- `default`: reads inside the project are allowed; everything else asks.
- `accept-edits`: also allows edits inside the project.
- `plan`: denies writes and commands even when a rule allows them.
- `bypass`: allows everything, but only takes effect with `--yolo`.

Headless runs turn "ask" into a refusal. The refusal message tells the model which rule would allow it.
Every decision is written to the JSONL log.

## 2026-12-07 — Agent loop
Append-only history: the loop only pushes messages. A test checks that every request's messages start
with the previous request's messages, byte for byte. After each request the loop expects
`cached >= 90%` of the previous prompt and warns otherwise. It only does this where llama-server's
`timings` make the count exact, because cloud providers cache in blocks and report partial hits on a
correct prefix (seen live on OpenRouter/DeepSeek).

The loop stops when:
- the model answers without calling a tool (an answer cut off by `length` gets a "Continue.");
- it reaches `--max-turns`;
- it reaches `--max-total-tokens`;
- the next request wouldn't fit the profile's context, after compacting if that's on (M3);
- Ctrl-C.

The system prompt has no timestamps or per-run noise except the project path. Measured on llama-server
(`/apply-template` + `/tokenize`), the whole fixed prefix with all 7 tool schemas is **1050 tokens**, against
the 4k target.

## 2026-12-07 — kc eval
`kc eval` copies `SPEC.md` into `eval/runs/<time>-<profile>-<arm>`. It runs either the `single` prompt or
the four `staged` prompts in one session; both are copied verbatim from test-project's `run-claude.ps1` so
scores compare with the Claude Code baselines. It then runs `scoring/test_hidden.py` the way `score.py`
does (copied to a temp folder, `PYTHONPATH` = run folder, 10-minute limit, process tree killed after).
Results go in `eval/results.csv`, which is tracked. Run folders are ignored.

Permissions match the baseline's `--dangerously-skip-permissions` inside the run folder: accept-edits plus
any shell command. Reading or editing the benchmark folder is denied, and shell commands that mention
`test_hidden` are counted as peeking. The row records passed/total, wall time, tokens (prompt, cached,
completion, reasoning), llama-server prefill and decode seconds, tool calls and errors, refusals, repairs,
cache warnings, cost and the stop reason of each step.

## Context limit: give output the room that's left
The first local eval stopped at a 99k prompt in a 128k window, because the loop kept a full `max_tokens` (32k)
free before every request. Most turns produce a few hundred tokens, so that reserve threw away a quarter of the
window. Now the loop estimates the next prompt from the last request's usage (exact) plus what was appended
since (3 characters a token, high for code), stops below 4096 free tokens, and lowers `max_tokens` to the room
left. A long write near the end can still be cut short, but that is a finish=length the model can see and
recover from, which beats stopping the step.

## 2026-12-07 — Sessions: JSONL in the user folder, replayed verbatim
A session is `~/.kairos-code/sessions/<project-slug>/<id>.jsonl`: a header line, then one line per message as it is
appended, plus `compact` lines (which replace everything before them), `mode` changes and per-run totals. It lives
outside the project so it never shows in `git status`, and the slug keeps projects apart. Resume replays the lines
and keeps the saved system prompt as it was, so the prefix is byte-identical to what the server last saw and can
still hit its KV cache. Every `kc` TUI session and every `kc run` (unless `--no-session`) writes one; `kc eval`
doesn't, since its runs are throwaway folders. A line cut short by a crash is skipped on load.

## 2026-12-07 — Compaction: the model summarises in place, keeping the tools in the request
When the next prompt would pass `compact_at` of the context (or leave less than 8k tokens), the loop sends the
history as it is plus one instruction asking for a summary, with the same tool list, so the request reuses the whole
cached prefix and only the instruction is prefilled. Dropping the tools would change the rendered prefix and cost a
full re-prefill. The new history is the old system prompt, one user message (the summary, the current request
verbatim, the todo list) and a tail of up to ~8k tokens of recent turns that starts on an assistant turn, so every
tool result keeps its call. Then only that short prefix is prefilled. `/compact` does the same by hand. It is the
one place history is rewritten; the session file records it as a `compact` line.

## 2026-12-07 — Permission prompts go through a channel; "always" writes the project file
The agent sends an `Approval` (tool, summary, reason, suggested rule, a oneshot for the answer) on an mpsc channel
when the policy says ask, and waits. With no channel (headless) it refuses as before. The TUI shows it in the input
box title: `y` once, `a` always, `n` no, or type a reason and press enter to deny with that reason, which the model
sees. "Always" adds the suggested rule in memory and to `.kc/settings.toml` (the milestone asks for project
settings); `/allow`, `/ask`, `/deny RULE [project|local|user]` and `/unrule` edit the files with `toml_edit` so
comments and layout survive.

## 2026-12-07 — Steering: queued user turns, appended between requests
Text typed while the agent works goes into a queue the loop drains before each request, as plain user messages.
That keeps the context append-only (nothing is inserted into an earlier turn) and needs no cancellation. If the
model finishes while something is queued, the loop carries on instead of stopping. Esc cancels the current request
or tool wait; a cancelled assistant turn keeps its text but drops tool calls that never ran, so history never has a
call without a result. Queued text the run never took goes back to the input box.

## 2026-12-07 — Plan mode thinks, execution turns don't
`Config::plan_reasoning` is used while the mode is `plan`: thinking on with the profile's budget (8000 if it has
none), unless `--no-think`. Other turns use the profile's setting (off for the local model, where unbounded thinking
scored 0/75). `/plan [task]` switches to plan mode and asks for a numbered plan; when the run ends, `y` approves it,
switches back to the previous mode (accept-edits if that was plan too) and asks for the implementation; typed text
is feedback and keeps planning. The mode isn't in the system prompt, so switching doesn't touch the cached prefix.

## 2026-12-07 — Project instructions: KAIROS.md, then CLAUDE.md, then AGENTS.md
The first non-empty one in the project root is added to the system prompt, clipped to 12k characters (about 4k
tokens) so a large file can't silently double the fixed prefix. It is read once per session: changing it mid-session
would rewrite the prefix.

## 2026-12-07 — TUI: one task owns the agent; everything else is a channel
The agent moves into a tokio task for each job (run, compact, warm) and comes back in the `Done` message, so there's
no lock around it and the UI can't touch it mid-turn; commands that change it wait until it is free. Key presses come
from a thread reading crossterm events; a key with more input already waiting is treated as part of a paste, so a
pasted newline doesn't submit (Windows consoles deliver pastes as keystrokes). The transcript is wrapped by hand so
scrolling counts real lines. On start the TUI sends a one-token request with the system prompt and tools, which
loads the prefix into the KV cache and warms the expert cache before the user's first message.

## 2026-12-07 — Compaction threshold: 0.75, picked from what it costs
Measured on the local server (three `kc run`s of the same stats.py task with `--compact-at 0.035` to force it):
a compaction costs 35–65 s. Most of that is decoding the summary (750–920 tokens at ~22 tok/s, 35–42 s); the rest
is prefilling the turns since the last request and, on the next turn, re-prefilling the new prefix (system prompt
cached, ~1.5–3k new tokens, 10–25 s). Against that, a long history is cheap to keep: with append-only context
98–99% of each prompt is cached, so a turn at 100k tokens prefills only its new messages. What length does cost is
decode speed (~36 tok/s short, ~19–23 tok/s past 30k, per model-notes and the M2 eval), worth ~10 s on a typical
600-token turn, so a compaction pays back only after a dozen or so turns, and every compaction loses detail.
Compacting late is the better trade: 0.75 of the window (98k of 128k) leaves room for the summary request and a
few long outputs. `--compact-at` overrides it per run.

Two failure modes the forced runs found, both fixed and tested:
- The kept tail was sized in absolute characters, larger than a small threshold, and ignored tool-call arguments,
  so a compaction could leave history over the threshold and fire again every turn. The tail is now at most a
  quarter of the threshold, counted with arguments, and if a compaction leaves history above 80% of the threshold,
  automatic compaction turns off for the session (ContextFull still stops the run safely).
- Dropping the latest turn's tool results made the model repeat the same read, which refilled the context and
  compacted again, forever. The latest assistant turn and its results are now always kept.

## 2026-12-07 — Versioning: 0.0.x per milestone, 0.1.0 as the first public cut
Each milestone's PR merging to `main` is a release: the workspace version goes to `0.0.<milestone + 1>`, the merge
commit is tagged `v0.0.x`, and `CHANGELOG.md` gets an entry. `0.1.0` comes at the end of the plan (M8), when the
READMEs are written and the repos are presented. After that: minor for new capabilities, patch for fixes. Path
dependencies between the workspace crates carry no version requirement, so a bump touches one line.

## 2026-12-07 — Orchestration: subagents behind tools, the orchestrator's history stays append-only
The orchestrator is an ordinary agent with five extra async tools: `delegate` (start a worker or reviewer with
a brief, files in scope and a turn budget; waits for its first question or report unless `background`), `wait`,
`reply`, `tell` and `cancel`. A question from a subagent comes back as a tool result, and the answer goes back
through `reply`, which is a new tool call. So the orchestrator never has to splice anything into a turn already
sent, and its prefix stays cached. Subagents run in their own tokio tasks with their own context (the brief is
all they see) and talk back through `message_orchestrator` (question / blocker wait for the answer, progress
doesn't). `tell` uses the subagent's steering queue, the same append-only path as typing into the TUI mid-turn.
Every message also goes to `mail.jsonl` in a team folder next to one run log per agent. The team folder is
`<session>-team` in the sessions directory, outside the project. Questions the orchestrator can't answer reach the
user only through the orchestrator's own reply for now; M5 adds Kairos as the next step up.

Roles are profiles: `-P` is the orchestrator's, `--worker` and `--reviewer` the subagents'. So any provider can
drive any other. Budgets: `--worker-turns`, `--worker-minutes`, and `--max-spend` for the whole team. The spend cap
stops every agent at its next request and refuses new subagents. Reasoning per role comes from the role's profile,
and planning turns think. The plan in `.kc/plan.md` is asked for in the orchestrator's note, not enforced in code.
The milestone mentions a hand-driven orchestrated baseline in test-project. There isn't one, so the comparison is
against the Claude Code staged rows.

## 2026-12-07 — One slot, taken in turns, parked between owners
Agents on the same llama-server share a `SlotManager`: a request holds an async mutex for its length, so local
agents take turns rather than queueing inside the server. When the slot changes hands, the outgoing agent's KV is
saved with `POST /slots/0?action=save` and the incoming agent's is restored if it was saved before. The saves need
`--slot-save-path` on the server. The first failed save turns parking off for the run, and agents re-prefill
instead. After a handover with nothing to restore, the agent skips its cache check for that request, because a
cold slot is expected there and isn't a bug. Cloud backends have no slot server and run in parallel.

## 2026-12-08 — A second hidden suite for edge cases, scored apart
75/75 turned out not to mean correct: reading the local team run's code found `ROUND(1250,-2)` returning 1250
and a long formula crashing `get()`. `test-project/scoring/test_edge.py` (74 cases) tests what SPEC.md pins down
but `test_hidden.py` doesn't reach: negative ROUND digits, crashes on odd powers and overflow, text-vs-number
comparison both ways, 3,000-cell cycles and chains through ranges, CSV quoting in the CLI. Cases the spec leaves
open are left out (a cycle through IF's unchosen branch, how `1e-7` or an empty ROUND argument behaves). It is a
separate score (`edge_passed`, `edge_total` in `results.csv`) so the 75-test column stays comparable with every
earlier row. Two Claude Code baseline runs pass all 74, so every case can be met.

## 2026-12-08 — A finished agent's KV is dropped, not parked
A subagent that has finished will never use the slot again. Saving its KV on the next handover cost 10 s and a
3 GB file in the first parked run. The team now retires an agent when its task ends, and the next handover skips
the save (counted as `dropped`).

## 2026-12-08 — MCP servers use Claude Code's config format, and ask by default
`.mcp.json` (`{"mcpServers": {...}}`, `${VAR}` and `${VAR:-default}` expanded) is read from the user dir, then the
project root, then `--mcp-config` files; a later name replaces an earlier one. It is the format people already
have, so a server set up for Claude Code works here unchanged. Tools are `mcp__<server>__<tool>`, and a rule can
name one tool or the whole server (`mcp__server`). An MCP tool's side effects are unknown to us, so it asks
unless a rule allows it (`Access::Mcp`): a question in the TUI or a task, a refusal in a headless `kc run`. Schemas
lose `$schema`, titles, examples and `additionalProperties: false`, and descriptions are clipped (600 chars,
200 per parameter), because every tool's schema is prefill on every request.

## 2026-12-08 — The task service: start, follow, answer, cancel
`kc mcp` (stdio) and `kc serve` (HTTP, SSE, and MCP at `/mcp`) are one set of operations on one `Tasks` type, so
the two surfaces cannot drift. A task runs in the background and emits events (text per turn, tool calls,
questions, the finish); a client long-polls `task_events` with `since`/`next` or reads the SSE stream. Questions
cover both a permission prompt (`allow`/`always`/`deny`) and the agent's own `ask_user`; an unclear answer to a
permission leaves the question open instead of guessing. Events are per turn, not per token: a client relaying
progress to a person (the companion) needs what happened, and token deltas would multiply the polling for no gain.
One task runs at a time by default, because local tasks share one GPU slot; `--parallel` raises it for cloud
profiles. Each task is saved as a session, so `kc resume` can pick it up.

## 2026-12-08 — Kairos talks to `kc serve` over loopback HTTP, not stdio
A task outlives the call that starts it. Kairos's bridge can connect per call (`SP_MCP_POOL=0`) or recycle a
session, and a stdio child dies with its session, taking its running tasks with it. `kc serve` is a process the
user starts, keeps its tasks until it stops, and listens on 127.0.0.1 (a non-loopback address needs `--token`).
In Kairos the entry ships with `"enabled": false`, so it costs nothing while `kc serve` is not running.

## 2026-12-08 — Computer use reads the UI Automation tree first, and acts through its patterns
A window's UI Automation tree names every control with its state (`RadioButton "Dark" [selected]`,
`Edit "Name" = "Ada"`, `[on]`, `[expanded]`) in a few hundred tokens, and is exact where a screenshot is a
guess. So `desktop_tree` is the main way to see, unnamed layout containers are folded away, and offscreen
elements are left out. Actions go through the patterns (invoke, select, toggle, expand, set value) and only
fall back to the mouse when a control has none: a pattern works on a window that isn't in front, and doesn't
depend on coordinates. After an action on an element the tool reports that element's state, so a change that
didn't take shows at once (the first runs had the agent "verify" from a screenshot a theme that hadn't
changed). In the 10-round Calculator run no action used the mouse.

## 2026-12-08 — Screenshots go to a vision model as a question, not into the conversation
`desktop_look` sends one screenshot (longest side 1280 px) and a question to a vision profile and returns its
text answer. The main conversation never holds an image: an image there is re-read on every later request,
and most main models in `profiles/` can't take one. The vision profile is `--vision PROFILE`, or the main
profile when it says `vision = true`. A 418x675 window cost 381 prompt tokens on OpenRouter's Qwen4. The cost
of these side requests isn't in the run's totals yet.

## 2026-12-08 — Desktop permissions are per app, and browsers and terminals stay read-only
Each desktop call names an app, the program behind the window (`notepad`, `calculatorapp`; a store app's
frame belongs to ApplicationFrameHost, so the app is the process inside it). `Screen(app)` allows looking,
`Desktop(app)` allows acting and looking, both globs. Anything that shows every app (the window list, the
whole screen) needs `Screen(*)`. Browsers and terminals can be looked at under the usual rules, but acting on
one needs a rule naming it exactly (`Desktop(msedge)`): a blanket `Desktop` would otherwise hand over a browser
signed in to everything, or a shell. Mouse, keyboard and screenshots of a window only proceed when that window
really is in front, since otherwise the input lands in, or the picture shows, another app. The tools are only
loaded with `--desktop`: their five schemas add about 680 tokens to every request (787 → 1466).

## 2026-12-08 — One thread owns UI Automation
UI Automation is COM; its objects belong to the thread that made them. A worker thread holds the automation
object and the element ids of the last tree, and tools send it jobs over a channel (45 s timeout, for a hung
app). Element ids are numbers in the last `desktop_tree` output; a subtree read adds ids rather than
resetting them.

## 2026-12-08 — Blender and Godot through their command lines, one fresh process per call
Both apps run headless from the command line, so the bridges are tools that start them: `blender -b
--factory-startup --python` and `godot --headless --path`. No add-on or editor plugin sits in a live session.
Every call starts clean, so a result doesn't depend on what an earlier call left in memory or on the user's
add-ons and preferences. State lives in files the agent can read: the .blend, the .tscn and .gd files. Blender
starts in under a second and Godot in about half a second, which is cheap next to a model request. A live
socket into a running editor (the plan's "optional" part) is left for when a task needs the user's open
session.

## 2026-12-08 — Godot's log is the result, read and folded
Godot exits 0 when a script fails, and a runtime error repeats every frame. So the tools parse its output:
each `ERROR:` / `SCRIPT ERROR:` / `WARNING:` and its indented lines is one issue; a repeat of the same issue
adds to its count instead of the output; the banner, import progress and movie-maker report are dropped. The
tool's last line says how many errors and warnings there were. Runs use `--fixed-fps 60`. Without it a
headless frame takes no time and physics falls behind: 120 frames ran 48 physics steps, and the first agent run
couldn't make a coin pickup fire in its own test. A project is re-imported (`--import`, about 5 s) only when
a file is newer than the last import, since `class_name`s don't resolve without one. A `script` run (a
SceneTree test) has no frame cap and runs until it quits. With the cap, the first agent run spent half its
requests on tests cut off at 300 frames.

## 2026-12-08 — Renders and frames are checked by asking the vision model
`blender_render` and `godot_capture` write a PNG and, given a `question`, send it to the vision profile like
`desktop_look` does; `image_look` does the same for any image file. The agent asks what it meant to make, so
the check is about its intent and not "describe this". In the first Godot run the check caught a coin spawned
on the player (the score started at 1). Godot frames come from the movie maker (`--write-movie`), with the
window off-screen, since headless Godot doesn't render.

## 2026-12-08 — Blender and Godot runs ask, like shell commands
A Blender or Godot run executes the agent's code with the user's rights, the same as a shell command, so the
tools are `Exec` and ask unless a rule allows them. The rules are bare names, `Blender` and `Godot`: the code
is the call's argument, so a pattern on it would mean little, and there's no command line to match. Plan mode
refuses them. `image_look` reads a file, so it falls under `Read`.

## 2026-12-08 — Profiles are built into kc; files on disk win
An installed `kc.exe` has no checkout beside it, so the shipped profiles are compiled in (`include_str!`) and
`-P name` falls back to them when no file of that name is found in the project, `~/.kairos-code/profiles` or
the checkout's `profiles/`. A file always wins, so a user changes a profile by copying it into their own
folder. `kc profiles` says where each one came from, so it's never a guess which one ran.

## 2026-12-08 — `kc update` reads tags with git, and only reports
The repository is private for now, so the GitHub API would need a token kc doesn't have. `git ls-remote
--tags` uses whatever credentials git already has (with prompting off), and works the same once the repo is
public. It reports the newest `vX.Y.Z` tag and how to update (pull, run the install script again); it doesn't
replace the running binary, which on Windows can't overwrite itself anyway.

## 2026-12-08 — The eval dashboard is one static file, rebuilt after every eval
`kc dashboard` turns `eval/results.csv` into one HTML file with the data inlined and no scripts from
elsewhere, so it opens from disk and can be committed. `kc eval` rebuilds it after appending its row, so it's
never stale. Score and wall time are separate charts on their own axes, filtered by arm.

## 2026-12-08 — Output filters in a pipeline need no rule of their own
Models cut long output with `| Select-Object -Last 40` or `| tail -n 30`, and a compound command needs every
part allowed, so `cargo test | Select-Object -Last 40` asked even with `Shell(cargo:*)` allowed. A part that can
only shorten its input (`Select-Object -First/-Last/-Skip N`, `Out-String`, `head`/`tail` with a count, `wc`)
now passes with the rest. The test is strict: anything with a script block, a redirection, a variable or a
subexpression, or any other argument, is not a filter, since PowerShell runs script blocks passed to
`Sort-Object` or a calculated property. A filter alone still asks.

## 2026-12-08 — A rewrite that drops most of a file keeps a copy
Dogfooding, a model used `write` with a few paragraphs where it meant to add them, and wiped `docs/decisions.md`.
`write` still does what it's told (refusing would break a legitimate rewrite), but when the new content is
under half of an old file longer than 20 lines it copies the old one to `%TEMP%\kc-backups` and says where, so
the model or the user can get it back, and its description now points at `edit`.

## 2026-12-08 — Vision calls made by tools count in the run totals
`desktop_look`, `image_look` and the app renders call the vision model from inside a tool, so their tokens and
cost didn't show anywhere. Tools now record them on the context (`Ctx.side`), and the agent drains that after
each call into the run totals, the spend cap and the log. Draining, not reading, is what stops a long run from
counting the same requests again.

## 2026-12-08 — The benchmark lives in the repo and is built into kc
`kc eval` read its spec and hidden tests from a separate benchmark folder on this machine, so no other machine
could run it, and M8's done-when (a fresh install passes `kc eval`) couldn't be met. The spec and the two test
files (about 730 lines) are now in `eval/bench` and compiled into `kc`. With no `--bench`, kc unpacks them into a
temp folder outside the run folder, behind the same deny rule the external folder had, so the agent can't read
the tests. `--bench` still points at another benchmark. The original folder keeps its own runner scripts and
results; only what kc needs came across.

## 2026-12-08 — The engine builds against the private core, locally, for now
kairos-engine's CUDA code calls functions that only the private `shannon-prime-kairos/core` has; the
public `shannon-prime-system` submodule is nine files behind it, so a clone of kairos-engine (or of this
fork) can't build the CUDA backend. The source tree builds because `engine/lib/shannon-prime-system` there is a
junction to `../core`. Here the private core's files are copied over the submodule's working tree (a junction
breaks git, since the core has its own `.git` file), and nothing about it is committed: the pointer still
names the public commit. Fixing it properly means publishing the core changes to `shannon-prime-system` (or
pointing the submodule elsewhere), which is the owner's call. After copying, delete `build-cpu` and
`build-host-cuda-backend`: the copied files keep their older timestamps, so ninja won't rebuild from them.

## 2026-12-08 — The engine bench reads each server's own timings
`bench/bench.py` sends the llama.cpp bench's exact requests and records what the server says about itself:
llama-server's `timings`, which is what `bench.ps1` recorded, and sp-daemon's `TURN-PHASE` log lines (prefill
tokens and milliseconds, decode tokens and tok/s), since its `/v1/chat` stream carries no counts. Client-side
timing would add HTTP and SSE overhead to one side's numbers and not the other's in the same way.

## 2026-12-08 — Qwen4 runs in its own Rust runtime, not the engine's core
The fork's Qwen3.6 lane lives in the private math core and serves at about 6 tok/s through CPU-orchestrated GPU
calls. Its fast path is Gemma4-only, and its kernels can't be built from a public clone (see the decision above).
Qwen4 adds hyper-connections, QSA and the PLE block on top of Qwen3.6. So `tools/qwen4` reads the GGUF
directly and owns its kernels (one `.cu` file, PTX from `build.rs`, driver API with `raw-dylib` imports, so no
toolkit is needed at run time). It depends on nothing private and is checked against llama.cpp, which is the
only other implementation. Pieces of the engine (the expert-cache policy, the daemon's serving code) can move
across as E2–E4 need them.

## 2026-12-08 — The correctness bar for E1 is llama.cpp's own CPU/GPU spread
llama.cpp's CPU build differs from its CUDA build by mean KL 0.026 on the same text. So "matches llama.cpp"
means a KL of that size against the CUDA build, not bit-exactness, which no other backend has either. Both the
CPU reference and the CUDA decoder land there (0.028, 0.027), and the per-tensor traces show no structural
difference.

## 2026-12-08 — Qwen4 experts swap between VRAM and pinned RAM on the GPU

Every routed expert has exactly one home at a time: a VRAM slot or a spot in page-locked, device-mapped
RAM, and a miss swaps the two. A layout with permanent RAM homes plus a VRAM cache needed 17.4 GB pinned,
past Windows' ~15.4 GB limit, and once trimmed to fit left only 708 slots (83.5% hits, 27 tok/s). The swap
layout keeps all 3,632 slots, and since lookup and swap are kernels, the token never waits on the CPU and
can be captured as one CUDA graph.

## 2026-12-08 — The engine serves the llama-server dialect, not a new API

`qwen4 serve` copies llama-server's OpenAI dialect (`reasoning_content`, `chat_template_kwargs`,
`thinking_budget_tokens`, `timings`) so kc's existing openai-compat backend, its profiles and the bench
work against it unchanged; the only new profile differs from `qwen4-35b-local` in its port. The chat
template is rendered in Rust rather than through a Jinja engine, since one model is served and the render
is checked against the Jinja output.

## 2026-12-08 — Prefill staging shares an arena with the decode cache

Batched prefill needs room for a layer's staged experts and for the residuals of every chunk in a
super-chunk: one expert's worth of space per expert in a layer, plus the residual rows. Taking that from the expert cache cost decode 6 tok/s. Instead the first slots
of the cache are one allocation (the arena) that decode uses as ordinary slots; before a prefill with more
than one chunk a kernel writes the arena's experts back to spare host spots and marks those experts as
living in RAM. Decode refills the slots on demand, so it loses only about 50 slots of capacity. Staging uses
copy-engine copies, not a copy kernel, because a kernel took SMs from the attention half it was meant to
overlap.

## 2026-12-08 — Prefill products on the tensor cores, int8 against int8

The prefill matrix products use `mma.sync` m8n8k16 on int8, the instruction Turing (sm_75) has, rather
than dequantising to f16 for the f16 tensor cores. The activations are already quantised to int8 in blocks
of 32 for the dp4a path, and every weight format here dequantises to small integers with one scale (and
for K-quants one min) per 32 values, so a 32-value block is two mmas and one float multiply-add per
output. Inside a block each lane feeds the same 8 consecutive bytes of weights and activations to both
mmas: the mma's k order is free as long as both operands agree, which makes every fragment one 64-bit
shared-memory load with no shuffling. The K-quant min term needs the sum of each activation block, taken
once per tile with dp4a.

## 2026-12-08 — The expert cache is partitioned by expert size

Qwen4's routed experts come in three sizes (IQ4_XS, Q4_K and Q5_K layers; 1.67 to 2.16 MB). Every VRAM
slot and page-locked host spot used to be as large as the largest, which wasted about 16% of both. That
waste was what kept 128k and 256k contexts from starting: the experts outside VRAM needed more
page-locked memory than Windows allows. Now each size class has its own slots and spots, at its size.
A miss evicts only a slot of its own class, so the victim always fits the spot the newcomer leaves, and
the swap stays a fixed pair of copies with no allocation. The cost is that the classes no longer share
capacity. Slots are shared out in proportion to each class's layers, since every layer routes the same
number of experts per token. Hit rates came out higher anyway, because there are 17–19% more slots.


## 2026-12-08 — Constrained output: sample, then check

JSON-schema output works on text, not on a compiled grammar. A recursive-descent checker answers two
questions for any text: is it a prefix of a document that matches the schema, and is it already one? The
sampler draws a token from the unconstrained distribution and keeps it if the checker accepts the text
with it. If not, the pick is made again from the logits with every rejected token masked. This gives
exactly the masked distribution: an allowed token is reached by the first draw, or by the second after a
rejection, and the two paths add up to p/A. When the model already writes valid JSON it costs one check
a token. The masked draw only checks the 4096 likeliest tokens, since the sampler's top-k keeps fewer.
Re-parsing from the start each time is O(length) a check, which is negligible at the sizes asked for; an
incremental parser state can replace it if long outputs need it. llama.cpp compiles schemas to GBNF and
runs a grammar stack. That is more general, but much more code for what the harness asks: tool
arguments and JSON replies.

## 2026-12-08 — Slot files hold what the prompt cache keeps

`/slots` saves the state the server already keeps between requests: the tokens of the last prompt, the
recurrent state (DeltaNet conv/SSM, PLE, indexer ring) at that point, and the KV rows and pooled index
keys of those tokens. It does not save the generated tail, because the cache is rebuilt from the prompt
and the next request starts by matching it. KV cells are append-only, so only the first n rows are
written. The file carries the model's shape and KV type, and a restore reads the whole file before
writing to the device, so a bad or short file leaves the server as it was.

## 2026-12-08 — PLE reads: modes, and tune measures them end to end

PLE rows can now be read four ways (`--ple-mode`): positioned reads through 16 handles (the default),
unbuffered direct reads, copies from the mapping, or a full copy in RAM. The earlier choice of
positioned reads over the mapping was measured when the mapping was read one row at a time in a
single thread. With parallel copies, a micro-benchmark of random rows now ranks the mapping ahead (7
against 19 ms for 4096 rows). End to end on the same forced tokens, read still wins decode: 24.7
tok/s, against 24.2 for mmap, 24.4 for direct and 23.3 for RAM (the 12 GB copy squeezes memory that
the page-locked experts also need). PLE is about 0.1 ms of a 28 ms decode step, so these differences
come from side effects, not from the reads themselves. `qwen4 tune` therefore times the modes by
decoding. It keeps read unless another mode's slower pass beats read's faster one: one read pass gave
46.8 and the next 41.7 tok/s, so a 1% threshold picked noise.

## 2026-12-08 — Run profiles are chosen by building, not by formula

`qwen4 tune` decides each preset's KV type and expert placement by building the model with those
settings (q8 then q4, page-locked experts then file reads) and keeping the first that starts. The
binding limits are the driver's page-locked memory cap and the WDDM allocator, and neither can be
predicted from free-memory figures. The VRAM estimate (`fit`) only makes an impossible setting fail
in milliseconds instead of after the weights load. f16 KV is never picked, because q8 measured no KL
cost at 4k and leaves more VRAM for expert slots. Ultra (256k) now starts with q8, which it could not
do before expert slots were split by size class.

## 2026-12-08 — The KV cache's unused tail is lent to the expert cache

A long context reserves its whole KV cache when the model is built, but a conversation reaches the
end of it late or never, and decode speed is set by the number of expert slots. So the cells past the
first 4096 of each attention layer's K and V buffers are carved into expert slots and taken back,
row by row, before a write reaches them. Taking a row back uses the prefill arena's mechanism:
the experts move to spare page-locked host spots, and the slots leave their size class so no miss
refills them. The alternatives were mapping KV pages on demand with CUDA virtual memory, which needs
the expert slots to be separately mapped as well, and simply reserving less KV, which lowers the
context a request can use. The first 4096 cells stay with the KV cache so short chats never move
experts. The cost is page-locked host memory for the spare spots (about 1.3 GB at 128k q8). When that
can't be had, the engine starts without lending.

## 2026-12-09 — The engine is the default local profile

`qwen4-35b-engine` (kairos-code-engine's `qwen4 serve`, 128k q8) replaces `qwen4-35b-local` (llama-server)
as the profile kc uses when none is named. With the transpose fix in prefill attention, the engine's
staged-arm `kc eval` scored 74/75 against llama-server's 73/75 and 74/75. It is faster per token in
decode (20.8 against 19.0–19.1 tok/s over a whole run) and in prefill (about 225 against 110 tok/s of
uncached prompt), and lending gives it more expert slots at long context. llama-server stays as the
fallback profile, because it runs models the engine does not (anything but Qwen4), and because a
regression in the engine should not leave kc without a local model. The first engine eval, before the
fix, scored 71/75 with tool-call loops. One eval is a thin sample at temperature 0.6, so the switch is
revisited if later evals drop.

## 2026-12-10 — A team's orchestrator writes only under `.kc/`

The orchestrator note used to allow small edits "when delegating would cost more". On the local model that
turned into the orchestrator coding: 23 and 27 edits in two of three engine team runs, and in one it spent
its 60 turns that way and left broken code. Its turns are the scarce ones (one context holding the whole
plan), so code changes go to workers, whose contexts are fresh. The limit is enforced in the agent
(`Config::writes_under`), not only asked for in the note, because the note alone already said "small"
and was not followed. Shell stays open so it can run the tests; a write through the shell is possible but
was not what the runs showed. Revisit if runs show the orchestrator stuck on fixes it could not hand off.

## 2026-12-10 — The desktop app starts as the Kairos room, served by `kc serve`

The first GUI for Kairos + Kairos Code is a web page, `ui/`, that `kc serve` hosts at `/room/`: a 3D room
whose walls carry live HTML panels (HTML-in-Canvas in Chrome/Edge 158+, CSS 3D elsewhere). It was first
prototyped inside Kairos-World and moved here, because the app belongs to Kairos Code. `kc serve` already
owns tasks, so it also serves what only it knows (plans, team mailboxes, GPU) and passes `/kairos/…` through
to the Kairos gateway for Shannon's chat, portrait and world. One origin means no CORS, one token, and a
room that still works when Kairos is off. A page rather than a native window keeps the panels as plain
React; a desktop shell (Tauri or WebView2) can wrap the same page later. The room reads files directly
(`milestones/`, `docs/progress.md`, `mail.jsonl`) instead of new APIs, so it shows any project laid out
this way, not only Kairos Code.

## 2026-12-10 — The room's window is WebView2 through `wry`, not a Tauri app

`kc room` opens the room in a window of its own with `wry` and `tao`, the window and webview crates under
Tauri, used directly. The room is already a page that `kc serve` hosts, so the window only needs to show a
URL. Tauri's bundler, IPC and config would add a second build and app layout for nothing yet. WebView2 is
Edge's engine and comes with Windows 10/11, so the window gets the same Chromium features as Edge, HTML-in-Canvas
included where Edge has it. The dependency is Windows-only: on Linux `kc room` opens a browser tab, so
the Linux build needs no WebKitGTK. If the app later needs a tray icon, global hotkeys or an installer,
moving to Tauri proper is a wrapper around the same page.

## 2026-12-10 — Skills, memory and notes are files, read once per session

M9 gives the agent skills, memory and a notebook, all as plain files (principle 4). Skills use Claude Code's
layout (a folder with a `SKILL.md` and front matter), so the skills already written for Claude Code work as
they are, and `.claude/skills/` is searched alongside `.kc/skills/`. Only one line per skill goes into the
system prompt and the body loads through the `skill` tool, because every token of the fixed prefix is
prefilled at about 300 tok/s on the first request of every run; the index is capped at about 600 tokens and
each `MEMORY.md` at about 800. Both are read when a session starts and never re-rendered (the prefix is
append-only); a memory the agent writes mid-session is in the file for the next session and in its own tool
result for this one. The tools are `Internal`: they touch only kc's own folders (`.kc/memory`, `.kc/notes.md`,
`~/.kairos-code/memory`, read-only skill folders, with paths that leave them refused), so they work in plan
mode and don't prompt; a `deny` rule on `Memory`, `Notes` or `Skill` turns one off. `memory` and `notes`
add about 300 tokens to the prefix (792 to 1090 in an empty project), paid once per session. `kc eval` leaves
all of it out so a score doesn't depend on one machine's home folder. `KC_SKILLS_DIRS` and `KC_MEMORY_DIR`
are the hooks for Kairos to share its skills and memory without kc depending on Kairos (principle 6).

## 2026-12-11 — One set of panels, two views, and the server's files as the live feed

The room was a showcase: its walls polled summaries. To make it the app, every panel became a view-agnostic
body (`ui/src/panels.jsx`, listed in `registry.jsx`) that sizes itself in em and reads one shared store, so the
3D room and the standard layout are two ways of arranging the same things and a panel never has to be built
twice. The standard layout is plain data (`layout.js`: columns of weighted panels) so it can be saved, cleaned
when loaded and tested without a browser; no docking library, because columns with dividers cover what was
asked for in about 150 lines. Liveness comes from what already exists rather than a new event bus: a `kc serve`
task is followed with its long-poll `/events`, and sessions and team agents (which run in other processes, the
TUI or `kc run`) are followed by re-reading their JSONL files, with "written in the last 20 s" standing for
"running now". That makes the GUI show any Kairos Code run on the machine, not only the ones it started, at the
cost of a second or two of delay for the file-backed ones. Talking to a running task reuses the agent's
steering queue (`POST /tasks/{id}/tell`); resuming a finished session from the GUI is not there yet, because
`kc serve` tasks don't take a session to continue.

## 2026-12-10 — Other harnesses are command lines in TOML, one process per brief

M10 lets a team's worker be Claude Code, Codex, opencode or pi. Each is described by a small TOML file (the
command, where the brief goes, how to read the result) rather than code per harness, because their flags
change faster than kc releases and a user can fix or add one without a rebuild; the built-in files are
starting points. A brief runs as one headless process in the project folder, and its final output is the
report. Long-lived protocols (Claude's stream-json input, pi's RPC mode) would let the orchestrator answer
questions mid-run, but they differ per harness, and one-shot runs already cover "do this piece and report".
So an external worker can't ask: its brief says to decide for itself, and `tell` / `reply` refuse with a
note. Choosing `--worker harness:NAME` is the user's grant: the harness then works under its own
permissions (the Claude Code file accepts edits only; widening it is an edit to the file), not kc's rules,
which can't see inside it. The brief goes in on stdin or in a file by default, not as an argument, because
npm's `.cmd` shims on Windows run through `cmd.exe`, where a brief's quotes and newlines are not safe.

## 2026-12-12 — A stalled subagent is stopped, not nudged again

T1's budget note and T2's circle note tell a worker it is repeating itself. In the 9.5-hour T3 run they fired
dozens of times (one worker: 8 circle notes and 23 repeat notes) and changed nothing: a model that is stuck
reads the note and makes the same call. So the harness now acts on its own count. At 8 points of repeated
work (repeat 1, circle 3) a team's subagent is stopped and asked for a report, and the decision goes back to
the orchestrator, which has the plan and a fresh view. The threshold comes from that run: workers that
finished had 0 or 1 repeat notes, the ones that got nowhere 9 to 31. It is off for solo runs, where there is
nobody to hand the decision to, and `--stall-after 0` turns it off for teams. The orchestrator gets a second
push from the harness, because it re-briefed the same repair five times: after two unfinished subagents in a
row, the `wait` result tells it to change the design or split the piece. Reviewers are capped at 30 turns
and kept to `.kc/`, because a review that edits code is an unreviewed change.

## 2026-12-12 — The planner is a separate agent that can only write its plan

M11 splits planning from doing. The planner is an ordinary kc agent with a role note, thinking on, and
`writes_under` set to `.kc/plan/`, so it can read the whole project but can't start building, and `kc plan`
is safe anywhere. Its output is files in the shape this project already uses (a `PLAN.md` table and one file
per milestone with done-when commands), because the next agent, a person or Kairos can all read and edit
them. `--planner PROFILE` runs it before the work with a different model: the plan is a few thousand tokens,
so a cloud model costs cents there, while the hundreds of requests of the work stay local. The rule the
planner is given hardest is the one the 9.5-hour run broke: choose the simplest design that meets the spec.
The plan names who should do each milestone, but the orchestrator still has one worker profile; routing by
the plan is left for later so this milestone can be measured on its own.


## 2026-12-12 — A command that timed out twice is not run again

In the second OpenRouter run with T4 a worker ran the same timing command three times with timeouts of 300,
600 and 600 seconds, after measuring that it could not finish. The repeat check missed it: the arguments
differed by `timeout_s` and the outputs by the number in "killed after". Model turns took 2 seconds; the
waits took 25 minutes. So timeouts are counted per command with `timeout_s` left out. The second one adds a
note and 3 stall points, and a third attempt is refused without running, for every agent and not only team
workers, because a wait of up to 30 minutes for a known answer is never what the user wants. A command that
is slow for a reason that changes (a server starting) can still be run with different arguments.

## 2026-12-12 — Background jobs are a flag on `shell` and one small tool

A long command inside one call forces a guess at the timeout: too short loses the work, too long holds the
agent (and on the 2060, the GPU) idle. Freehand tells the model to use `nohup … &` and read the log, which
needs bash habits the local Qwen doesn't have on PowerShell, and leaves processes behind. So kc starts the
job itself (`background: true`), owns the process, and kills it when the agent ends; `job` reads the log's
end, waits a bounded time or stops it. The log is an ordinary file under `.kc/jobs/`, so grep and read work
on it. One more tool adds its description to every prompt; a `job` action on `shell` would have saved those but made
`command` optional, which small models get wrong.

## 2026-12-12 — Cut output is saved whole, named by its content

`clip` kept the head and tail and threw the middle away, so a model that needed the middle ran the command
again. The whole output now goes to `.kc/out/<hash>.txt` and the cut names it. Naming by content hash keeps
the tool result identical when the output is identical, which the repeat check compares, and stops a loop
from filling the folder.

## 2026-12-12 — The meter is appended to a tool result and off by default

The turn nudge speaks once, at 75% of the turns. A meter on every turn might let a worker pace itself, or it
might be noise that a small model starts answering. It goes on the end of the turn's last tool result, not
in a message of its own, so the history stays tool-call/tool-result pairs and the prefix is untouched. It
stays behind `--meter` until a team eval shows which way it goes.

## 2026-12-12 — `kc eval --skill` installs the skill, it does not paste it into the prompt

SkillOpt prepends the skill to the prompt. In kc a skill is a file the model chooses to load from a one-line
index entry, so a tuned skill has to earn its load: a description that doesn't get it loaded is a failed
skill, and the score should show that. `--skill` therefore copies the file into the run's `.kc/skills/` and
adds only the index and the `skill` tool. Memory and notes stay off so the run differs from a plain one by
the skill alone.

## 2026-12-12 — The second benchmark is a ledger

It had to be unlike the spreadsheet in what goes wrong: no expression parser or recalculation, but exact
decimal arithmetic, line-numbered errors with fixed messages, text formats that must match to the character,
and a CLI with exit codes. Same shape otherwise (pure Python, one package, hidden pytest file), so
`kc eval --bench` runs it unchanged. Its reference implementation stays out of the repo, where an agent with
file access to the checkout could read it.

## 2026-12-12 — `kc tune` keeps an edit on held-out work, not train score

SkillOpt gates edits on a held-out score. Here both tasks are passed almost completely without a skill, so
the gate is work: mean tokens generated on the held-out task must fall by 10%, and mean score must not fall
on either task. Tokens generated, not wall time, because it is the same number on the 2060 and on a cloud
provider; requests follow it. The editor sees only train runs, as digests (calls per tool, when tests first
ran, whether the skill was loaded, repeats, timeouts), never the held-out task or any hidden test. Each
version gets several runs a side (default 3) because single runs of one build have differed by 30% and more;
with a local model that is hours per round, which is why `--parallel` exists for cloud profiles. Edits are
one line in, one line out or one line changed, capped at 600 characters, and can't touch the name: a model
asked to "improve" a file rewrites it, and then nothing says which change mattered. `kc tune` drives `kc
eval` and `kc ask` as child processes, so a tuning run is ordinary eval runs anyone can inspect.

## 2026-12-12 — git gets its own tool, and its reading commands don't ask

The agent could run git through `shell`, but then `git status` and `git diff` asked like any command, and a
person either approved every look or wrote a rule broad enough to let `git` do anything. A `git` tool can
tell reading from changing: a fixed list of subcommands and listing forms counts as reading, any option that
writes a file or starts a program (`--output`, `-O`, `--ext-diff`, `--exec`) doesn't, and options before the
subcommand are refused outright. To make that possible the `Tool` trait gained `read_only(args)`, checked
after deny and ask rules, so a rule still wins. The tool's subject is the `git ...` command line and it
answers to `Shell` rules as well as `Git`, so rules people already wrote for git through the shell keep
working. git runs without a shell, so a commit message is one argument whatever it contains.

## 2026-12-12 — GitHub over REST, not `gh`

The `github` tool calls the REST API with reqwest, which kc-tools already uses for `fetch`, rather than
shelling out to `gh`: `gh` may not be installed, its output is meant for people, and the API answers are
easy to cut down to what a local model needs (a pull request with its checks, reviews and comments in one
call). `gh` is still used, if present, as the last place to find a token. Reads of the project's own
repository run without asking; anything that writes asks, and `pr_create` opens a draft unless told
otherwise. `KC_GITHUB_API` points it at a stand-in for tests or at GitHub Enterprise.

## 2026-12-12 — git and github are offered only where they apply

Their schemas are about 1,300 characters (~400 tokens) of fixed prefix. They are added only when the project
is in a git repository, and `github` only when `origin` is on GitHub, so `kc eval` runs (temp folders, no
repository) and plain folders keep the prefix, and the scores, they had.

## 2026-12-13 — The local default moves to llama-server with the IQ2_S quant

kairos-code-engine has no kernels for the IQ1/IQ2/IQ3 tensors the GSQ-RCO IQ2_S quant uses, and on
llama-server that quant decodes at ~42 tok/s against ~24 for the IQ4_XS (and the engine's ~36 at its best),
so the default profile is now `qwen4-35b-local` (llama-server on :8080) instead of `qwen4-35b-engine`. The
engine profile stays for when the engine is started. The server runs `--spec-type ngram-mod`: drafting from
the context costs ~5% on fresh text and more than doubles decode when the model repeats what it has read,
which a coding agent does a lot.

## 2026-12-13 — Team agents can share more than one llama-server slot

Team workers on the local model ran one at a time on one slot, so a team run's wall time was the sum of its
workers'. llama-server with `--parallel 2` decodes two requests together at ~1.6x the output rate of one, on
the same GPU. A profile's `slots` says how many slots its server runs; the slot manager then hands each
request a slot (`id_slot`), sends an agent back to the slot that still holds its KV, and otherwise takes an
empty slot, then one whose agent has finished, then the least recently used, parking whatever KV was there.
With one slot nothing changes, requests included, so eval prefixes stay the same. With two, the orchestrator
is told that two workers can run at once on pieces with different files; whether it splits work that way is
up to it.

## 2026-12-16 — Reasoning stays in history until compaction

`keep_reasoning` was off because the first OpenRouter eval sent every earlier turn's reasoning back and two
thirds of a 215k prompt was old thoughts, before compaction existed. Qwen4's renderer (`qwen4 serve`'s
`chat.rs`, the port of the GGUF Jinja llama-server applies) puts `<think>{reasoning}</think>` on every
assistant message that has `reasoning_content`, and `<think></think>` when the field is absent. Older turns
stay in the render: the stock Qwen3 rule that strips turns from before the last user message is not in this
template, and in a tool loop that last user message is the task, so those turns are rendered either way.
llama-server's slot holds the generated tokens, so a later prompt that omits the reasoning diverges at that
`<think>` block. `qwen4 serve` saves the KV at the end of the rendered prefix, before the generation prompt,
and reuses it only when the next prefix starts with the whole saved token list, so taking a reasoning block
back out of a turn that was already sent misses the cache from there on. Reasoning stays in history again,
which keeps each request a byte-for-byte prefix of the next; the flag still turns that off. Compaction is
still the one rewrite: it drops reasoning from every kept turn except the newest, and the token estimate
counts reasoning so the threshold includes it. llama-server and OpenRouter already send `reasoning_content`
/ `reasoning` when the message has it. The Anthropic path now sends a thinking block, which llama-server
and `qwen4 serve` turn back into `reasoning_content`. The official API's signature is not what we store.
The generic OpenAI dialect has nowhere to put the field.
