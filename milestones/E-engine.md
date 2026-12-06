# Engine track — fork kairos-engine for Kairos Code

Runs alongside the M-track. The harness talks to any backend through the same API (M1), so it works on
llama-server today and switches to this engine when it's ready.

**Goal: beat llama.cpp on this machine** for Qwen4-35B-A3B, then keep going. Targets to beat (llama.cpp
b13024, measured 2026-12-06, see `docs/model-notes.md`):

| Context | KV | Decode (warm) | First request | Prefill 4k |
|---|---|---|---|---|
| 32k | q8 | 37.3 tok/s | 33.6 | 359 tok/s |
| 128k | q8 | 35.6 | 31.5 | 296 |
| 256k | q4 | 34.3 | 29.3 | 306 |

## Where it lives
`nihilistau/kairos-code-engine` (private, local `D:\Files\Projects\kairos-code-engine`): a clone of
kairos-engine (CUDA engine + Rust sp-daemon, currently tuned for Kairos and Gemma-4-26B-A4B, with Qwen 3.5 / 3.8
support) with full history and kairos-engine as the `upstream` remote. kairos-engine is itself an export of
`engine/` in the private `shannon-prime-kairos`, so fixes flow back there, not to kairos-engine. Kairos keeps using
the original until the fork is better for it too. Fork point and merge policy are in `docs/decisions.md`.

## E0 — Fork and baseline
- Fork, build on Windows, run the existing models and benchmarks. Note which parts (expert offload, GPU expert
  LRU cache, KV handling, server API) carry over as-is.
- A bench script that runs the same workloads as `D:\llama.cpp\bench` so numbers are directly comparable.

## E1 — Qwen4 architecture
- Load the GGUF (including split shards: trunk + separate PLE file).
- Gated DeltaNet linear-attention layers (30) and Qwen sparse-attention layers (10), with their recurrent / KV
  state; 256-expert MoE, 8 active; the per-layer n-gram embedding table (PLE/engram); the MTP block optional
  (it didn't pay off on the 2060, so later).
- Correctness first: logits match llama.cpp on a fixed prompt set within tolerance; perplexity on a small text
  set matches.

## E2 — llama.cpp parity
- Settings equivalent to the winning llama.cpp config: experts in RAM per layer (`-ncmoe`), GPU expert cache
  with size and CPU-share options, lazy/streamed PLE reads from any drive (Optane), mmap loading, KV quant
  (q8/q4), flash attention, context up to 256k.
- Server: OpenAI chat + Anthropic messages, streaming, tool calls with chat templates, grammar / JSON-schema
  constrained output, reasoning on/off and budget, prompt-prefix cache reuse, slot save/restore.
- Fails cleanly on VRAM overflow (no silent sysmem spill).

## E3 — Strata-style features
- Build profiles packaged with the model (Compact / Balanced / Ultra style): per-tensor quant choices, expert
  placement, PLE format and placement decided at build time for this hardware.
- PLE I/O modes (locked in RAM, mmap, direct/streamed) actually selectable per drive, plus prefetch.
- Auto-tune: measure the machine (VRAM, RAM, drive speeds) and pick cache sizes and placement, recording why.

## E4 — Beat llama.cpp
- Profile and optimise for the 2060 (SM75): expert-cache policy (frequency-aware, prefetch from router
  logits), fused kernels for the DeltaNet path, overlap of PCIe uploads with compute, prefill batching.
- Done when decode and prefill beat every row of the table above at equal or better quality, and the harness's
  `kc eval` runs at least as well as on llama-server.

## E5 — Make it the default
- Kairos Code's local profile points at the engine; llama-server stays as a fallback profile.
- Port the wins back upstream to kairos-engine where they help Kairos.
