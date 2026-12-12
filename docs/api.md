# Kairos Code as a service: MCP and HTTP

Other programs can hand kc a task and follow it: Kairos, Claude, any MCP client, or a script. There are two
ways in, and both offer the same operations: start a task, read its status and events, answer its questions,
and cancel it.

| | Transport | For |
|---|---|---|
| `kc mcp` | MCP over stdio | an MCP client that starts kc itself |
| `kc serve` | HTTP on `127.0.0.1:7878`, with events as server-sent events and MCP at `/mcp` | a UI, or a client that talks to one long-running kc |

Both take the `kc run` flags that shape an agent: `-P` (the default profile), `--cwd` (the default project
folder), `--mode`, `--allow` / `--ask` / `--deny`, `--mcp-config` / `--no-mcp`, `--desktop`, `--apps` and
`--vision`. They also take `--max-turns` and `--parallel` (tasks run at once, default 1: local tasks share the
GPU).

## Tasks

A task is one prompt run by one agent in one project folder, saved as a session like `kc run` saves one.

Its **status** is one of `queued`, `running`, `waiting` (a question is open), `done`, `failed` or
`cancelled`. A task's info looks like this:

```json
{
  "id": "tt6x2k90", "status": "running", "prompt": "…", "cwd": "D:\\proj", "profile": "qwen4-35b-local",
  "created": 1765180000000, "elapsed_s": 12.4, "turns": 3,
  "tokens": {"prompt": 18234, "cached": 16000, "completion": 912},
  "tool_calls": 5, "cost": 0.0, "stop": null, "result": null, "error": null,
  "questions": [], "events": 14
}
```

`result` is the agent's final answer once it's `done`. `stop` says why the agent stopped (`Done`,
`MaxTurns`, `ContextFull`, …).

### Events

Every event has `seq` (1, 2, 3, …), `time` (ms since the epoch) and `type`, plus fields of its own:

| type | fields |
|---|---|
| `started` | |
| `text` | `turn`, `text`: what the model said in a turn |
| `turn` | `turn`, `prompt_tokens`, `cached_tokens`, `completion_tokens` |
| `tool` | `name`, `summary`: a tool call starting |
| `tool_end` | `name`, `ok`, `preview` (the first 400 characters of its output) |
| `refused` | `name`, `summary`, `reason`: a call the permission rules refused |
| `question` | `question_id`, `kind` (`permission` or `question`). A permission has `tool`, `summary` and `reason`; a question has `text` |
| `answered` | `question_id`, `answer`, `note` |
| `user` | `text` (said to the running task with `/tell`) |
| `warning`, `info`, `steered` | `message` |
| `compacted` | `before`, `after` (tokens) |
| `finished` | `status`, `stop`, `result`, `error` |

To follow a task, read its events with `since` set to the last `seq` you saw. Every read returns `next`, which
you pass back as `since`, plus `more` (true when there are events past the limit) and the task's `status`.

### Questions

