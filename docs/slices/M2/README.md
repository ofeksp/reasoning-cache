# M2 slices: Model clients + budget

Order: 01 → (02 → 03) ∥ 05 → 04 → 06 (06 waits for M1's `Embedder` trait on `main`).

| # | Slice | Depends on | Security review |
|---|---|---|---|
| 01 | [Wire types + role config](01-wire-types.md) | – | no |
| 02 | [Price table + cost](02-pricing.md) | 01 | no |
| 03 | [Budget guard + ledger](03-budget-guard.md) | 02 | yes (the money gate) |
| 05 | [Record/replay transport](05-record-replay.md) | 01 | yes (secrets in fixtures) |
| 04 | [HTTP transport + guarded client](04-http-client.md) | 01, 03, 05 | yes (network, API key) |
| 06 | [EmbeddingGemma 2 ONNX backend](06-onnx-embedder.md) | M1 slice 01 merged | yes (downloads) |

API shapes were taken from the Claude API docs (2026-11, `anthropic-version: 2026-10-21`),
not from memory. Decisions D14–D19 in `docs/ARCHITECTURE.md` belong to M2.
