# Slice 01: arc-build quality (quality)

**Branch:** `quality/01-build` **Depends on:** none (wave 1; parallel with 02 arc-llm and 03
arc-host, which touch other crates)
**Classification:** code; paper semantics or money: no new semantics (refactor of §2.2.1 Phase 5
and root validation, behaviour-preserving except A1 and A2); sandbox, generated code, network,
secrets, money or `unsafe`: yes, model output (A1 is a panic on untrusted B replies; B1 changes
how B's Phase 5 reply flows into dispatch)
**Reviewers:** tests, rust, security, spec, codex (round 1)
**Size:** about 150-250 production lines touched, net negative (refactor track rule)

**One-way door:** no (no WIT, manifest, fixture or ledger format change; no open decision)

## Goal
Fix the two arc-build bugs found by the quality review (A1, A2) and remove the Phase 5 and
driver redundancies behind them (B1), plus the D52 h doc drift (B8), with no other behaviour
change. Source: `docs/reviews/quality-2026-11-triage.md` items A1, A2, B1, B8 (fourth bullet);
raw evidence `docs/reviews/quality-2026-11-codex.md`, "Pass: build", findings 1-4 and 7.

Lead confirmation against the code at `610f8ff` (all hold):
- A1: `phases.rs` `looks_like_json` computes `s[i + 1..]` for every char before matching it;
  for a multibyte char at `i`, `i + 1` is not a char boundary, so the slice panics. It runs on
  the text after a bare object (`phases.rs` ~476) and on the prose before and after a fenced
  reply (~497, ~524), i.e. on B/T/J output.
- A2: `store.rs` `check_entries` refuses an entry query with `e.query.len() > max_query_bytes`
  (raw length); `driver.rs` `check_inputs` and `root.rs` root validation use
  `prompts::over_cap` (as sent, D52 g). A query of N `<` chars (6 bytes each as sent) with
  `max_query_bytes / 6 < N <= max_query_bytes` loads, though the builder would refuse it.
- B1(a): `reply_problems` proves exactly one of `source`/`reuse` and checks `test_inputs`, but
  the unchecked `SourceReply` flows on: the offered hit is searched again (`implement.rs` ~469),
  and `unwrap_or_default()` stands in for proven-present values (~483, ~726, ~760, ~782); the
  written and reused paths each dispatch and assemble the accepted tuple.
- B1(b): the driver calls public `Builder::implement` per planned function, and each call
  re-runs `validate::parameters` + `validate::plan` (`implement.rs` ~527-528); root validation
  runs both again (`root.rs` ~310-311), on an analysis the driver never changes.
- B1(c): the three-text cap check is written out twice (`driver.rs` ~513, `root.rs` ~312) and
  the loader has a third, different rule (A2).
- B8: `build_cache` (`driver.rs` ~380) and `BuilderConfig::build_attempts` (`config.rs` ~196)
  docs say only a root failure starts a new attempt; D52 h added `ImplementError::Exhausted`.

## Paper reference
§2.2.1 Phase 5 (implement, run, judge, register) and the end-of-Phase-5 root validation; no
paper concept changes. D39, D41, D44, D45, D46 c, D52 g/h.

## Acceptance criteria
- [ ] **A1.** A reply whose prose before or after the single fenced JSON block, or after a
  bare JSON object, contains multibyte characters (e.g. `’`, `é`, an emoji) parses exactly as
  the same reply with ASCII prose: no panic, same value or same error. The "looks like more
  JSON" rule (`looks_like_json`) is otherwise unchanged, including next to multibyte
  characters (a `{"` right after `’` still counts) and its whitespace rule (the gap between
  `{`/`[` and the next char is skipped by Unicode whitespace, as `str::trim_start` does today,
  so `{` + U+3000 + `"` still counts). No other char-boundary slice on model output remains in
  `crates/arc-build/src` (the implementer checks and says so in the PR).
- [ ] **A2.** The store loader refuses an entry whose query is over `max_query_bytes` **as
  sent** (D52 g), the same rule and the same measure the builder uses up front and at root
  validation; a blank query is still refused. The refusal is still `StoreError::EntryInvalid`,
  and its problem text is the shared rule's message for the query: "the query is at least
  {len} bytes as sent, over the cap of {cap}" or "the query is empty" (replacing the combined
  "blank or over the cap" text; the store test that pinned it is updated, and the PR says so).
