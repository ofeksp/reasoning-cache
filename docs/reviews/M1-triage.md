# Triage: Codex M1 review @ 0036cc3a9c0a

Method: read every cited line on 0036cc3; scratch tests in a detached worktree
(`crates/arc-core/tests/triage_scratch.rs`, now removed) for the cosine boundary, raw-cosine
extremes and the deep-hit test. No network or paid calls.

**Totals: 10 CONFIRMED, 2 PARTIAL, 0 REFUTED.** After re-rating there are 0 blockers, 0 majors,
11 minors and 1 nit. Every Codex "major" is real, or partly real, but the impact in production
(EmbeddingGemma, D29 host caps) is minor.

## Majors as Codex filed them

### M1 Store reload changes the tie winner: CONFIRMED, my severity minor
- `FunctionLibrary.entries` is a `BTreeMap` (arc-build/src/library.rs:46), so `save` writes
  functions sorted by description (store.rs:397). `load` re-registers them in manifest order
  (store.rs:500-503), and entry points are sorted by template (store.rs:587). D13's
  registration-order tiebreak is lost on the round trip. registry.rs:525-531 shows a tie whose
  winner flips with order (FakeEmbedder bag of words).
- Why minor: a real tie needs bit-identical vectors. Gemma gives those only for identical text,
  or for texts that share the first ~16 KiB truncation prefix (D21). Reuse aliases (D41 c) of one
  component tie harmlessly. With the fake embedder used in tests it is deterministic.
- Fix: keep registration order in the manifest. Serialise in registry iteration order (it is
  still deterministic, so "re-saves to the same bytes" holds), or add an `ordinal` field. Amend
  D45 (b). Add a round-trip tie test.

### M2 Cosine rounding at the threshold: CONFIRMED, my severity minor
- Scratch run, FakeEmbedder(768): `"length apples"·"side length"` = 0.499999970 (0x3effffff).
  With the default 0.5, `load` returns the root's value (layer 0), not the callee's.
  Self-similarity of a two-token text is 0.999999940, so `load_min_score = 1.0` misses an exact
  match (`Some` expected, got `None`).
- Code: `Embedding::dot` uses f32 accumulation and clamps only at the top (embedder.rs:125-136).
  Comparisons are strict `hit.score < min_score` (layer.rs:181), and the registry does the same.
- Why minor: the 0.5 default is uncalibrated (D8/D12), and real scores are continuous. Two cases
  still break: threshold 1.0 ("exact only", used in registry tests as `sample(1.0)`), and
  fixtures that sit on exact rational scores.
- Fix: compare with a small tolerance, e.g. `score + 4.0 * f32::EPSILON >= min_score`, in one
  shared helper used by Layer and Registry. f64 accumulation alone does not fix it, because the
  components are already rounded. Document the tolerance in D12/D13 and test both boundaries.

### M3 A refused `load` still deep-clones the value: CONFIRMED, my severity minor
- `Context::load` does `hit.value.clone()` (context.rs:215) before `json_out` checks
  `max_returned_bytes` (imports.rs:791-799). Once the budget is used up, every later `load`
  still clones the whole value. That contradicts the doc for `max_returned_bytes`
  (engine.rs:121-127: "retrying refused reads costs the host no more serialisation").
  `outputs.load` (imports.rs:1145-1160) borrows and does not have the problem.
- Bound: one clone per charged embed call (`max_embed_calls` 4096). Guest-stored values are at
  most `max_stored_bytes` (4 MiB) of JSON; root values are trusted. Each call also pays a Gemma
  embed, which is the same order of cost, so this is roughly a 2x factor, not unbounded.
- Fix: a crate-internal or public `Context::load_ref -> Option<(usize, LoadHit<'_>)>` that the
  host serialises from.

### M4 Index scan is outside the lookup budget: PARTIAL, my severity minor
- True: `FlatIndex::best` does rows×dim work (index.rs:157), and host time is excluded from the
  guest deadline (imports.rs:591), with no host-time cap.
- But rows a guest can add are bounded: stored entries ≤ 1024 (`max_stored_entries`), and
  payload keys are charged one embed call each (dispatch.rs:160 `charge_embeds`) under the same
  4096 cap that also limits loads. The root context and the function registry are built by the
  pipeline (trusted). Worst case is about 2k loads × 3k rows × 768 ≈ 5e9 multiply-adds (~1-2 s).
  The 4096 real embeds a guest is already allowed cost much more.
- Fix: document the bound in D29, and optionally add an aggregate host-time cap. A per-component
  allowance is not needed.

### M5 Native memory of dense embeddings is not accounted: PARTIAL, my severity minor
- True: vectors are not counted against any memory cap (layer.rs:96-110).
- The 256 MiB figure needs `FakeEmbedder` at `MAX_DIM` 65536, which only tests and doctests use.
  No production path builds it. With Gemma (dim ≤ 768) the bound is
  `max_embed_calls (4096) × 768 × 4` ≈ 12 MiB per invocation, plus stored entries.
