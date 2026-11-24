# M5 slices: invocation + MVP

Milestone row and binding inputs: `docs/PLAN.md` (M5 row, "M5 spec decisions", "Post-M4 design
review"). Order (post-M4 design review): after the M4 cleanup (15a, 15b), three parallel tracks in
different crates, then the Q6 spike, then invocation, then calibration and the MVP e2e.

Only slice 01 has a spec yet. The other rows are the manager's order as of 2026-11-24; their
numbers and splits are provisional until their leads write the specs.

| # | Slice | Crates | Depends on | Reviewers |
|---|---|---|---|---|
| 01 | [Real embedder: EmbeddingGemma v1 on candle](01-real-embedder.md) (D33, D59) | `arc-embed`, `scripts/fetch-model.sh`, `config/` | none (parallel with the M4 cleanup) | tests, rust, security, spec, codex |
| — | Container build environment (Q5, M4 entry conditions 2/5, triage C4, C6, D52 i(3)) | `arc-build` | M4/15b | per its spec |
| — | Schema-enforced replies (`output_config.format`; amends D37) | `arc-llm` | M4/15b | per its spec |
| — | `live-lite` gate (Haiku, about $0.25 per run, user-started only) | `arc-llm`, `scripts/` | schema-enforced replies | per its spec |
| — | Wire the real embedder into `arc` (follow-up of 01) | `arc-cli` | 01, M4/15b | per its spec |
| — | Q6 live spike (manager, with the user's go and figure) | none | `live-lite` | n/a |
| — | IS1–IS4 and gated `serve()` with S fallback (top-2 scores and margin logged) | `arc-build`/`arc-cli` | Q6 | per its spec |
| — | Dev-set calibration of the IS1 threshold (D8) and `e2e_mvp` on replayed fixtures | tests, fixtures | IS1–IS4 | per its spec |