- [ ] **B1(c).** One rule owns the root-text checks: the three texts (query against
  `max_query_bytes`; transcript against `max_transcript_bytes`; golden label against
  `min(max_text_bytes, max_query_bytes)`), each "over the cap as sent" or "empty", with the
  current messages. `build_cache`'s up-front check and root validation use it; the store
  loader uses its single-text part for the entry query. No other copy of the three-text list
  remains in `driver.rs`, `root.rs` or `store.rs`. Out of this criterion: the per-phase,
  per-text checks that report through their own error types (`phases.rs` ~201 and ~378,
  `judge.rs` ~178, `implement.rs` ~529); they already use `prompts::over_cap` and stay. The
  order of the problems reported is unchanged: in root validation, parameter and plan problems,
  then the texts in the order query, transcript, golden label, then the rest; in
  `build_cache`'s check, the texts in that order, then what follows today.
- [ ] **B1(a).** Phase 5's reply check yields a checked candidate (written source, or one of
  the offered reuse hits; and, for a non-root function, the checked test inputs) that the rest
  of the iteration uses directly: no `unwrap_or_default()` (or other default/fallback) for a
  value the reply check already proved, no second search of the offered hits, and one shared
  dispatch → judge → register path for written and reused candidates. Unchanged: the JSON reply
  shape B is asked for, every re-ask problem message, the `previous` candidate B sees on the
  next iteration (byte-identical JSON, bounded as today, after a build, run, narration or judge
  failure), the feedback, the accepted `Candidate`
  fields, the cleanup of built components, and the order and count of model calls and builds.
