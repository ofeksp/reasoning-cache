# Slice 05: hand-written GSM8K-style cache, end to end (M3)

**Branch:** `m3/05-gsm8k-cache-e2e` **Depends on:** 03 (and 04 if merged; not required)
**Reviewers:** spec, rust, tests, security (final sandbox sign-off)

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

## Tests to add first
`e2e_gsm8k::{solves_seed, solves_variant_numbers, solves_twice_as_many, narration_trace_shape,
unrelated_query_misses}`.

## Out of scope
- T parameter extraction, IS1 entry-point matching (M5). Generating the cache (M4).
