# Model profiles

A profile is one TOML file that tells kc how to reach one model: the server, the model name, the context window,
where the API key comes from, and the sampler and reasoning settings. Every command takes `-P <name>` (or
`--profile`); with none, kc uses `$KC_PROFILE`, else `qwen4-35b-engine`. `kc profiles` lists every profile kc can
see, where each one comes from, and whether its key is there; `kc profiles --json` gives the same as one JSON
array (the key only as `found`, `missing` or `not needed`).

## From the room

Settings > Models in the Kairos room (`kc serve`, `/room/`) lists the same profiles, checks whether each local
server answers (and which file llama-server loaded), and picks the profile new tasks use; the new-task box
can pick another for one task. It adds profiles too: from OpenRouter's model list, or for a GGUF file found
in the model folders you name (the profile points at a server; start the server with that file yourself).
What it adds goes in `~/.kairos-code/profiles`, so every kc command sees it, and only those can be removed
there.

## Where kc looks

For `-P name`, kc looks for `name.toml` in this order, and the first one found wins:

1. `$KC_PROFILES`
2. `./profiles` (the folder kc runs in)
3. `~/.kairos-code/profiles` (or `$KC_HOME/profiles`): your own profiles
4. `profiles/` next to the `kc` binary, or up to three folders above it (so a build in `target/release` finds
   the repo's profiles)
5. the profiles built into `kc`: the repo's `profiles/` at build time

`-P` also takes a path to a `.toml` file. To change a built-in profile, copy it into
`~/.kairos-code/profiles` under the same name and edit the copy.

## Fields

```toml
name = "openrouter-qwen4-35b-a3b"   # must match the file name
backend = "openai-compat"           # openai-compat | anthropic | sp-daemon
base_url = "https://openrouter.ai/api/v1"
model = "qwen/qwen4-35b-a3b"        # the model id the server expects
context = 1048576                   # the context window the server runs with, in tokens
dialect = "openrouter"              # optional: llama-server | openrouter | generic
vision = true                       # optional: the model reads images (see --vision below)
quirks = ["free text, for people"]  # optional

[key]                               # optional: omit for a local server with no key
env = "OPENROUTER_API_KEY"          # read first, when set and not empty
file = "~/.kairos-code/keys/openrouter.txt"   # else the first `sk-...` token in this file

[reasoning]
thinking = true                     # thinking on by default (the TUI's /think turns it off and on)
budget = 16000                      # cap on reasoning tokens per turn when thinking is on

[sampler]                           # all optional; unset means the server's default
temperature = 0.6
top_p = 0.95
top_k = 20
min_p = 0.0
max_tokens = 32000
```

- **backend.** `openai-compat` is any `/v1/chat/completions` server: llama-server, LM Studio, vLLM, OpenRouter.
  `anthropic` is the Anthropic Messages API (and llama-server's `/v1/messages`). `sp-daemon` is the
  kairos-engine daemon, a stub for now.
- **dialect.** What an `openai-compat` server understands beyond the base API. It's guessed from `base_url`
  when absent: `openrouter.ai` is `openrouter`, `127.0.0.1` and `localhost` are `llama-server`, anything else
  is `generic`. `llama-server` gets thinking switches, a thinking budget, prompt caching and timings.
  `openrouter` gets reasoning budgets and cost in the usage. `generic` gets neither, and the reasoning budget
  is enforced by kc cutting the stream.
- **context.** kc compacts the conversation at 75% of it (`--compact-at`), and stops with `ContextFull` when it
  can't fit. Set it to what the server actually runs with, not the model's maximum.
- **key.** The key itself never goes in a profile, in the repo or in a log. `env` wins when it's set. `file`
  may hold other text; kc takes the first `sk-...` token, else the whole trimmed file. A leading `~` is your
  home folder.
- **vision.** `--desktop` and `--apps` send screenshots and renders to a vision model: the profile named with
  `--vision`, else the main profile when it says `vision = true`.

## Shipped profiles

| Profile | Model | Notes |
|---|---|---|
| `qwen4-35b-engine` | Qwen4-35B-A3B on kairos-code-engine's `qwen4 serve` at 127.0.0.1:8090 | The default. 128k context; launch line in the profile and the engine's `tools/qwen4/README.md`. |
| `qwen4-35b-local` | Qwen4-35B-A3B on llama-server at 127.0.0.1:8080 | The fallback. Launch lines and measurements in `docs/model-notes.md`. |
| `qwen4-35b-local-anthropic` | The same server through its Anthropic Messages endpoint | |
| `openrouter-qwen4-35b-a3b` | qwen/qwen4-35b-a3b on OpenRouter | Reads images. |
| `openrouter-deepseek-v4.1-flash` | deepseek/deepseek-v4.1-flash on OpenRouter | Reads images. |
| `openrouter-mimo-v2.6-pro` | xiaomi/mimo-v2.6-pro on OpenRouter | Reads images. |
| `openrouter-glm-5.3` | z-ai/glm-5.3 on OpenRouter | |

The OpenRouter profiles read `OPENROUTER_API_KEY`, then a key file.

## Adding one

1. Copy the closest shipped profile into `~/.kairos-code/profiles/<name>.toml` and set `name` to `<name>`.
2. Set `base_url`, `model` and `context` for your server; set `[key]` if it needs one.
3. Run `kc profiles` to see it listed with "key found" or "no key needed", then `kc ask -P <name> "hi"` for one
   round trip with its numbers (tokens, cache hit, speed).
4. To score it: `kc eval -P <name>` (see `kc eval --help`); `kc dashboard` rebuilds the results page.

To ship a profile with kc, put it in the repo's `profiles/` and add it to `BUILT_IN` in
`crates/kc-config/src/profile.rs` (a test checks that the two agree).