When the agent needs a permission, or calls `ask_user`, the task goes to `waiting` and emits a `question`.
Answer it with the `question_id`:
- **A permission:** `allow` (this once), `always` (also writes the suggested allow rule into the project's
  `.kc/settings.toml`, so later tasks there don't ask), or `deny`, with an optional `note` that the agent
  sees.
- **A question:** the answer's text.

## MCP tools

The server is named `kairos-code`. Its instructions tell the client how the tools fit together.

| tool | arguments | returns |
|---|---|---|
| `start_task` | `prompt`, `cwd`?, `profile`?, `max_turns`? | the task's info (right away; the work runs in the background) |
| `task_status` | `task_id` (a unique prefix will do) | the task's info |
| `task_events` | `task_id`, `since`? (default 0), `wait_s`? (default 20, max 60), `limit`? (default 50) | `{events, next, more, status}`; waits up to `wait_s` when there's nothing new |
| `answer_question` | `task_id`, `question_id`, `answer`, `note`? | `{ok, status}` |
| `cancel_task` | `task_id` | `{ok}` |
| `list_tasks` | | `{tasks: [info…]}`, newest first |

A client configuration for `kc mcp` over stdio:

```json
{"mcpServers": {"kairos-code": {"command": "kc", "args": ["mcp", "-P", "openrouter-qwen4-35b-a3b", "--cwd", "D:\\proj"]}}}
```

## HTTP

| Method | Path | Body / query | Reply |
|---|---|---|---|
| GET | `/health` | | `{"ok": true, "version": "0.0.9"}` (no token needed) |
| GET | `/tasks` | | `{"tasks": [info…]}` |
| POST | `/tasks` | `{"prompt", "cwd"?, "profile"?, "max_turns"?}` | 201 and the task's info |
| GET | `/tasks/{id}` | | the task's info |
| GET | `/tasks/{id}/events` | `?since=&wait=&limit=` (wait in seconds, max 120; limit default 200) | `{events, next, more, status}` |
| GET | `/tasks/{id}/stream` | `?since=` | server-sent events until the task finishes: event name = `type`, id = `seq`, data = the event as JSON |
| POST | `/tasks/{id}/answer` | `{"question_id", "answer", "note"?}` | `{ok, status}`, or 409 if nothing waits for that answer |
| POST | `/tasks/{id}/tell` | `{"text"}` | `{ok}`: more for a running task, which reads it before its next step (a `user` event); 409 once it has finished |
| POST | `/tasks/{id}/cancel` | | `{ok}` |
| POST | `/mcp` | one MCP JSON-RPC message | the JSON-RPC reply (streamable HTTP, JSON replies), or 202 for a notification |

Errors come back as `{"error": "…"}` with 400, 401, 404 or 409.

### The Kairos room

`kc serve` also hosts the room (`ui/`) and what its walls read:

| Method | Path | Body | Returns |
|---|---|---|---|
| GET | `/room/…` | | the built room (`ui/dist`, or `--ui <dir>`); no token needed, it holds none |
| GET | `/v1/desk/plans` | | `{projects: [{name, root, exists, milestones, progress, live}]}` for each `--project NAME=FOLDER` (default: the `--cwd` project). A milestone (`M4`) is `done` once a `docs/progress.md` heading names it; a track (`E`, `T`) has `reached`, the latest part named. `live` is the newest `.kc/plan.md` files below the folder |
| GET | `/v1/desk/mail` | | `{home, teams: [{id, project, modified, active, messages, agents, logs}]}`: the six newest team mailboxes under `<KC_HOME>/sessions`. `active` (on a team and on each agent) means its files were written in the last 20 s |
| GET | `/v1/desk/sessions` | | `{home, projects: [{slug, name, root, total, active, sessions: [{id, title, modified, active, profile, team}]}]}`: every project with sessions on disk and its 40 newest |
| GET | `/v1/desk/sessions/{project}/{id}?limit=` | | `{id, root, profile, modified, active, total, items}`: a session as items (`user`, `assistant`, `reasoning`, `tool`, `tool_end`, `info`, `stop`), the last `limit` (400) of them |
| GET | `/v1/desk/teams/{team}/agents/{agent}?limit=` | | `{modified, active, total, items}`: the same kind of items from one agent's run log |
| GET | `/v1/desk/gpu` | | `{available, gpus: [{name, util, mem_used, mem_total, temp, power, power_limit, clock, fan}], time}` from `nvidia-smi`, at most one call per 1.5 s |
| GET | `/v1/desk/models` | | `{default, user_dir, profiles: [...]}`: every profile as `kc profiles --json` gives it, plus `local`, `thinking`, `notes`, `removable` (it is in `user_dir`), and for local ones `server: {online, models, file}` from the server's `/v1/models` and `/props` |
| POST | `/v1/desk/models` | `{name, kind, model, base_url?, context?, thinking?, vision?, note?, replace?}` | Writes `<KC_HOME>/profiles/<name>.toml`. `kind` is `openrouter` (key from `OPENROUTER_API_KEY` or `~/.kairos-code/keys/openrouter.txt`) or `local` (no key). A name any profile already has is refused unless `replace` |
| DELETE | `/v1/desk/models/{name}` | | Removes a profile from `user_dir`; built-in and repo profiles stay |
| GET | `/v1/desk/models/openrouter` | | `{models: [{id, name, context, in, out, vision, reasoning, tools}]}` from OpenRouter's public model list (no key), prices in $ per million tokens, cached 10 min |
| POST | `/v1/desk/models/files` | `{dirs: [...]}` | `{folders: [{dir, exists, files: [{path, folder, file, bytes, role, arch, name, size_label, quant, context, split}]}]}`: `.gguf` files up to three folders down, read from their headers. `role` is `model`, `extra part` (a later split part, such as a split-off per-layer embedding table), `vision projector` or `adapter` |
| GET | `/v1/desk/git?prs=` | | `{projects: [{name, root, repo, prs}]}`: `repo` is `{branch, upstream, ahead, behind, changes: [{code, path}], commits: [{hash, subject, author, time}], remote, github}` or null outside a repository; `prs` is `{items: [{number, title, draft, head, base, author, url, updated}]}` or `{error}` when origin is on GitHub (cached 60 s; `prs=false` skips it), else null |
| any | `/kairos/…` | passed on | whatever the Kairos gateway at `--kairos` (default `http://127.0.0.1:8830`, `off` for none) answers, streamed; 502 if it isn't answering |

**Access.** `kc serve` listens on 127.0.0.1 only, unless `--listen` says otherwise. With `--token` (or
`$KC_SERVE_TOKEN`), every request except `/health` and the room's files needs `Authorization: Bearer <token>` or a `kc_token`
cookie with the same value. Open the room once as `/room/?token=…` and it sets the cookie. Serving beyond
loopback requires a token. A task runs code with your rights in its folder, under the permission rules
the server was started with, so treat the token like a password.

An example from PowerShell:

```powershell
$t = Invoke-RestMethod -Method Post http://127.0.0.1:7878/tasks -ContentType application/json `
  -Body '{"prompt": "Add a --verbose flag to cli.py", "cwd": "D:\\proj"}'
Invoke-RestMethod "http://127.0.0.1:7878/tasks/$($t.id)/events?since=0&wait=30"
```

Kairos's MCP bridge has a `kairos-code` entry for `kc serve` (`http://127.0.0.1:7878/mcp`). It is disabled
until `"enabled": true` is set in its `mcp_servers.json`.
