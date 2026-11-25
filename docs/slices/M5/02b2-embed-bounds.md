# Slice 02b2: embedding bounds inside guest `do`/`load` (M5)

**Branch:** `m5/02b2-embed-bounds` **Depends on:** none in code. The defaults were set from M5/05's measurements of
EmbeddingGemma's cost per call and its bytes-to-token ratio.
**Merge order:** whichever of 02b and 02b2 merges last carries A7 (lifting 02a's A10), per the
manager's decision of 2026-11-24.
**Classification:** code; paper semantics or money: money no; sandbox, generated code, network,
secrets, money or `unsafe`: **yes** (host work that guest code can trigger)
**Reviewers:** security, rust, tests, spec, codex (round 1)
**Size:** about 120 production lines, in `arc-host` only: `src/engine.rs` (`HostConfig`), the
embedder call sites (`src/dispatch.rs`, `src/imports.rs` and the `load` primitive), `src/exec.rs`
(the invocation's embedding budget). No `arc-build`, `arc-cli` or `arc-embed` edits.

**One-way door:** no.

**Decision:** D60 e (amends D29 and D51).

## Goal
Generated code must not be able to make the host embedder run for minutes. Today the only bounds
on guest-triggered embedding are D29's additions: `max_embed_calls` (4,096) and `max_embed_bytes`
(16 MiB of text per invocation). The guest's time and fuel limits stop at host calls. With the
real EmbeddingGemma (M5/05), a single call can take minutes.

## Paper reference
§2.1 (`load` searches the context by embedding), §2.2 (`do` resolves its callee by
description). The paper sets no limits on these. They are this project's (D29, D51).

## Acceptance criteria
- [ ] A1. **Per-text cap tied to the model.** Every text guest work hands to the embedder is
  refused over a per-text byte cap before the embedder runs. That covers `load`,
  `outputs.load`, `store`, `do`'s description resolve, and `do`'s payload keys,
  each key text of the batched call included. The refusal uses the existing error family and
  names the limit; nothing is truncated silently by the host. Today that cap is
  `max_text_bytes` (64 KiB). Its default (or a separate embedding cap, if it must differ) is set
  so that a text at the cap fits the model's context, from the M5/05 lead's measured bytes-to-token
  ratio. Calibrated after review round 1 from the M5/05 lead's measurement (D60 e). Texts under the cap that the
  tokenizer still truncates are recorded in D60 e.
- [ ] A2. **Embedding time budget.** Host-import time is excluded from the guest-time budget
  (D29), so the total wall time of embedder calls in one invocation (the whole `do` tree) gets
  its own budget, `HostConfig::max_embed_time`, on the pattern of `max_primitive_time`. It is
  checked before **each embedder call**, including each batch of a batched key embedding, so no
  call or batch starts once it is spent. It is also checked after each call: an invocation whose
  embedder time has passed the budget fails, even when the over-budget call was its last one
  (amended after review round 1). Only time spent in the embedder counts, not registry work that
  makes no embedder call. Past the budget, the invocation fails with an error that
  arc-build already treats as caused by the guest's code (the guest timeout, or a variant
  `run_feedback` feeds back), so a slow embedder costs a Phase 5 attempt; that is accepted. If a
  new error is needed and arc-build's classification would have to change, the implementer stops
  and tells the lead.
- [ ] A3. **Worst case.** D60 e records the measured time of one embedder call on a text at the
  A1 cap with the real model (from M5/05; recorded in D60 e), and so A2's overshoot:
  one call (one batch) past the budget. The `max_embed_time` default is set from it. It is not testable on
  the fake; it is a recorded measurement.
- [ ] A4. Zero values are refused by `HostConfig::validate`. `max_embed_calls`, `max_embed_bytes`
  and D51 memory are unchanged, and D60 e says whether their defaults still make sense with the
  measured per-call cost.

## Bounds
- An embedder call in progress cannot be interrupted. Its time is bounded by A1's cap times the
  measured rate (A3, a measurement). The fake-embedder test shows no further call starts.

## Validation rules for model output
- Text handed to the embedder from guest calls: at most the A1 cap per text, refused with an
  error naming the limit.

## Tests to add first
All on the fake embedder, made slow or counting.
- A1: for each call site (`load`, `outputs.load`, `store`, the `do` resolve,
  the `do` keys), text at the cap passes and one byte over is refused with zero embedder calls.
- A2: with a slow fake, the budget is spent across several calls in a `do` tree. The
  invocation fails with the guest-caused error, and a counting fake shows no call started after
  the budget. arc-build classifies it as feedback (an existing `run_feedback` test, or a new one
  in arc-host's terms).
- A4: zero values are refused.

## Platform-specific tests
none

## Out of scope
- Interrupting an embedder call in progress.
- Wiring the real embedder (M5/05).

## Alternatives considered
n/a (not a one-way door).

## Spec review
`reviewer-spec` on `8a1d6e1adc48a9968ba851cfe3c7a4b784e8704e`: 0 blockers, 3 majors, 4 minors
(https://github.com/ofeksp/reasoning-cache/pull/161#issuecomment-7146931046). Changes:
- A2 now names its own clock: a per-invocation embedding time budget, because host-import time
  is outside the D29 guest budget. Its error class must be one arc-build already feeds back.
- A1 is per text, the batched key call included, built on the existing `max_text_bytes`.
- All six call sites are listed.
- The defaults are marked uncalibrated, and A3 is a measurement, not a fake test.
- A slow embedder costing a Phase 5 attempt is accepted explicitly.
