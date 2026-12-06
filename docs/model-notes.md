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
D:\llama.cpp\b13024-cu124\llama-server.exe -m J:\Qwen4-35B-A3B-Uncensored-AD-IQ4_XS-trunk.gguf --ple F:\llama-ple\Qwen4-35B-A3B-Uncensored-AD-PLE.gguf --load-mode mmap --lazy-mode on -ngl 99 -fa on -ncmoe 40 --moe-cache-mib 5120 -c 262144 -ctk q4_0 -ctv q4_0 --parallel 1 --jinja
```

## As a coding agent

(Filled in from the test-project benchmark.)
