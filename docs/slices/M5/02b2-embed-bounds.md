# Slice 02b2: embedding bounds inside guest `do`/`load` (M5)

**Branch:** `m5/02b2-embed-bounds` **Depends on:** none in code. Numbers come from M5/05 (the
measured EmbeddingGemma cost per call and the model's context).
**Merge order:** whichever of 02b and 02b2 merges last carries A7 (lifting 02a's A10), per the
manager's decision of 2026-11-24.
**Classification:** code; paper semantics or money: money no; sandbox, generated code, network,
secrets, money or `unsafe`: **yes** (host work that guest code can trigger)
**Reviewers:** security, rust, tests, spec, codex (round 1)
**Size:** about 120 production lines, in `arc-host` only: `src/engine.rs` (`HostConfig`), the
embedder call sites (`src/dispatch.rs`, `src/imports.rs` and the `load` primitive), `src/exec.rs`
(the invocation deadline). No `arc-build`, `arc-cli` or `arc-embed` edits.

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
- [ ] A1. **Per-call text cap.** One embedder call from guest work (`do` resolving a
  description, `do` keys, `load`) refuses text over `HostConfig::max_embed_text_bytes`. The
  default is tied to the real model's context, using the M5/05 lead's measured number. The
  refusal comes before the embedder runs, as the existing D29 refusals do (the same error
  family, naming the limit). It is never truncated silently.
- [ ] A2. **Deadline covers embedding.** The invocation's D29 wall-time deadline counts time
  spent in embedder calls: no embedder call starts once the deadline has passed. An invocation
  whose embedder time takes it past the deadline fails with the existing timeout error (the
  guest's code caused it, so arc-build's existing classification applies unchanged), not later
  than the end of the call in progress.
- [ ] A3. **Per-call worst case.** D60 e records the measured worst-case time of one call at
  `max_embed_text_bytes` with the real model (from M5/05), and so the effective overshoot of A2.
  The defaults keep that overshoot within the D29 deadline's order of magnitude, or D60 e says
  why not.
- [ ] A4. Zero values are refused by `HostConfig::validate`. Existing limits (`max_embed_calls`,
  `max_embed_bytes`, D51 memory) are unchanged, and D60 e says whether their defaults still make
  sense with the measured per-call cost.

## Bounds
- One embedder call in progress cannot be interrupted. Its time is bounded by A1's cap times
  the measured per-call rate (A3), with a test on the fake embedder (a slow fake) showing no
  further call starts.

## Validation rules for model output
- Text handed to the embedder from guest calls: at most `max_embed_text_bytes` per call (A1),
  refused with an error naming the limit.

## Tests to add first
All on the fake embedder, made slow or counting.
- A1: text at the cap passes; text one byte over is refused, and the embedder is never called.
  The test covers each call site: description, key and `load`.
- A2: with a slow fake embedder, an invocation whose embedding passes the deadline fails with the
  timeout error. No embedder call starts after the deadline (a counting fake).
- A4: zero values are refused.

## Platform-specific tests
none

## Out of scope
- Interrupting an embedder call in progress.
- Wiring the real embedder (M5/05).

## Alternatives considered
n/a (not a one-way door).

## Spec review
(to be filled)