- Fix: `HostConfig::validate` (or `Executor::new`) refuses `max_embed_calls × embedder.dim() × 4`
  above a cap, so an operator-supplied high-dim embedder cannot exceed it. A one-line check plus
  a test.

## Minors as Codex filed them

### m1 Gemma batch limit turns a valid payload into an abort: CONFIRMED, minor
- `Layer::from_map` embeds all keys in one batch (layer.rs:97). Gemma refuses more than 256 texts
  (gemma/mod.rs:118, 209-214). `enter` maps the error to `HostFault`, which aborts (dispatch.rs:181,
  D31). Admission allows up to 4096 keys.
- Fix: chunk inside `Layer::from_map`, which is atomic because the layer is built before the
  push. Alternatively expose `Embedder::max_batch()` and return a recoverable `Limit`. Only
  bites once Gemma is wired into the host.

### m2 One embedder handle cannot do D21's asymmetric prompts: CONFIRMED, minor (latent)
- Registry and Context hold one `Arc<dyn Embedder>` for both register/store and resolve/load
  (registry.rs:160,182; context.rs:203). `GemmaEmbedder::embed` uses `self.purpose`
  (gemma/mod.rs:355).
- With the symmetric default (D21) there is no effect. It only bites if someone configures the
  asymmetric prompts D21 says "stay configurable".
- Fix: `embed_document`/`embed_query` on the trait, defaulting to `embed`, or paired handles.
  This is a cross-crate API change: defer until asymmetric prompts are actually wanted, and note
  it in D21.

### m3 Raw `cosine_similarity` overflows and underflows: CONFIRMED, minor (nit-level)
- Scratch run: `[1e20]` gives `Some(NaN)`, `[1e-30]` gives `None` (lib.rs:36-48).
- The only caller is a test (embedder.rs:239). It is public API, though.
- Fix: accumulate in f64 and return `None` on non-finite input, or make it `#[doc(hidden)]` or
  test-only.

### m4 `ForeignFrame` consumes the only exit handle: CONFIRMED, minor
- `exit(frame)` returns `Err(ForeignFrame)` after taking ownership (context.rs:282-285). `Frame`
  is neither Clone nor Copy, and there is no other pop API (context.rs public methods), so the
  owner context is stuck above its root.
- The host never uses two contexts, so production is not affected. It is still an API misuse
  trap.
- Fix: `ForeignFrame(Frame)`, or return `Result<Layer, (ContextError, Option<Frame>)>`. Extend
  the test (context.rs:711).

### m5 The deep-hit test hits the wrong layer: CONFIRMED, minor (test)
- Scratch run, dim 256: `"unrelated thing 0"` scores 0.6667 against `"unrelated thing 1..4"`, so
  the top non-empty layer ("…4") wins at 0.5 (context.rs:596-611).
- Fix: use disjoint upper descriptions and assert `layer == 1` and the value.

### m6 Fake's word-order invariance breaks past 2^24 tokens: CONFIRMED, nit
- f32 bucket counts (fake.rs:59) stop distinguishing consecutive integers at 2^24. That needs a
  text of more than 16M tokens, which only a test embedder sees (the host caps text at 64 KiB).
- Fix: count in `i32`/`i64`, then convert. Trivial; fold into the numerics slice.

### m7 Returned descriptions are charged to no byte budget: CONFIRMED, minor
- `load` and `outputs.load` copy `hit.description` into the response, but only the value goes
  through `json_out`/`returned` (imports.rs:801, 1155). The M3-end note (M3-end.md:80) says it is
  "bounded by `max_import_arg_bytes`". That is wrong: that cap counts the query, not the matched
  description.
- Real bound: description ≤ `max_text_bytes` (64 KiB) per load × 4096 ≈ 256 MiB of unbudgeted
  copying.
- Fix: charge `description.len()` to `max_returned_bytes` before serialising the value, and
  correct the handoff note.

## Proposed fix slices
1. **similarity numerics** (arc-embed, arc-core; S, ~120 LOC + tests): M2 threshold tolerance
   helper (Layer + Registry, D12/D13 note), m3 raw cosine in f64, m6 integer counts, m5 test fix.
2. **host lookup budgets** (arc-host, plus `Context::load_ref` in arc-core; M, ~250-350 LOC):
   M3 borrowed load, m7 charge descriptions, m1 chunked/atomic `from_map` or recoverable
   `Limit`, M5 `validate` cap on embed calls × dim, M4 D29 doc of the scan bound (optional
   host-time cap).
3. **store order** (arc-build; S-M, ~100-150 LOC + D45 amendment): M1 preserve registration
   order for functions and entry keys, round-trip tie test.
4. **core API hygiene** (arc-core; S, ~40 LOC): m4 return the frame with `ForeignFrame`.
   m2 (paired document/query embedding) is deferred, recorded in D21 as a known limitation.