- [ ] **B1(b). Dropped by the manager (PR #116 review): a runtime trust flag costs more
  clarity than the re-validation it saves; the driver keeps re-validating per function.**
  Original criterion, kept for the record: Within one `build_cache` attempt, after `analyze` returns, the plan and
  parameters are not validated again: not per planned function and not at root validation
  (`analyze`'s own Phase 3/4 checks are unchanged).
  The public `Builder::implement` and `Builder::validate_root` still validate their whole input
  (parameters, plan, transcript, function id; root texts) and refuse an invalid one exactly as
  today. Checks that depend on the library as it grows (callees registered, the description
  not yet registered, the registry threshold, the root's library checks) still run at the point
  of use on both paths.
- [ ] **B8.** The docs of `build_cache` and `BuilderConfig::build_attempts` say that a root
  validation failure **or** an `ImplementError::Exhausted` function starts the next attempt
  while attempts remain (D52 h), and that every other error ends the build.
- [ ] **Docs.** `docs/ARCHITECTURE.md` D52 (g) names the store loader among the users of the
  as-sent rule (one appended sentence: "quality/01: the store loader's entry-query check uses
  the same rule"). No new decision number is needed; D56 is reserved if one turns out to be.
- [ ] **Refactor rule.** Net production line reduction in the touched files; the PR states
  before/after `wc -l` for each touched `crates/arc-build/src/*.rs` (before, at `610f8ff`:
  `config.rs` 647, `driver.rs` 781, `implement.rs` 1182, `phases.rs` 578, `prompts.rs` 235,
  `root.rs` 529, `store.rs` 824).
- [ ] Every existing arc-build test passes unchanged, except where a test pinned the old
  store-loader message or the raw-length rule (say which in the PR).

## Bounds
none (nothing is excluded from a limit; A2 tightens the loader to the builder's existing cap).

## Validation rules for model output
No new rule. The existing ones must keep their exact messages and order:
- Phase 5 reply (D39 a, D41 c, `reply_problems`): exactly one of `source` / `reuse`; `source`
  non-blank; `reuse` only when something was offered, and equal to an offered description;
  `test_inputs` absent for the root, present for any other function, an object whose keys are
  exactly the planned input descriptions (missing and extra keys each reported).
- Fenced-reply extraction (`phases.rs`): at most one JSON value in the whole reply; prose
  before/after the fence must not look like JSON (`{` followed by `"`/`}`, `[` followed by
  `"`/`{`/`[`/`]`, ignoring whitespace); the fence tag is `json` or empty; one object in the
  block. A1 changes only that this check no longer panics on multibyte prose.

## Tests to add first
Binding, mutation-confirmed (the PR shows each failing before the fix or killing a named
mutant):
- `arc-build` phases tests, `fenced_reply_with_multibyte_prose_parses` (name free): a fenced
  JSON reply with `’` (and another multibyte char) in the prose before **and** after the fence
  parses to the same value as the ASCII version. Fails (panics) before the A1 fix.
- `arc-build` phases tests: the same for a bare object followed by multibyte prose (the
  ~476 path), and `looks_like_json` still detects `{"` / `["` right after a
  multibyte char and across a Unicode-whitespace gap (so a fix that skips multibyte
  neighbourhoods or only ASCII whitespace is caught).
- `arc-build` store tests, `loader_measures_entry_query_as_sent` (name free): a saved store
  whose entry query fits `max_query_bytes` by raw length but not as sent (e.g. many `<`) is
  refused on load with `EntryInvalid` naming the cap; the same query under a cap it fits as sent
  loads. Fails before the A2 fix.
- `arc-build` root-text rule unit test: each of the three texts over its cap as sent (with a
  raw length under the cap), each blank, and the golden label against the smaller of its two
  caps, with the current messages; driver and root validation still report them (existing
  driver/root tests may cover the wiring; name them in the PR).
- Phase 5: existing tests cover the written and reused paths, re-asks and `previous`; if a
  `scripts/mutants` run on `implement.rs` shows a survivor in the new checked-candidate code,
  add a test that kills it.
- B1(b): a test that the public `implement` and `validate_root` still refuse an invalid
  analysis (existing tests may already do this; name them), and evidence that the driver path
  does not re-validate (a test, or a reviewer-walked argument recorded in the PR if a test
  would need production-only hooks).

## Platform-specific tests
none.

## Out of scope
- Component filename ownership, token-nesting / parser-thread sharing, capped reads, request
  byte counts (B2, slice 07).
- `arc-build` test-support module, `FailOn` dedup, nextest group narrowing (B6, slice 05).
- Any change in arc-llm, arc-host, arc-core, guests, scripts or WIT (other wave-1 slices).
- The judge's own reference check (`Judge::check_reference`) stays separate: a standalone judge
  may have its own limits (Codex finding 4).
- Changing what B is shown or asked, prompt text, fixtures, the manifest format.

## Alternatives considered
n/a (not a one-way door).

## Spec review
`reviewer-spec` on this file at `6b320fbfeb01d11efa4d87a84eb4062009a565f0`: minor (0 blocker,
0 major, 5 minor), confirmations hold
(https://github.com/ofeksp/reasoning-cache/pull/116#issuecomment-7108463538). All taken: the
bare-object call site (~476) added to A1 and its tests; the Unicode-whitespace rule pinned; the
loader's new message pinned; B1(c)'s "no other copy" narrowed to the three-text list in
driver/root/store, with problem order pinned; B1(b) reworded ("not again after `analyze`");
B8 says "while attempts remain"; `previous` pinned byte-identical.

Manager review of the diff (after round 2): B1(b) dropped, see its criterion; the
`trusts_analysis` flag and its two tests were reverted at `5cdb3c9`.
