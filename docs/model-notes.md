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
D:\llama.cpp\b13024-cu124\llama-server.exe -m D:\Files\Models\Qwen4-35b-A3-Uncensored\Qwen4-35B-A3B-Uncensored-AD-IQ4_XS-trunk.gguf --ple F:\llama-ple\Qwen4-35B-A3B-Uncensored-AD-PLE.gguf --load-mode mmap --lazy-mode on -ngl 99 -fa on -ncmoe 40 --moe-cache-mib 5120 -c 131072 -ctk q8_0 -ctv q8_0 --parallel 1 --jinja --alias qwen4-35b --port 8080
```

## Qwen4-35B-A3B GSQ-RCO IQ2_S (tried 2026-12-12)

Download: [ISTA-DASLab/Qwen4-35B-A3B-GSQ-RCO-GGUF](https://huggingface.co/ISTA-DASLab/Qwen4-35B-A3B-GSQ-RCO-GGUF),
the `IQ2_S` trunk and `ngram/Qwen4-35B-A3B-ngram-Q8_0.gguf` (35 GB together).

`C:\Files\Models\Qwen4-35B-A3B-GSQ-RCO-IQ2_S`: the same `qwen4exp` architecture, a 13.4 GB trunk
(`...-IQ2_S-00001-of-00002.gguf`, file type IQ2_S, mixed IQ1_S to Q8_0 tensors) whose part 2 is the n-gram
(PLE) table `Qwen4-35B-A3B-ngram-Q8_0.gguf` (21.8 GB), plus a BF16 mmproj. kairos-code-engine can't load it
yet: it has no IQ1_S/IQ1_M/IQ2_XXS/IQ2_XS/IQ2_S/IQ3_XXS/IQ3_S/Q6_K kernels.

Compared with the IQ4_XS above on llama-server b13024 with the same 128k / q8 launch line (only `-m` and
`--ple` changed), one after the other, nothing else on the GPU:

| | IQ2_S (GSQ-RCO) | IQ4_XS (Uncensored AD) |
|---|---|---|
| Decode, short prompt | 41–42 tok/s | 22–25 tok/s |
| Prefill, 11k-token prompt | 318 tok/s | 171 tok/s |
| VRAM after load | 10.2 GB | 10.9 GB |
| kc eval, single arm, no think, 60 turns | 70/75 hidden, 57/74 edge, 25 min | 47/75 hidden, 30/74 edge, 73 min |

- One eval run each; single runs of the same model varied from 49% to 100% in the skill tuning earlier
  the same day, so the scores alone don't rank them. The speed gap is consistent across all three probes.
- The IQ4_XS decode here is below the 35.6 tok/s benchmarked on 12-06; the 12-12 conditions (three
  CPU llama-servers left running for Kairos, its PLE on F:) were the same for both runs.
- The IQ2_S's first request after loading took 81 s (lazy reads of the n-gram table from C:).

Flag sweep, 2026-12-13, one server at a time, agent-shaped prompts (temperature 0.6, seed fixed): "write" is
1,200 tokens of new code from an 83-token prompt, "edit" is a 2.8k-token Rust file given back with doc
comments added (1,500 tokens out), "long" is 527 tokens of new code after a 30.8k-token prompt. Decode tok/s,
prefill tok/s in brackets. Scripts and logs: `eval/runs/speed-bench/` on Beast.

| Flags on top of the launch above | write | edit | long | VRAM |
|---|---|---|---|---|
| as above (`--moe-cache-mib 5120`) | 43.8 | 42.0 (316) | 29.1 (311) | 10.2 GB |
| `--moe-cache-mib 6656` | 43.3 | 43.0 (379) | 29.2 (360) | 11.6 GB |
| `--spec-type ngram-mod` | 40.9 | **96.5** (306) | 29.0 (303) | 10.1 GB |
| `--spec-type ngram-map-k` | 39.5 | 43.1 | 28.6 | 10.1 GB |
| `--moe-cache-cpu-share 0.25` | 34.4 | 34.2 | 25.9 | 10.1 GB |
| `--moe-cache-mib 6656 --spec-type ngram-mod` | **45.2** | **118.6** (384) | 28.2 (358) | 11.3 GB |

- n-gram drafting (`ngram-mod`) drafts from text already in the context: 1,425 of 1,426 drafted tokens were
  accepted on the file rewrite, and it costs little when nothing matches. Agents repeat context all the time
  (edit `find` strings, rewritten files, test output quoted back), so it is on. `ngram-map-k` drafted little.
- The bigger MoE cache only helps prefill (+15%); it uses the VRAM the 5 GB setting left free.
- Two slots (`--parallel 2 -c 262144`, 5 GB cache, 11.8 GB VRAM): two 800-token writes at once decode at 33
  tok/s each, 62.5 together, against 39 for one alone. A long prompt's prefill holds the other slot's decode
  up, so two long-prompt requests at once gained almost nothing (9.7 vs 9.0 tok/s of output overall).

Launch (128k, q8 KV, profile `qwen4-35b-local`; `serve-iq2s.ps1` in the bench folder does this):

```
D:\llama.cpp\b13368-cu124\llama-server.exe -m C:\Files\Models\Qwen4-35B-A3B-GSQ-RCO-IQ2_S\Qwen4-35B-A3B-GSQ-RCO-IQ2_S-00001-of-00002.gguf --ple C:\Files\Models\Qwen4-35B-A3B-GSQ-RCO-IQ2_S\Qwen4-35B-A3B-ngram-Q8_0.gguf --load-mode dio --lazy-mode on -ngl 99 -fa on -ncmoe 40 --moe-cache-mib 6656 -c 131072 -ctk q8_0 -ctv q8_0 --parallel 1 --spec-type ngram-mod --jinja --alias qwen4-35b --port 8080 --slot-save-path D:/Files/kc-slots
```

Two slots (profile `qwen4-35b-local-2slots`): the same with `--moe-cache-mib 5120 -c 262144 --parallel 2`.

Since 2026-12-16 this runs llama.cpp b13368 (v1.2.0) with `--load-mode dio`: experts are read with direct I/O
instead of through Windows memory-mapping, which stopped them being evicted and re-read when RAM is nearly full.
IQ2_S: 49.4 tok/s decode on short prompts, 45.3 after a 3.3k-token prompt, prefill 479 tok/s, 11.3 GB VRAM.

First request after a start, 4k-token prompt + 300 tokens out, 2026-12-16 with ~10 GB RAM free:

| Before it | Wall | Prefill |
|---|---|---|
| nothing (cold) | 21.8 s | 272 tok/s |
| 1-token "hi" | 21.0 s | 288 tok/s |
| 64-token reply to a short prompt | 20.9 s | 290 tok/s |
| the same 4k request (warm) | 17.9 s | 377 tok/s |

With the model files in Windows' file cache the first request costs only ~4 s extra. With 1–2 GB free (files not
cached) it took 64 s, so `serve-iq2s.ps1` waits for `/health` and sends the 64-token warm-up before returning
(`-NoWarm` skips it; the result goes to `<log>.warm`). kc itself sets only a 10 s connect timeout on model
requests, never a read timeout, so a slow first request is slow but can't fail.

## As a coding agent

From `D:\Files\Projects\test-project` (spec: a spreadsheet engine package + CLI, scored by 75 hidden tests).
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
