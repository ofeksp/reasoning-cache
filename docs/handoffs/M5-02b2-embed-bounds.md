# Handoff: M5 / 02b2 embedding bounds (2026-11-25)

**Done:** M5/02b2, PR #161 (merged with this handoff). Decision: D60 e.
- Each text that guest work hands the embedder is capped at `max_embed_text_bytes` (2000
  bytes, so it fits the 2048-token context).
- Embedder time per invocation is capped by `max_embed_time` (30 s). The budget is checked
  before and after each chunk of at most 8 texts, and the entry payload's keys are included.
- The defaults come from the M5/05 lead's measurement, recorded in D60 e.

## Next
1. **02b (#159)** merges after this one and lifts the live-build refusal (A7).
2. Follow-ups:
   - Measure the typical bytes-per-token ratio with the real tokenizer. The cap rests on the
     one-byte-per-token worst case, so it doesn't depend on this.
   - The embedding of `Executor::call` payloads belongs to its caller and is outside the
     budget, bounded by D51's 1 MiB.

## Gotchas
- This slice touched arc-core (allowed by the lead): `Context::enter_metered` and the
  `EmbedMeter` trait in `context.rs`, `layer.rs` and `lib.rs`. Metering always wraps the
  context's own embedder.
- The timing tests use wide margins (100 ms delay, 150 ms budget, and a range of calls). The
  first version flaked under load.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host embed_bounds
cargo nextest run -p arc-core
```
