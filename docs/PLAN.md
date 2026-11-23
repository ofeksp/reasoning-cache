# Plan

The manager owns this file. Each milestone gets one lead (see `ORCHESTRATION.md`).
Status: `todo` · `in-progress (lead: <name>)` · `review` · `done`.

## MVP target (end of M5)
One seed problem and its problem class, end to end:

| Item | Purpose |
|---|---|
| 1 seed question (GSM8K-style word problem) | S solves it, B builds the cache (construction) |
| 2–3 hand-written variants: reworded, different numbers, both | must **hit** the cache: IS1 match + T parameter extraction + correct answer (the actual point of ARC) |
| 1 unrelated question | must **miss** and fall back to S |

Then grow: 5 seeds × 3 variants (M6), then a GSM8K/MATH-500 subset, then perturbation
generation by G with judges J (paper §evaluation).

## Budget
API spend for the demo: **≤ $200/month** (agents are on a subscription and don't count).
Rough cost at list prices (Opus 5.5 $4/$20 per MTok; Haiku 5.5 $0.10/$0.50 for prompts
≤100K):
- S solve, ~5K output tokens with thinking: ≈ $0.10
- B build, the paper reports 12–84× the source cost: ≈ $1–8 per seed
- T invocation: well under $0.01
- MVP live run (1 seed + variants): ≈ $2–10. Grown set (5 seeds): ≈ $10–45.

So the budget allows a handful of live runs a month. Everything else runs on replayed
fixtures for $0. The M2 budget guard enforces it.

| # | Milestone | Outcome | Status |
|---|---|---|---|
| M0 | Initial setup | Workspace, lints, gates, hooks, CI, docs | done |
| M1 | Runtime core | `Value` type, Context layer stack, description registry, `Embedder` trait + fake, flat cosine index | done (PRs #3 #5 #8 #10 #12 #13 #15 #16 #20; handoff `docs/handoffs/M1-final.md`) |
| M2 | Model clients + budget | Anthropic client (Messages API, extended thinking, prompt caching), record/replay fixtures, **budget guard** (per-run cap + monthly ledger, hard fail before a call would exceed it), role config; EmbeddingGemma 2 ONNX backend (superseded by D33) | done (PRs #4, #7, #14, #18, #19, #27, #36; handoff `docs/handoffs/M2-end.md`) |
| M3 | Cache execution host | D5 decided: wasm components in `wasmtime`; host primitives; run a hand-written cache end-to-end | done 2026-11-21 (handoff `docs/handoffs/M3-end.md`) |
| M4 | Builder pipeline | B's 5 construction steps (§2.2.1) with the implement → run → judge (J) → fix loop (max-iteration and cost caps) and the static narration check; root-level validation Stage 1 (correctness) + Stage 2 (N extraction round-trips); entry-point registration of template + original input | in progress (slices: `docs/slices/M4/README.md`) |
| M5 | Invocation + MVP | EmbeddingGemma v1 `candle` backend replacing the ONNX one (D33; weights download needs the user's OK); IS1–IS4, gated `serve()` with S fallback; **MVP e2e** (above) as an `e2e_mvp` test on replayed fixtures. Prerequisite: container build environment (Q5, M4 entry conditions 2/5) before the first live B run | todo |
| M6 | Evaluation | Per-sample → master cache merge (§3.4, needed for >1 seed); grown set; SAcc, CAcc, fidelity, Build×/Savings× report; then perturbations (G + 2-judge committees, unanimity) | todo |
| M7 | Stretch | Compilation mode; T fine-tuning; Batch API for eval (50% off) | todo |

Dependencies: M1 → M3 → M4 → M5 → M6. M2 runs in parallel with M1 (different crates).

**Quality track (user, 2026-11-23):** a whole-repo review for simplicity, reuse, design and
Rust quality (`docs/reviews/quality-2026-11-triage.md`) runs as slices `docs/slices/quality/`
before the M4 integration review. Wave 1 done (01 #116, 02 #117, 03 #118); wave 2: 04, 06, 08 in
parallel, then 07, then 05.

## Follow-ups
Confirmed findings deferred out of a slice (`docs/ORCHESTRATION.md`, Slice cycle step 5). The
manager adds a row when it approves the deferral; the milestone-end integration review schedules
them. A sixth open row mid-milestone triggers a cleanup slice.

| Finding | Source | Why deferred | Target |
|---|---|---|---|
| Pre-push gate can be dodged: prek hands the hook only the first pushed ref, skips files missing from the working tree, and the hook's `files` filter skips non-Rust pushes, so a multi-ref push or a non-Rust change pushes without `gate test` (`merge-pr`'s `gate full` on the exact head still covers merges). | Slice tooling/03 (PR #113) security + Codex 2 | Pre-existing, not introduced by #113 | A tooling slice on hook robustness |
| `git-env-isolation.test.sh` checks only `GATE_SCRIPT_FAILED_DIR` stays unused; nothing tests that each script test that starts an inner gate/`gate-pr`/`merge-pr` clears the other `GATE_*`/`MERGE_PR_*`/`PRE_COMMIT_*`/cargo target variables itself (the pool strips them centrally, which is tested). Patch in reviewer-tests' #113 comment 7103998762. | Slice tooling/03 (PR #113) reviewer-tests minor | Minor; central stripping already covers gate runs | Next tooling slice |
| Guest fixtures in `guests/gsm8k/` keep their own `err` helpers instead of `?` on SDK errors: arc-build tests patch those sources by exact string replacement. | Slice quality/03 (PR #118) lead | Needs the arc-build test fixtures changed first | quality/05 |
| After a failed reuse, the `previous` B sees on the next try is not measured against `max_reply_bytes` (still bounded by `max_text_bytes`, ~6 KiB at defaults). Test outline `previous_reuse_is_bounded_as_sent`. | Slice quality/01 (PR #116) Codex major → minor | Pre-existing | quality/07 or the next arc-build slice |
| Secret split across two `text` blocks with another block's nested `text` between them still records (known exclusion in D50 (b)). Fix: also scan `decode_response(..).text()`. Repro in reviewer-security's #117 comment 7109878808. | Slice quality/02 (PR #117) reviewer-security major | Pre-existing on main; not adjacent strings, so the per-level fix can't see it | quality/08 |
| `clean-targets.test.sh` B7 (a) gives clean-targets 5 s to finish after its hold dir goes away; it failed a `gate full` while two gates and a mutants run shared the machine. | merge-pr of #116 (first try) | Timing flake, passed on retry | quality/06 |
| Script-test phase is near its 150 s budget (136 s on #113's final head, 148-189 s under load); `clean-targets.test.sh` alone is ~110 s. Split it if the phase drifts back over. | Slice tooling/03 (PR #113) A3 | Target met on the final head | Next tooling slice, if A3 drifts |
