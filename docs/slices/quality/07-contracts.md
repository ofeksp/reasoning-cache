# Slice 07: one owner per shared contract (quality)

**Branch:** `quality/07-contracts` **Depends on:** quality/01-04 and 08 (merged)
**Classification:** code; paper semantics: no; money: yes (item 4 changes how a metered B, J
or T request is measured for the build budget); sandbox, generated code, network, secrets,
money or `unsafe`: yes (item 2 moves the pre-parse limits of the D30 source gate, which gates
untrusted model-written source; item 4 is the build budget's money path)
**Reviewers:** tests, rust, security (items 2 and 4), spec, codex (round 1)
**Size:** about 250-350 production lines touched, net negative (refactor track rule). No split
needed; if the implementer's diff passes ~400 production lines it stops and tells the lead,
who splits into 07a (items 1, 2) and 07b (items 3-5).

**One-way door:** no. Behaviour-preserving refactor, except item 5, the one deliberate
behaviour change (a PLAN follow-up; it cannot fire at the default caps, since the reuse arm is
bounded by `max_text_bytes`, about 6 KiB as sent, against a 128 KiB `max_reply_bytes`): no WIT, manifest, on-disk name, fixture or
ledger format change; no open decision; the gate's rules are unchanged, only their owner moves
(a known-answer test pins the on-disk component name).

## Goal
Each of four small contracts that two to five crates spell out separately gets one owner, with
no behaviour change: the component filename, the token-nesting walk with its parser thread,
the capped read, and the request byte count. Plus the PLAN follow-up on a failed reuse's
`previous` (item 5). Source: `docs/reviews/quality-2026-11-triage.md` B2 (except `TokenUsage`,
done in quality/02); raw evidence `docs/reviews/quality-2026-11-codex.md`, pass "cross"
findings 1, 4, 5, 6, pass "host" finding 5, pass "build" finding 6. Owner approval of the
cross-crate scope: 2026-11-23 (`docs/slices/quality/README.md`).

Lead confirmation against the code at `8578ddc` (all hold):
- **1 Component filename.** The host writes `<hex sha256(source)>.wasm`
  (`arc-host/src/function_build.rs` ~467, ~521). `arc-build` rebuilds it in
  `implement.rs` ~778 (cleanup of a failed candidate's output) and `store.rs` ~723
  (`component_name`, save and load), and recognises the grammar in `driver.rs` ~373
  (`is_component_name`, store sweep). `ComponentDigest` hashes the compiled **bytes**, a
  different value.
- **2 Token walk.** `arc-host/src/source_gate.rs` `limits_exceeded` (~737) and
  `arc-build/src/narration.rs` `nesting` (~138) are the same iterative walk (`;` and `=>` end a
  run, `,` ends one only without `<` or `|`, run summed over enclosing groups, depth by stack
  height). Both spawn a scoped thread with a `128 << 20` stack (`source_gate.rs` ~293,
  `narration.rs` ~63). The gate caps `max_run` at `MAX_RUN_CEILING` 1024; narration uses a
  fixed `MAX_RUN` 1024 and `config.max_narration_source_depth`. D38 ties narration to D30.
- **3 Capped read.** Five variants of "refuse a declared size over the cap, read at most
  cap + 1 bytes, refuse growth past the cap": `function_build.rs` `read_bounded` ~554,
  `arc-build/src/store.rs` `read_file` ~798, `arc-llm/src/replay.rs` ~260,
  `arc-embed/src/gemma/load.rs` `read_capped` ~92 (feature `onnx`), `arc-cli/src/input.rs`
  `read_bounded` ~56 (no declared-size check; its sparse-file test needs the `take` bound).
- **4 Request bytes.** `cost.rs` `reserve` (~300) serialises the request into a `Vec` only for
  its length; `reserve_estimate` then calls `PriceTable::max_cost`, which serialises it again
  into `pricing.rs`'s `ByteCount`. `received` (~353) serialises the reply content into a `Vec`
  for its length. Precedence today: call-count cap, then prompt-bytes cap (a failed
  serialisation counts as `u64::MAX` bytes), then the pricing error, then the cost cap.
- **5 Reuse `previous`.** `implement.rs` `bounded_previous` returns the reuse arm
  `{"reuse": description, "test_inputs": …}` without measuring it against `cap`
  (`max_reply_bytes`); PLAN Follow-ups row, PR #116 triage.

## Paper reference
n/a (refactor; D30, D35, D38, D39, D43, D52 e unchanged in behaviour).

## Acceptance criteria
1. **Component filename, one owner.** `arc-host::function_build` exposes the source-to-name
   function and the name recogniser; the host's writer, `arc-build`'s candidate cleanup, the
   store's save and load checks, and the driver's sweep all use them, and no other production
   code formats or parses the `<hex>.wasm` name. Names produced are byte-identical to today's.
   The recogniser accepts exactly 64 lower-case hex digits followed by `.wasm`. The source
   hash stays a separate thing from `ComponentDigest` (byte hash): neither is computed through
   the other.
2. **Token walk and parser thread, one owner.** One `arc-host` module owns the pre-parse limit
   walk (same separator rules as today) and the large-stack parse thread (stack size and run
   ceiling defined once). Callers supply their depth and run limits; a requested run above the
   ceiling is clamped to it for both callers. The source gate and the narration check both use
   it, and neither crate keeps its own walk or its own thread spawn. Each caller's thread keeps
   its name (`arc-source-gate`, `arc-narration-check`), chosen from a closed set so no name can
   make the spawn panic (amended after round 1, Codex finding 1), and a spawn failure reaches the
   caller with its `io::Error` and a panic as a distinct fault, so each caller's mapping stays
   as today. Every diagnostic either
   caller emits today is unchanged in text, construct and position (gate: span-based
   `SourceError`s with the D30 reasons, fail-closed `source gate` errors on spawn failure or
   panic; narration: its problem strings, `NarrationError::Spawn` / `Internal`). D39 holds: a
   candidate that fails both the gate and the narration check gets both sets of problems.
3. **Capped read, one owner where the crate graph allows.** One function reads from any
   `Read` with a byte cap and an optional declared length: a declared length over the cap is
   refused without reading; otherwise at most cap + 1 bytes are read and more than cap is
   refused; the refusal carries the size seen (the declared length when that is over the cap,
   else the number of bytes read, at most cap + 1). It lives in
   `arc-embed`, the lowest workspace crate that `arc-host`, `arc-build`, `arc-cli` and
   `arc-embed` already depend on (no new dependency edge, std only, not behind a feature).
   The four callers in those crates use it. `arc-llm`'s replay loader keeps its own read,
   because `arc-llm` has no workspace dependency and the brief forbids adding one (recorded
   in the PR as a possible follow-up: a leaf crate would cover all five). Path opening, file
   type, owner/mode and symlink rules, UTF-8 decoding and each caller's error types and texts
   stay at the call sites, unchanged.
4. **Request byte count, one serialisation.** A build reservation serialises the request once:
   the count is taken before and independently of the pricing result (a model-lookup error in
   pricing must not skip or reorder it), and the byte count `arc-build` checks against `max_prompt_bytes` and adds to `prompt_bytes` is
   the same count the price estimate uses, produced by `arc-llm`'s counting writer; reply
   bytes are counted the same way, without a buffer. The counted values equal
   `serde_json::to_vec(..).len()` as today. The refusal order is unchanged: call-count cap,
   prompt-bytes cap, pricing error, cost cap; a cap refusal reserves nothing and closes the
   build as today (`refuse`); a request whose serialisation fails counts as `u64::MAX` bytes
   and is refused by the prompt-bytes cap as today. Any `arc-llm` API added for this is the
   smallest public surface that does the job (the PR names it). `PriceTable::max_cost`'s
   public behaviour (used by `BudgetGuard`) is unchanged.
5. **Reuse `previous` bounded.** The `previous` value shown to B after a failed reuse reply is
   at most `max_reply_bytes` as sent whenever the arm with the note fits (as for the
   written-source arm): when `{"reuse": description, "test_inputs": …}` is over the cap, the
   description is replaced by the host note `(omitted by the host: too large to repeat)`, the
   text already used for oversize `test_inputs` (the `test_inputs` rule is unchanged).
6. **Net reduction.** The PR states before/after line counts of every touched production file
   (production code, excluding tests), and the total goes down.
7. `docs/ARCHITECTURE.md`: D38's sentence that ties narration's nesting rule to D30 names the
   shared module; no new decision (D61 reserved, unused unless the implementer finds a real
   choice the lead must record).

## Bounds
- none excluded. The parse thread's stack and the run ceiling keep their values and stay
  covered by the existing worst-construct tests in `source_gate`.

## Validation rules for model output
No rule is added or changed, except item 5. The rules that move owner (must behave identically):
- Pre-parse limits on B's source (gate and narration): more than `max_run` (≤ 1024) tokens
  nesting without `;`, `=>`, or a `,` outside a run containing `<` or `|`, summed over
  enclosing groups: rejected with each caller's existing message; group depth over the
  caller's `max_depth`: rejected likewise. Checked before `syn` parses.
- Source size caps (`max_source_bytes`, `max_narration_source_bytes`): checked first, unchanged.
- Item 5: the reuse arm of `previous` measured as sent against `max_reply_bytes`.

## Tests to add first
Binding tests are mutation-confirmed (the PR names the mutant each one kills).
- `arc_host::function_build` tests: an independent known-answer test of the on-disk name (a
  literal expected `<64 hex>.wasm` for a fixed source, computed outside the code under test,
  e.g. with `shasum -a 256`); the recogniser accepts that name and rejects upper-case hex, 63
  and 65 digits, a missing or different suffix, a non-hex digit. One test shows the built
  component's file name differs from `hex(ComponentDigest)` (source vs bytes).
- Shared walk module tests: run exactly at the limit passes and one over fails; `;` and `=>`
  reset; `,` resets only outside `<`/`|`; depth at and over the limit; a requested run above
  the ceiling is clamped; the parse thread returns the closure's value, reports a panic as an
  error, and runs with the large stack (an existing worst-construct test through the shared
  thread). Existing `source_gate` and `narration` boundary tests keep passing unchanged
  (moved, not weakened, where they duplicate the walk's own tests).
- D39: an `implement` test where one candidate fails both the gate and narration and the
  feedback carries both (existing test if there is one; name it in the PR).
- Capped read: exact fit; declared over the cap refused without any read (a reader that fails
  the test if read); declared within but actual growth past the cap refused with cap + 1; no
  declared length; each caller's refusal error type unchanged (one existing test per caller).
- `arc_build::cost` tests: `prompt_bytes` and `response_bytes` after a reserve and a reply
  equal `serde_json::to_vec(..).len()` computed in the test; precedence: a request over the
  prompt-bytes cap with an unknown model is a pipeline refusal, not an estimate error; a call
  over its role's call cap with an oversize request is the call-count refusal; nothing is
  reserved on either; a request whose serialisation fails is a prompt-bytes refusal, if such a
  request can be built (otherwise the PR says why it cannot).
- `arc_build::implement` tests: `previous_reuse_is_bounded_as_sent`: a failed reuse reply
  whose description makes the reuse arm exceed a small `max_reply_bytes`; the next B request's
  `previous` is within the cap and its `reuse` is the omission note. It fails on the code at
  `8578ddc`.

## Platform-specific tests
- none new. The capped read touches `arc-cli`'s Unix FIFO/sparse-file tests and the store's
  owner/mode checks; they run on macOS in `gate test`. Run `scripts/gate-linux <head-sha>`
  (default level) before approval, since `arc-host` is a Linux crate.

## Out of scope
- `TokenUsage` (quality/02). `prompts::over_cap` per-phase checks and `sent_len` duplication
  (quality/01 handoff items; quality/05 or a later slice).
- Any `scripts/` change (quality/06 owns `scripts/` now).
- A new workspace crate for the capped read, or a new dependency edge.
- Changing any limit value, message text, manifest field or the on-disk name.

## Alternatives considered
n/a (not a one-way door). Capped-read placement: `arc-host` (covers host, build, cli; embed
keeps a copy) and a new leaf crate (covers all five, but adds a crate and edges, excluded by
the brief) were considered; `arc-embed` covers four of five with no new edge.

## Spec review
`reviewer-spec` on this file at `4d9be1e7339acdd76d063bb25e27511c5c06ae58`: 0 blocker, 0
major, 5 minor (https://github.com/ofeksp/reasoning-cache/pull/126#issuecomment-7114781652).
All folded in: item 5 labelled as the one deliberate change with a fixed note text and a
fit condition, its test must fail on old code; item 4 counts independently of pricing, keeps
`u64::MAX` on a failed serialisation and the `refuse` close, names any new `arc-llm` API;
item 3 feature corrected to `onnx` and the size-seen rule stated; item 2 keeps thread names
and the spawn/panic fault split per caller. Codex spec review not run (not a one-way door).
