# Model notes

## Qwen4-35B-A3B (Atomic Uncensored AD, IQ4_XS) on RTX 2060 12 GB, 32 GB RAM

n-gram (PLE) table split onto the Optane, all expert layers in RAM, GPU expert cache. Benchmarked 2026-12-06.

| Context | KV | Expert cache | Decode (warm) | First request | Prefill 4k | VRAM |
|---|---|---|---|---|---|---|
| 32k | q8 | 7.5 GB | 37.3 | 33.6 | 359 | 11.5 GB |
| 128k | q8 | 5 GB | 35.6 | 31.5 | 296 | 10.6 GB |
| 256k | q4 | 5 GB | 34.3 | 29.3 | 306 | 11.2 GB |

- MTP speculative decoding is slower on this card (1–3 draft tokens: 25 → 16 tok/s).
- CUDA sysmem fallback is disabled, so an oversized config fails to load instead of spilling.

Launch (256k):

```
D:\llama.cpp\b13024-cu124\llama-server.exe -m D:\Files\Models\Qwen4-35b-A3-Uncensored\Qwen4-35B-A3B-Uncensored-AD-IQ4_XS-trunk.gguf --ple F:\llama-ple\Qwen4-35B-A3B-Uncensored-AD-PLE.gguf --load-mode mmap --lazy-mode on -ngl 99 -fa on -ncmoe 40 --moe-cache-mib 5120 -c 262144 -ctk q4_0 -ctv q4_0 --parallel 1 --jinja
```

Launch used by the test-project coding runs (128k, q8 KV) — this is the server profile
`profiles/qwen4-35b-local.toml` targets, port 8080, alias `qwen4-35b`:

```
D:\llama.cpp13024-cu124\llama-server.exe -m D:\Files\Models\Qwen4-35b-A3-Uncensored\Qwen4-35B-A3B-Uncensored-AD-IQ4_XS-trunk.gguf --ple F:\llama-ple\Qwen4-35B-A3B-Uncensored-AD-PLE.gguf --load-mode mmap --lazy-mode on -ngl 99 -fa on -ncmoe 40 --moe-cache-mib 5120 -c 131072 -ctk q8_0 -ctv q8_0 --parallel 1 --jinja --alias qwen4-35b --port 8080
```

## As a coding agent

From `D:\Files\Projects	est-project` (spec: a spreadsheet engine package + CLI, scored by 75 hidden tests).
Snapshot 2026-12-07 00:40 AEDT; the local Claude Code arms and some OpenRouter arms were still running.

| Arm | Model | Hidden tests | Wall | Notes |
|---|---|---|---|---|
| one-shot, think, 32k out | qwen4-35b local | 0/75 | 1234 s | all 32k tokens spent reasoning, no files; decode 26.1 tok/s |
| one-shot, no think, 32k out | qwen4-35b local | 23/75 | 1317 s | hit the 32k cap, wrote the files twice; decode 24.5 tok/s |
| one-shot, think, 32k out | all four OpenRouter models | 0/75 | 101–793 s | every one ran out of output while reasoning |
| one-shot, think 16k budget | qwen/qwen4-35b-a3b (OR) | 75/75 | 247 s | 51k completion tokens, $0.018 |
| one-shot, no think | qwen/qwen4-35b-a3b (OR) | 0/75 | 35 s | files written, but the test run reported 1 error and 0 tests passed |
| one-shot, think 16k budget | deepseek-v4.1-flash | 74/75 | 198 s | $0.023 |
| one-shot, no think | deepseek-v4.1-flash | 73/75 | 16 s | $0.002 |
| one-shot, think 16k budget | mimo-v2.6-pro | 0/75 | 1264 s | ran out of 64k output |
| one-shot, no think | mimo-v2.6-pro | 69/75 | 79 s | $0.005 |
| Claude Code, staged | qwen/qwen4-35b-a3b (OR) | 75/75 | 1928 s | 86 turns, 1.09M in / 0.31M out, 4.5M cache-read tokens |

What this means for the harness:
- **Cap reasoning.** Unbounded thinking on a big task never reaches the answer, on every model tried. The same
  Qwen4 weights went from 0/75 to 75/75 on OpenRouter with a 16k reasoning budget. Budget per request is M1 scope.
- **Same model, local vs cloud, differ mostly in speed.** The local no-think run is slow because decode drops as
  the output grows (24–26 tok/s average over 32k tokens vs ~36 tok/s at short context), and in the local Claude
  Code run decode was ~23 tok/s with ~38k tokens of history.
- **Claude Code's prefix is huge for this rig.** 86 turns read 4.5M cached tokens; on llama-server the prompt
  cache does that work, so prefix stability is what keeps it usable.
