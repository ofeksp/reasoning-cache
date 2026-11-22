# Slice 12: embedder and similarity fixes (M4)

**Branch:** `m4/12-embedder-similarity` **Depends on:** none (main at b2f5860)
**Classification:** code; paper semantics or money: yes (§2.1 `load` threshold and registry
`resolve`, D12/D13; no paid calls); sandbox, generated code, network, secrets, money or `unsafe`:
yes (the ONNX loader gate: model files and a native library loaded into the process, D3 notes)
**Reviewers:** tests, rust, security
**Size:** about 150 production lines, excluding tests and docs. Crates: `arc-embed`, `arc-core`
only. Slices 06 (arc-build, arc-host) and 10 (arc-llm) run in parallel: this slice must not
need any edit in `arc-host`, `arc-build`, `arc-llm` or `guests/`.

## Goal
Close the embedder and similarity findings of the cross-vendor Codex review of M1–M3:
`docs/reviews/M1-triage.md` groups 1 and 4 (M2, m3, m4, m5, m6; m2 as a recorded limitation) and
`docs/reviews/M2-triage.md` B3, M9, M10, M12, m4. The triage entries are binding: each names the
evidence (scratch values, file:line) and the fix.

## Paper reference
§2.1 (`load`: top-down search with a similarity threshold; the function registry and `do`
dispatch), §2.2.2 (entry-point registry, IS1), §3.4 (EmbeddingGemma, flat cosine index). The paper
gives no threshold and no rounding rule; D8/D12/D13 make them configurable. Decision **D49**
(proposed) records this slice's choices.

## Acceptance criteria

**A. ONNX backend disabled (B3, M10, M2-triage m4; D33).**
- [ ] A1. With the `onnx` feature on, `GemmaEmbedder::from_dir` always fails with a dedicated,
  matchable "backend disabled" error (a typed variant, not a `Backend(String)` the caller has to
  parse) that names D33/D49 in its message. It refuses **before** opening or reading any file in
  the model directory and before loading the ONNX Runtime library or creating a session, whatever
  the directory holds (including a FIFO) and whatever digests the config pins. Validation of the
  config itself (dimension, batch limits) may still report its own error first.
- [ ] A2. No other public path in `arc-embed` reaches ONNX Runtime library loading or session
  creation. The `onnx` feature still compiles and passes clippy `-D warnings` and the tests under
  `--all-features`; the crate-private loader, checksum, tokenizer and pooling code stays tested by
  its existing unit tests (moved to call the private functions where they went through
  `from_dir`), so the candle slice can reuse it. Code that becomes unreachable from public paths
  is kept, not deleted: silence `dead_code` on the smallest scope with a reason naming D49 (a
  scoped `#[expect(dead_code, reason = ...)]`/`#[allow]`), not crate-wide. `GemmaEmbedder`, its
  `embed`/`with_purpose`/`config` and `GemmaConfig` stay public (no downstream breakage); they
  simply cannot be constructed into a working embedder.
- [ ] A3. The `#[ignore]` tests that need real weights or ONNX Runtime no longer claim to test a
  working backend: they either assert the disabled error or say in the ignore reason that the
  backend is disabled by D49.
- [ ] A4. Crate docs (`lib.rs`, `Cargo.toml` feature comment, `GemmaEmbedder` docs) say the
  backend is disabled until the candle backend (D33) replaces it.

**B. Similarity numerics (M1-triage M2, m3, m5, m6).**
- [ ] B1. One shared threshold rule decides "score meets `min_score`" for both `Layer` (and so
  `Context::load` and `outputs.load`, D12) and `DescriptionRegistry::resolve` (D13). It is
  inclusive with a small fixed tolerance, documented as a constant in D49 and in the doc comments
  of both thresholds, so that a score a few f32 ULPs below the threshold counts as a hit. The
  triage values must hit: `FakeEmbedder::new(768)`, `"length apples"` vs `"side length"`
  (0.49999997) at threshold 0.5, and a two-token self-match (0.99999994) at threshold 1.0. A score
  clearly below the threshold (at least 1e-4 below) is still a miss, and a NaN score never hits.
  No other code compares a similarity score with a threshold.
- [ ] B2. The tolerance does not change top-down semantics (D12: first layer with any hit wins)
  or tie-breaking (D13: earlier registration wins); the existing tests for those two rules pass
  unchanged. Two existing boundary tests intentionally change, because they assert that the next
  f32 above a score misses: `threshold_is_inclusive_at_context_level` (context.rs ~1039) and the
  registry's `sample(best.next_up())` miss (registry.rs ~417). Their miss case moves to a
  threshold at least 1e-4 above the score; they stay the per-caller kill tests for B1.
- [ ] B3. `arc_embed::cosine_similarity` accumulates in f64 and returns `None` when any input
  component is non-finite or the result is not finite, in addition to the existing `None` cases.
  `[1e20]·[1e20]` gives `Some(1.0)` (was `Some(NaN)`); `[1e-30]·[1e-30]` gives `Some(1.0)` (was
  `None`). The result stays in `[-1, 1]`.
