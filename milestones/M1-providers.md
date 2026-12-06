# M1 — Talk to models

## Scope
- Provider trait: streaming chat with tool definitions and tool calls, cancellation, usage
  (prompt / cached / completion tokens) and timing (time to first token, prefill tok/s, decode tok/s).
- Backends: OpenAI-compatible (llama-server, LM Studio, OpenRouter), Anthropic Messages, and a stub for
  the kairos-engine sp-daemon (find its HTTP surface in the kairos-engine repo and note it in decisions).
- Structured tool calls: use JSON-schema / grammar-constrained output where the backend supports it;
  otherwise parse and repair (unclosed JSON, wrong arg names, calls wrapped in text). Count repairs.
- Profiles: loaded from `profiles/*.toml`; select with `--profile`.
- Reasoning control per request: thinking on/off and a reasoning-token budget, mapped to each backend
  (llama-server chat-template kwargs / reasoning budget, OpenRouter `reasoning.max_tokens`, Anthropic
  `thinking.budget_tokens`). When a backend can't cap reasoning, enforce it client-side: stop the stream at the
  budget and re-ask with thinking off and the partial reasoning as context. The benchmark showed why — every
  model given one big spec with thinking on spent its whole 32k output on reasoning and never answered.
- `kc ask "..."` streams an answer and prints a one-line stats footer.

## Done when
- `kc ask` works against the local model and at least one OpenRouter model.
- A recorded fixture test covers tool-call parsing and repair offline.
- The stats footer's prefill/decode numbers match llama-server's own `timings` within a few percent.
