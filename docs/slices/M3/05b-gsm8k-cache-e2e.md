# Slice 05b: hand-written GSM8K-style cache, end to end, and D29 calibration (M3)

**Branch:** `m3/05b-gsm8k-cache-e2e` **Depends on:** 05a (`05a-host-hardening.md`), 01b, 03, 04
**Reviewers:** spec (different model than the implementer), rust, tests, security (final
sandbox sign-off)

Split from slice 05 by the lead (manager's criterion 4). Manager's binding criteria for this
part: calibrate every D29 default from measurements on this e2e workload (criterion 2), no paid
API ever (criterion 3), fix the M3-03 Next §4/§5 items this slice touches and list the rest
(criterion 5). See "D29 calibration" below.

## Goal
A hand-written cache (no LLM) for one GSM8K-style problem class, compiled to wasm, registered
by description and run end to end through `do`/`load`/`narrate`, returning outputs and a
narration trace. This is the M3 outcome in `docs/PLAN.md` and the template M4's builder output
must match.

## Paper reference
§2: a cache is semantic functions plus an entry point for a class of "equirational" problems;
§2.1 primitives; §2.2.2 IS3–IS4: the cache runs on extracted parameters and returns the output
with its narration as the explanation. Parameter extraction by T is M5, so this test supplies
the payload directly.

## Problem class (ours, written for this repo)
"Maya picks **48** apples in the morning and **half as many** in the afternoon. How many apples
does she pick in total?" Parameters: morning amount, afternoon fraction of the morning amount.

## Design (binding)
- Three **single source files** under `guests/gsm8k/` (`entry.rs`, `multiply.rs`, `add.rs`):
  use the 01b fixtures already there (they pass the gate and build; adjust them rather than
  rewriting), each one semantic function using only `arc-guest` helpers, built through
  `build_function` (slice 01b): the exact path M4's generated code takes, so they must pass the
  source gate (`BTreeMap`, never `HashMap`: D28):
  - entry, registered as "compute the total picked when the afternoon amount is a fraction of the
    morning amount": loads `"apples picked in the morning"` and `"fraction picked in the afternoon
    relative to the morning"`; `do("multiply a quantity by a fraction", …)`; `outputs.load` the
    product; `do("add two quantities", …)`; stores `"total apples picked"`; narrates each step.
  - "multiply a quantity by a fraction": stores `"the product"`; narrates.
  - "add two quantities": stores `"the sum"`; narrates.
  Payload keys deliberately differ in wording from what the entry function `load`s, so the test
  exercises semantic matching, not exact keys (FakeEmbedder; choose wordings with enough overlap,
  see the M1 gotcha about bag-of-words scores).
- `crates/arc-host/tests/e2e_gsm8k.rs` (binary name starts with `e2e`, so it runs in `gate full`):
  builds the three files with `build_function` (offline, source gate on), compiles, registers, calls the entry function by a
  **reworded** description via `Executor::call`, with `NoPrimitives`.
- `docs/caches/README.md` (short): the one-file contract (`pub fn run`), the SDK calls, the
  source-gate allow-lists and why (`BTreeMap` not `HashMap`: `wasi:random` is denied), how to
  build and register one. M4's builder prompt will point at this.

## D29 calibration (binding, manager's criterion 2)
- **Measure on this workload:** a test-only probe (not part of the public API unless it
  is a small `Invocation` stats struct worth keeping) records, for the three e2e runs: fuel
  used, guest time, peak linear memory per instance and summed, instances and memories created,
  max depth, peak live `outputs` handles, returned bytes, parsed JSON bytes, embedder calls and
  embedded bytes, import argument bytes, stored entries/bytes, narration entries/bytes. Also
  measure: a `max_call_depth`-deep chain and a wide fan-out (existing fixtures) for the
  instance/depth caps; `use-primitives` with `FakePrimitives` for the host overhead of the
  primitive caps.
- **Set defaults with a stated headroom rule** (e.g. ≥ 50× the e2e workload, or the hardware
  limit for the memory caps, whichever is the binding concern), keep each default within the
  bound that motivated its cap (the DoS cases in D29/handoffs), and check that the e2e still
  passes at the new defaults.
- **Record in D29:** a table "cap → measured on e2e → default → headroom → method", the
  machine/toolchain the numbers came from, and remove "uncalibrated" **only** where a
  measurement backs the value. Values that depend on something not measurable offline (real
  LLM latency for `max_primitive_time`, real EmbeddingGemma cost for `max_embed_bytes` if the
  model is not present, `do_min_score` on a real embedder) stay marked uncalibrated with the
  reason. **No paid API, no live recording**: if a real recording seems necessary, stop and ask
  the lead.
- A test fails if a measured e2e quantity exceeds 1/10 of its default (so a regression or a
  default lowered too far shows up).

## Acceptance criteria
- [ ] `(48, 0.5)` → `{"total apples picked": 72}`; `(30, 1/3)` → 40; `(7, 2)` (twice as many) →
      21. Values compared as JSON numbers (document integer vs float handling).
- [ ] Narration has the entry's steps at depth 0 and each helper's step at depth 1, in call order,
      labelled with the helpers' registered descriptions, and contains the numbers used.
- [ ] `ctx` is unchanged after each run; the same `Executor` and registry serve all three runs.
- [ ] An unrelated entry query ("translate a sentence into French") → `ExecError::NotFound`.
- [ ] Runs in `gate full` in CI with no network beyond the pre-fetched guest crates and no paid
      call.
- [ ] `reviewer-security` signs off on the **whole** sandbox: no fs/net/env/clock/random,
      fuel + epoch enforced, frame isolation (summary in the PR, linking the evidence tests from
      slices 01–03).

- [ ] The M3→M4 handoff states: B writes exactly one file, `pub fn run`, `BTreeMap`/`BTreeSet`
      only, only allow-listed macros/derives; the builder calls `build_function` and feeds
      `SourceError`s back to B verbatim.

- [ ] D29 calibration done as above; e2e passes at the new defaults; `calibration_headroom`
      test in place.

## Binding additions from handoff M3-05a Next §1 (manager)
- **Every** D29 cap is in the calibration table, including the 05a caps
  `max_cached_components`, `max_import_arg_bytes`, `max_embed_bytes` and `max_parsed_json_bytes`,
  and the primitive caps `max_primitive_calls`/`max_primitive_time`. `max_import_arg_bytes` and
  `max_parsed_json_bytes` are calibrated **together** (they share 64 MiB today, which forced
  `invoke::overwrite_loop_stops_at_the_parsed_json_cap` to raise the argument cap); state the
  relation between them in D29 and remove that test workaround if the new defaults allow it.
- [ ] **`push_outputs` charges before (or while) serialising:** a callee's written set is no
      longer serialised in full before any `max_returned_bytes` charge (same pattern as `json_out`
      / 05a's top-level `load` fix). Test: a callee writing more than the remaining budget gets a
      recoverable limit error without the host first materialising the whole set (prove it with
      a counting writer or a byte bound, not timing).
- [ ] **Multi-threaded `PreCache` tests:** one where another thread links the same digest first
      (the "already linked" branch is taken; one result kept), one where the lock is poisoned
      during concurrent use and later users recover. Deterministic (barriers), no sleeps.
- [ ] **Instantiation catch-all:** an unrecognised instantiate error is no longer mapped to a
      recoverable `limit`; it becomes the correct non-recoverable error per D31 (or a typed
      variant), with a test for both the recognised-limit and the unrecognised path.
- [ ] **`do_guest_time_is_shared`** no longer depends on a ~10 s calibrated wall-clock spin: use a
      small `max_guest_time` in the test config (or another deterministic method) so it runs in
      well under 2 s and still fails if guest time is not shared across the `do` tree.
- Deferring any of these needs a reason in the PR description; the lead relays it to the manager.

## Constraints (manager)
- No paid API, no live recording, never `scripts/gate live`; `FakeEmbedder`, `NoPrimitives`,
  `FakePrimitives` (feature `test-support`) or hand-written fixtures only. No fallbacks (D17).
- If the PR grows well beyond ~600 non-test lines, stop and tell the lead (it will be split).
- No new D number unless needed; if one is, D36 is the next free one.

## Tests to add first
`e2e_gsm8k::{solves_seed, solves_variant_numbers, solves_twice_as_many, narration_trace_shape,
unrelated_query_misses, calibration_headroom}`, plus tests for the binding additions above.

## Out of scope
- T parameter extraction, IS1 entry-point matching (M5). Generating the cache (M4).