- [ ] B4. `FakeEmbedder` (its real `embed` path, not only a helper) counts token hits per bucket
  exactly as integers and converts to f32 once, so its output does not depend on token order however many tokens a text has. Existing
  fake vectors for ordinary texts are bit-identical to today's (registry and context tests keep
  their scores).
- [ ] B5. The deep-hit test (`arc_core::context::tests::query_embedded_once`, "one embed call for
  a deep hit") uses upper-layer descriptions that do not match the query, and asserts the hit's
  layer and value, so it fails if the hit came from the wrong layer.

**C. API and bounds hygiene (M1-triage m4, M2-triage M9, M12).**
- [ ] C1. `Context::exit` with a frame from another context gives the frame back to the caller
  in the error, so the owner context can still exit it; the other context's stack is unchanged.
  The extended test exits the returned frame from its owner successfully.
- [ ] C2. The Gemma prepare path never allocates a per-text string longer than the tokenizer's
  input byte cap on the prefixed string (today applied after the copy, tokenize.rs:77-87), plus at
  most one char, however long the input text: the text is cut before the copy to the largest char
  boundary within `cap - prefix.len()` (saturating at 0). The tokens produced are identical to
  today's for texts both below and above the cap. The prefix is trusted operator config
  (`GemmaConfig`), so it is not itself bounded here.
- [ ] C3. `tempfile` becomes a dev-dependency of `arc-embed` via `tempfile.workspace = true`.
  ONNX tests that create directories or files use a private `tempfile::TempDir` (mode
  0700, unpredictable name, removed on drop) instead of `temp_dir()` + pid; no test in `arc-embed`
  uses a predictable shared temp path.

**D. Decisions.**
- [ ] D1. D49 (proposed) in `docs/ARCHITECTURE.md` records: (a) the disabled backend and why the
  external-data gate, the `ort` first-init identity (M10) and the FIFO read (m4) are moot until
  the candle slice; (b) the tolerance constant and the shared rule (amend D12 and D13 with a
  pointer); (c) f64 raw cosine; (d) `ForeignFrame` returns the frame; (e) the bounded prefix copy.
- [ ] D2. D33 notes are amended: the ONNX backend is disabled by D49 now; the candle loader
  carries over the rules that are not ONNX-specific, plus the M2-triage m4 rule (open model files
  non-blocking and check through the handle that each is a regular file before reading) and the
  M9 bound.
- [ ] D3. D21 records M1-triage m2 as a known limitation: one embedder handle serves both
  register/store and resolve/load, so the asymmetric prompts D21 keeps configurable cannot be used
  per side; fix (document/query methods on the trait, or paired handles) deferred until asymmetric
  prompts are wanted. Not implemented here.

## Bounds
- Per-text prefix copy in the Gemma prepare path: bounded by prefix length + the tokenizer's input
  byte cap, tested by the C2 test.
- None excluded otherwise.

## Validation rules for model output
n/a (no model output is parsed).

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants <n>` survivor killed, or a hand-made
mutant shown in the PR).
- `arc_embed` gemma tests: `from_dir` returns the disabled error for an empty dir, a dir with
  valid pinned files and a dir containing a FIFO (Unix), without blocking (A1).
- `arc_core` layer and registry tests: the two triage boundary cases hit (B1); a score 1e-4 below
  the threshold misses; one test per caller, so removing the tolerance from either fails a test.
- `arc_embed::tests`: the 1e20 and 1e-30 cases, a NaN and an infinity component give `None` (B3).
- `arc_embed` fake test: order invariance with counts the f32 accumulator could not represent
  exactly (B4; a test of a crate-private counting helper is fine if a full text would be too slow,
  provided `embed_text` uses that helper), plus a small full-text test through `embed` (e.g. signs
  that cancel in one order) so a mutant of the real path is caught.
- `arc_core::context::tests::query_embedded_once` fixed (B5); the foreign-frame test extended
  (C1).
- gemma prepare test: a text far over the byte cap gives the same tokens as its cap-length
  prefix and the prepared string length is bounded (C2).

## Platform-specific tests
- The FIFO case (A1) is Unix-only (`#[cfg(unix)]`); macOS evidence from `gate test` is enough,
  since the refusal happens before any file access. No Linux-only paths: `gate-linux` optional.

## Out of scope
- Host lookup budgets, borrowed `load`, descriptions charged to the return budget, chunked
  `from_map`, embed-calls × dim cap (slice 13).
- Store registration order across reload (M1-triage M1, slice 07).
- The candle backend itself and removing the `ort` dependency (D33 backend slice, M5).
- Changing `Embedding::dot`'s accumulation (the triage notes f64 there does not fix B1).
- Paired document/query embedding (D21 limitation only).

## Spec review
One `reviewer-spec` pass (lead's worktree, 2026-11-22): 0 blockers, 2 majors, 4 minors. Fixed:
the two existing boundary tests that the tolerance must change are named (B2); dead-code handling
of the disabled backend is stated (A2); `tempfile` dev-dependency (C3); the C2 cut point and the
trusted prefix; B4 must go through the real `embed` path. Not changed: D49 is the number the
manager's brief assigns (D46/D47 reserved by slice 06, D48 by slice 10).
