# Quality slices: simplicity, reuse, design

A refactor track the user asked for on 2026-11-23, run before the M4 integration review.
Source: `docs/reviews/quality-2026-11-triage.md` (findings, verified/Codex status, my calls on
conflicts) and the raw passes in `docs/reviews/quality-2026-11-codex.md`, reviewed at `c071ad46`.

Rules for every slice here:
- **Behaviour-preserving** except for the group A bug fixes, which each get a regression test
  that fails before the fix. No new features, no public-format changes (WIT, manifest, replay
  fixtures, ledger) unless the slice lists it.
- Findings marked **Codex** in the triage are candidates: the lead confirms each one against the
  code before it goes into the spec, and drops it with a one-line reason if it doesn't hold.
- About 400 production lines per slice; split if larger. Refactors are a net line reduction,
  and the PR states the before/after line counts for the touched files.
- Parallel leads only in different crates (`docs/ORCHESTRATION.md`, Manager), 3 at most.

## Wave 1 (parallel, disjoint crates): done, PRs #116, #117, #118

| # | Slice | Crates | Triage items | Reviewers |
|---|---|---|---|---|
| 01 | arc-build: reply-parser panic, one root-text cap rule, Phase 5 checked candidate, no plan re-validation per function | arc-build | A1, A2, B1, B8 (build_attempts docs) | tests, rust, security, spec |
| 02 | arc-llm: strict UTF-8 success bodies, run latch on the client, single-match attempt settlement, JSON scanner out of `replay.rs`, one `TokenUsage` | arc-llm | A3, B4, B2 (`TokenUsage` only) | tests, rust, security |
| 03 | arc-host + guests + clean-targets: race-free cache-lock test, admit a payload once, `InvocationStats` in `HostState`, guest `?` on SDK errors, WIT `limit` comment, `clean-targets` option combinations | arc-host, guests, wit (comment only), scripts/clean-targets | A4, A5, B5, B8 (WIT) | tests, rust, security |

## Wave 2: done, PRs #122, #123, #124, #126, #129 (05a), #130 (05b)

Order: 04, 06 and 08 in parallel (disjoint crates); then 07; then 05 last (split into 05a/05b at spec review), so it reworks tests
after the refactors that change them.

| # | Slice | Crates | Triage items |
|---|---|---|---|
| 04 | `Layer` stores `FlatIndex<Entry>`, `Embedding` as `Arc<[f32]>`, `FunctionRegistry` alias, consuming frame entry, arc-core doc drift | arc-core, arc-embed, arc-host (registry, dispatch) | B3, B8 (core docs) |
| 05 | Test infrastructure: committed CLI replay fixtures written through `RecordingTransport`, `arc-build` `test_support` and a narrower nextest build group, host fixture reuse, shared fake embedders and ledger readers | tests across crates | B6 |
| 06 | scripts: one env-reset helper, opt-profile policy as a Rust test, `gate-linux` guest programs as files | scripts | B7 |
| 07 | One owner per shared contract: component filename, token-nesting walk, capped read, request byte count | arc-host, arc-build, arc-llm, arc-embed, arc-cli | B2 (rest); approved by the owner 2026-11-23 (cross-crate design) |
| 08 | Secret scan also covers the text `decode_response(..).text()` rebuilds (closes the D50 (b) split-secret exclusion from #117) | arc-llm | PLAN Follow-ups |

## Outcome (2026-11-24)

All slices merged; no D-numbers used. Line-count exceptions the manager accepted: 07 +71
production lines (shared modules plus the bounded reuse `previous` fix; a compacted -4 version
was rejected for clarity); 05b +111 test lines (committed CLI fixtures' generator, writer and
guards), production unchanged. Remaining follow-ups are in `docs/PLAN.md`.
