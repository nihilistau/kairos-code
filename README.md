# Kairos Code

A coding and agent harness in Rust, built to run on a local model on one consumer GPU. It can also hand work to
cloud models, and [Kairos](https://github.com/nihilistau/Kairos) (or any MCP client) can drive it. Beyond code it reaches the desktop: the shell,
Windows computer use, Blender and Godot.

It was built for one machine, an RTX 2060 12 GB with 32 GB of RAM running Qwen4-35B-A3B on llama-server,
and shaped around that machine's costs. Prefill is slow (about 300-480 tok/s), so the fixed prompt prefix stays
small (about 1.1k tokens), the conversation is append-only so the server's KV cache keeps hitting, and
compaction is rare. Subagents take turns on the GPU's slots and park their KV instead of re-reading it.
Malformed tool calls from a local model are repaired, not failed. `PLAN.md` has the reasoning;
`docs/decisions.md` has every call made along the way.

Windows is the primary platform. Linux builds and passes the tests; computer use is Windows-only.

## Hardware

The target is one consumer NVIDIA card with 12 GB of VRAM, such as an **RTX 2060 12 GB** or an
**RTX 3060 12 GB**, with 32 GB of system RAM. Qwen4-35B-A3B is a mixture-of-experts model that activates about
3B of its 35B parameters per token, so the experts sit in RAM and a cache of them in VRAM.

Every number in this README was measured on one machine: an RTX 2060 12 GB (PCIe 3.0 at x8), 32 GB of RAM,
Windows. Nothing has been measured on a 3060 yet; it has the same 12 GB and more bandwidth, so the same
launch lines should fit. Smaller cards can run a smaller model through a profile of their own, and with no
GPU at all the OpenRouter profiles work as they are.

## Speed

Qwen4-35B-A3B (GSQ-RCO IQ2_S) on llama-server, RTX 2060 12 GB, 128k context with q8 KV. The launch line is in
`docs/model-notes.md`.

| | Decode | Prefill | VRAM |
|---|---|---|---|
| llama.cpp b13368 (v1.2.0), `--load-mode dio`, short prompt | 49.4 tok/s | | 11.3 GB |
| the same, after a 3.3k-token prompt | 45.3 tok/s | 479 tok/s | 11.3 GB |
| b13024, 1,200 tokens of new code | 45.2 tok/s | | 11.3 GB |
| b13024, a 2.8k-token file rewritten (n-gram drafting) | 118.6 tok/s | 384 tok/s | 11.3 GB |
| b13024, two slots, two requests at once | 62.5 tok/s together (39 alone) | | 11.8 GB |

n-gram drafting (`--spec-type ngram-mod`) guesses tokens from text already in the context, which an agent
repeats all the time (edits, rewritten files, quoted test output), so rewrites run at two to three times the
speed of new code.

## How it scores

`kc eval` builds a spreadsheet engine (a Python package and CLI) from a spec. Then it runs 75 hidden tests
that the agent never sees, plus 74 edge-case tests. These runs are from `eval/results.csv` and
`docs/progress.md`. Runs of the same setup vary a lot, so one run ranks nothing for certain.

| Setup | Hidden tests | Edge cases | Wall time | Cost |
|---|---|---|---|---|
| Local IQ2_S (llama-server, RTX 2060), orchestrator and workers on two slots | 74/75 | 69/74 | 52 min | $0 |
| Local IQ2_S, one agent, no planning steps | 70/75 | 57/74 | 25 min | $0 |
| Local IQ4_XS (llama-server, RTX 2060), staged prompts | 73/75, 74/75 | 73/74, 68/74 | 66-75 min | $0 |
| Local IQ4_XS, as orchestrator and workers | 75/75, 69/75 | 64/74, 64/74 | 70-91 min | $0 |
| Local IQ4_XS on kairos-code-engine (RTX 2060), staged prompts | 74/75 | 72/74 | 86 min | $0 |
| Qwen4-35B-A3B on OpenRouter, staged prompts | 75/75 | 72/74 | 14 min | $0.12 |
| Qwen4-35B-A3B on OpenRouter, orchestrator and workers | 69-75/75 (five runs) | 65-71/74 | 19-155 min | $0.07-0.22 |
| GLM-5.3 orchestrating Qwen4-35B-A3B workers (OpenRouter) | 75, 75, 74, and 0 when a worker returned empty reports | 70-72/74 | 14-31 min | $0.24-0.59 |

On the second task, a double-entry ledger with 84 hidden tests, one local run on kairos-code-engine passed
84/84 in 32 min.

`kc dashboard` turns the results into a page with charts, `eval/dashboard.html`.

## Install

You need [Rust](https://rustup.rs) and git. kc is built from source:

```powershell
git clone https://github.com/nihilistau/kairos-code
cd kairos-code
.\install.ps1
```

On Linux or macOS, run `./install.sh` instead.

These scripts install `kc` into `~/.kairos-code/bin`. On Windows, `install.ps1` also adds that folder to your
user PATH, so open a new terminal afterwards. `install.sh` prints the line to add. To install somewhere else,
pass the folder: `.\install.ps1 -Prefix D:\tools\kc` or `./install.sh /opt/kc`.

To update, pull the repo and run the script again. `kc update` tells you when a newer version is tagged.

## Pick a model

A profile says how to reach one model. kc ships with these built in:

| Profile | Model | Needs |
|---|---|---|
| `qwen4-35b-local` (the default) | Qwen4-35B-A3B (IQ2_S) on llama-server at `127.0.0.1:8080` | a running llama-server (launch lines in `docs/model-notes.md`) |
| `qwen4-35b-local-2slots` | the same server started with two slots: team workers run two at a time | llama-server with `--parallel 2` |
| `qwen4-35b-engine` | the same model (IQ4_XS) on kairos-code-engine's `qwen4 serve` at `127.0.0.1:8090` | a running `qwen4 serve` (launch line in the profile) |
| `openrouter-qwen4-35b-a3b` | qwen/qwen4-35b-a3b | an OpenRouter key |
| `openrouter-glm-5.3`, `openrouter-deepseek-v4.1-flash`, `openrouter-mimo-v2.6-pro` | the same, on OpenRouter | an OpenRouter key |
| `qwen4-35b-local-anthropic` | the same llama-server, through its Anthropic-style `/v1/messages` | a running llama-server |

For the OpenRouter profiles, put the key in `~/.kairos-code/keys/openrouter.txt` or set `OPENROUTER_API_KEY`.
`kc profiles` lists every profile and says whether its key was found. Choose one with `-P <name>`, or set
`KC_PROFILE`. Any server that speaks the OpenAI chat API (LM Studio, vLLM, llama-server) or the Anthropic
Messages API works through a profile of your own. `docs/profiles.md` covers every field.

On Windows, `kc-start.ps1` (or `kc-start.bat`) starts the local model server with the settings measured best on the
RTX 2060, waits for it and warms it up, then runs kc with the matching profile. `-Slots 2` starts two slots,
`-Engine` starts kairos-code-engine with `--cpu-experts 10` and drafting on (`--draft 31`, faster file rewrites; set
`KC_DRAFT=0` to turn it off) instead, `-ServerOnly` stops after the server, `-Stop` stops it, and anything else goes
to kc (`.\kc-start.ps1 room`). It never leaves two model servers running. The model paths are this machine's; the
script header lists the environment variables that change them.

Check that the model answers:

```powershell
kc ask -P openrouter-qwen4-35b-a3b "Say hello"
```

## Use it

| Command | What it does |
|---|---|
| `kc` | The interactive TUI in the current folder; `/help` lists its commands |
| `kc resume [N]` / `kc sessions` | Continue a saved session / list them |
| `kc run -p "task"` | Run a task headless and print a summary |
| `kc plan "goal"` | The planner writes `.kc/plan/PLAN.md` and a file per milestone; `--planner <profile>` on `kc run` plans first, then works to the plan |
| `kc ask "question"` | One question, streamed, with token and speed stats |
| `kc eval` | Run the benchmark and add a row to `eval/results.csv` |
| `kc dashboard` | Build `eval/dashboard.html` from the results |
| `kc tune` | Tune one skill file from scored runs: an edit is kept only if runs use at least 10% fewer tokens with no drop in score |
| `kc serve` | An HTTP API on `127.0.0.1:7878`, with server-sent events and MCP at `/mcp`, and the Kairos room at `/room/` |
| `kc room` | The Kairos room in its own window (it serves too, unless `kc serve` already is) |
| `kc mcp` | An MCP server on stdio, so Claude, Kairos or another MCP client can hand kc tasks |
| `kc skills`, `kc memory`, `kc notes` | The skills the agent can load, its memory files, the project notebook |
| `kc profiles`, `kc harnesses`, `kc update` | List the profiles; the other harnesses a team can use; check for a newer release |

The agent's tools:
- read, write, edit, glob and grep
- a shell (PowerShell on Windows, bash elsewhere)
- fetch
- in a git repository, `git` (reading commands run without asking), and `github` when `origin` is on
  GitHub: pull requests, issues, CI checks (token from `GH_TOKEN`, `GITHUB_TOKEN`,
  `~/.kairos-code/keys/github.txt` or `gh auth token`)
- skill, memory and notes (below)
- the tools of any MCP server listed in a `.mcp.json`

Flags add more:
- `--worker <profile>` makes the main model an orchestrator that hands work to subagents. `--reviewer` adds
  reviewers, and `--max-spend` caps cloud cost. `--worker harness:claude-code` hands the work to Claude Code
  instead (also `codex`, `opencode`, `pi`; `kc harnesses` lists them, and a TOML file in
  `~/.kairos-code/harnesses/` adds or changes one).
- `--desktop` (Windows) lets the agent read UI Automation trees, click, type and launch apps.
- `--apps` gives it Blender and Godot: headless scripts, renders, runs and checks.
- `--vision <profile>` picks the model that looks at screenshots and renders.

### Skills, memory and notes

- **Skills** are folders with a `SKILL.md` (front matter `name` and `description`, then instructions), plus any
  scripts beside it, the same layout Claude Code uses. kc looks in the project's `.kc/skills/` and
  `.claude/skills/`, then `~/.kairos-code/skills/`, then any folder in `KC_SKILLS_DIRS`. The agent sees one line
  per skill and loads the whole skill when a task needs it.
- **Memory** is Markdown in `.kc/memory/` (this project) and `~/.kairos-code/memory/` (every project, or
  `KC_MEMORY_DIR`). Each folder's `MEMORY.md` is an index the agent sees at the start of every session; it
  writes facts worth keeping there and in files beside it.
- **Notes** are `.kc/notes.md`, a notebook you and the agent both write in: `kc notes "text"`, `/note text`.

All three are read when a session starts. `kc skills` and `kc memory` show what the agent will see. `--no-knowledge`
leaves them out of a run, `kc eval` always leaves them out, and a `deny` rule on `Memory`, `Notes` or `Skill`
turns that tool off.

### Permissions

Reads are allowed. Edits, shell commands, desktop actions and app runs ask, unless a rule says otherwise.
Some example rules: `Shell(cargo:*)`, `Edit(src/**)`, `Fetch(docs.rs)`, `Desktop(notepad)`, `Blender`.

You can give rules in three places:
- on the command line, with `--allow`, `--ask` and `--deny`
- in the TUI, with `/allow`; choosing "always" at a prompt saves the rule for the project
- in `settings.toml`: `~/.kairos-code/settings.toml` for the user, `.kc/settings.toml` for the project

The modes are `default`, `accept-edits`, `plan` (read-only) and `bypass`, which needs
`--yolo` as well and is for sandboxes only. Headless runs refuse anything that would ask.

### The Kairos room

The desktop app that holds Kairos and Kairos Code together (`docs/IDEAS.md`). It has two views of the same
panels, and the switch at the top left (or V) moves between them:

- **Room**: a 3D room with the panels on the walls. Press 1 to 8 or click a panel to walk up to it, Esc to
  step back, T to tour the walls, and A (or Arrange) to move panels between spots or take them off the walls.
- **Layout**: a standard window. A sidebar lists tasks, projects with their sessions, and teams; panels sit in
  columns. Drag a panel by its header to move it, drag the dividers to resize, fold or close a panel from its
  header, fill the window with one, and add more from ＋ Panel (several code windows can be open side by side).

The panels are live. **Kairos Code** shows one thread as it happens: what was asked, what the agent says, each
tool call with its result (click to open it), and permission prompts and questions to answer in place; the box
at the bottom starts a task or says more to a running one. **Agents** draws a team with who is working, sends
a pulse along the line when a message passes, and lists the mail (click a message to open it, an agent to see
its own work). **Sessions** opens any task, session on disk or team. **Activity** lists what is running and
what happened. The bar at the top shows what is running and waiting, notifications, and settings. Layouts and
settings are saved in the browser.

![The Kairos room: the camera walking up to the code window, the agents and the sessions list, then switching to the layout view](docs/img/kairos-room.gif)

| | |
|---|---|
| ![The layout view: a sessions sidebar, a live thread, the agents and their mail, activity, plans and the GPU](docs/img/room-layout.png) The layout view | ![The 3D room with its panels on the walls](docs/img/room-3d.png) The room |
| ![The code window in the room: messages, tool calls and a permission prompt](docs/img/room-code.png) A live thread, with a permission prompt to answer | ![The agents panel in the room: the team, a message in flight, and the mail](docs/img/room-agents.png) A team at work and its mail |

The pictures show the demo data from `ui/demo/demo.py`.

```powershell
cd ui; npm install; npm run build; cd ..
kc room --project "Kairos Code=D:\Files\Projects\Kairos-Code"
```

`kc room` takes the same flags as `kc serve`. It opens the room in a window of its own (WebView2, so Windows
only; elsewhere it opens a browser tab) and serves it until you close the window. If a `kc serve` is already
running on that port, it uses that one. `--browser` opens a browser tab instead, and `kc serve` alone serves
the room at http://127.0.0.1:7878/room/. With Node.js installed, `install.ps1` builds the room next to kc
and adds a "Kairos" Start menu shortcut that runs `kc room`.

In Chrome or Edge 158+ the panels are real HTML drawn onto the walls (HTML-in-Canvas), so you can type into
them in 3D. Other browsers get the same room with the panels placed by CSS 3D (`?css` forces this). The
Shannon panels come from the Kairos gateway through `--kairos` (default `http://127.0.0.1:8830`); without it
they say so and the rest still works. `npm run dev` in `ui/` serves a hot-reloading copy on port 5190 against
a running `kc serve`, and `python3 ui/demo/demo.py` gives it a stand-in model, a team that keeps talking and a stand-in
Kairos, to work on the room without a GPU.

## Run the benchmark yourself

```powershell
kc eval -P openrouter-qwen4-35b-a3b --arm single
```

The benchmark ships inside kc: it's `eval/bench` in this repo. The agent builds it in
`eval/runs/<time>-<profile>-<arm>` under the current folder, and the hidden tests run there afterwards. That
step needs Python 3 with pytest. `--arm staged` (the default) sends four prompts: plan, build, test, review.
`--arm team --worker <profile>` runs it as an orchestrator with subagents.

A second task, a double-entry ledger with 84 hidden tests, is in `eval/bench-ledger`:
`kc eval --bench eval/bench-ledger --hidden-total 84`. `--skill FILE` puts one skill file into the run, so the
same task can be scored with and without it.

## Layout

| Crate | What's in it |
|---|---|
| `kc-cli` | the `kc` binary: TUI, `run`, `eval`, `dashboard`, `profiles`, `update` |
| `kc-core` | the agent loop, permissions, sessions, compaction, subagents, skills and memory |
| `kc-providers` | OpenAI-compatible, Anthropic and sp-daemon backends; streaming, usage and cost |
| `kc-tools` | file, search, shell, fetch, git and GitHub tools |
| `kc-config` | profiles and settings |
| `kc-mcp` | the MCP client and server |
| `kc-server` | the task service behind `kc serve` and `kc mcp`, and the room's desk endpoints |
| `kc-desktop` | Windows computer use, and the vision calls |
| `kc-apps` | the Blender and Godot tools |
| `kc-room` | the room's window (WebView2 on Windows) |
| `ui/` | the Kairos room (React and plain WebGL2), served by `kc serve` at `/room/` |

## Docs

- `docs/profiles.md`: profiles and keys
- `docs/api.md`: the HTTP and MCP APIs
- `docs/model-notes.md`: the local model, its launch lines and measured speeds
- `docs/decisions.md`: why things are the way they are
- `docs/progress.md`: what each milestone did, with numbers
- `docs/IDEAS.md`: what's next
- `CHANGELOG.md`: release notes

The engine track (a fork of [kairos-engine](https://github.com/nihilistau/kairos-engine) tuned for this model) is in
[kairos-code-engine](https://github.com/nihilistau/kairos-code-engine).
With `--cpu-experts 10` it is ahead of llama.cpp v1.2.0 at every context size measured. Decode on the same RTX 2060
12 GB and IQ4_XS quant, both run on the morning of 2026-12-22:

| Context | kairos-code-engine | llama.cpp b13368 (v1.2.0) |
|---|---|---|
| 32k | 48.7 tok/s | 43.1 |
| 128k | 47.0 | 38.4 |
| 256k | 48.2 | 38.0 |

With drafting (`--draft 31`, on by default in `kc-start.ps1 -Engine`), rewriting a file that is already in the
conversation runs at 102 tok/s at 32k and 104 at 128k, against 41 and 38 without it. llama.cpp with its own n-gram
drafting did 52 and 41 on the same quant. Text that repeats nothing keeps its speed.

In the table's runs the card was throttling from heat every time; llama.cpp's best on 2026-12-17 was 44.5, 40.4 and
40.6. kc's default stays on llama-server for now, because the engine can't load the smaller IQ2_S quant yet.

## Related projects

- [Kairos](https://github.com/nihilistau/Kairos): a local-first AI companion with durable, auditable memory. It can
  hand coding work to kc.
- [kairos-code-engine](https://github.com/nihilistau/kairos-code-engine): the CUDA engine for Qwen4-35B-A3B described
  above.
- [kairos-engine](https://github.com/nihilistau/kairos-engine): the engine it was forked from, built for Kairos.
- [Primer](https://github.com/nihilistau/Primer): an offline illustrated primer, where any idea you click branches into
  new pages.
