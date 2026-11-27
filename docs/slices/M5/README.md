# M5 slices: invocation + MVP

Milestone row and binding inputs: `docs/PLAN.md` (M5 row, "M5 spec decisions", "Post-M4 design
review"). Order (post-M4 design review): after the M4 cleanup (15a, 15b), three parallel tracks in
different crates, then the Q6 spike, then invocation, then calibration and the MVP e2e.

Slices 01–03 have leads (2026-11-24); `arc-build` is shared by 02 and 03b, so the manager sequences their `arc-build` work. The other rows are the manager's order as of 2026-11-24; their
numbers and splits are provisional until their leads write the specs.

| # | Slice | Crates | Depends on | Reviewers |
|---|---|---|---|---|
| 01 | [Real embedder: EmbeddingGemma v1 on candle](01-real-embedder.md) (D33, D59) | `arc-embed`, `scripts/fetch-model.sh`, `config/` | none (parallel with the M4 cleanup) | tests, rust, security, spec, codex |
| 02 | [Container build environment](02-container.md) (02a, D60; Q5, D40 a/e/f, D55 f/g, D58 b) | `arc-host`, `arc-cli`, `container/`, `scripts/` | M4/15b | security, rust, tests, spec, codex |
| 02b | [Build staging and cancellation](02b-build-staging.md), lifts A10 (A7) (triage C4, C6, D52 i(3); outline in 02's spec) | `arc-host`, `arc-build` | 02a; sequenced with 03 in `arc-build` | per its spec |
| 02c | [Compile watchdog](02c-compile-watchdog.md) around `CacheModule::compile` (deadline + RSS cap, fail closed, no `unsafe`; D55 e, manager decision 2026-11-24). Live builds stay refused until the last of 02b and 02c merges (A7) | `arc-host`, `arc-build` | 02 | security, rust, tests, spec |
| 03 | Schema-enforced replies (`output_config.format`; amends D37; D61) | `arc-llm` (03a), then `arc-build` call sites (03b) | M4/15b | spec, rust, tests, security, codex |
| 04 | `live-lite` gate (Haiku, about $0.25 per run, user-started only) | `arc-llm`, `scripts/` | schema-enforced replies | per its spec |
| 04b | [The manager runs live-lite](04b-live-lite-agent.md) (`scripts/live-lite`, $10/month across runs; D64) | `scripts/`, `arc-llm`, `arc-build` tests | 04 | tests, rust, security, spec, codex |
| 05 | Wire the real embedder into `arc` (follow-up of 01) | `arc-cli` | 01, M4/15b | per its spec |
| 06 | [Q6 live spike](06-q6-spike.md), built here; the run is the user's go, asked by the manager with the figure (D65) | `arc-build` tests, `.config/nextest.toml` | 04, 04b | tests, rust, security, spec, codex |
| 08 | [IS1–IS4 and gated `serve()` with S fallback](08-invocation-serve.md) (D67; sub-slices 08b, 08c, 08d, 08e1, 08e2, 08f1, 08f2, 08a, 08g) | `arc-build`, new `arc-serve`, `arc-cli` | Q6, 07 (tracing) | spec, tests, rust, security, codex |
| 09 | [M5 cleanup](09-cleanup.md) (Follow-ups; 09a `arc-build`, D68; 09b tooling) | `arc-build`, `scripts/`, `.github/` | none | 09a: tests, rust, security, codex; 09b: tests, rust, codex |
| — | Dev-set calibration of the IS1 threshold (D8) and `e2e_mvp` on replayed fixtures | tests, fixtures | IS1–IS4 | per its spec |
