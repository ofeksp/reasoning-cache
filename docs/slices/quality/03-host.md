# Slice 03: arc-host + guests + clean-targets (quality)

**Branch:** `quality/03-host` **Depends on:** none (wave 1; runs beside 01 arc-build and 02 arc-llm)
**Classification:** code; paper semantics or money: no; sandbox: **yes** (the executor's entry
admission and the per-invocation counters of D29 are the sandbox's limits)
**Reviewers:** tests, rust, security, codex
**Size:** about 150 production lines touched (exec.rs, imports.rs, the guest SDK and fixtures,
`scripts/clean-targets`, one WIT comment); a net reduction

**One-way door:** no. Behaviour-preserving refactor plus two bug fixes; nothing that crosses the
host/guest boundary changes (the WIT change is a comment), no on-disk format changes, no open
decision.

Source: `docs/reviews/quality-2026-11-triage.md` items A4, A5, B5 and the WIT part of B8; raw
evidence `docs/reviews/quality-2026-11-codex.md`, "Pass: host" 2, 4, 6, 7, 8 and "Pass: cli" 4.
Track rules: `docs/slices/quality/README.md`.

## Confirmation of the Codex items (lead, at `610f8ff`)
- **B5 admit twice: holds.** `Executor::call` (`exec.rs:246`) admits the payload, then
  `invoke_named` (`:307`) admits it again: two JSON walks, a serialisation and a key scan per
  successful `call`; the first result is discarded.
- **B5 counters: holds.** Each counter is a `HostState` field (`imports.rs:210-270`), a zero in
  `HostState::new`, an `InvocationStats` field (`exec.rs:56`) and a copy in `stats()`
  (`imports.rs:492`).
- **B5 guest `?`: holds**, with one scope cut. `guests/gsm8k/*.rs` are compiled by
  `arc-build`'s tests as model replies and edited there by exact string replacement:
  `driver/tests.rs:45-55, 883-886` inject `.map_err(err)?` and `err(Error::Host(e))` into
  `entry.rs` and rewrite its `use arc_guest::{Error, ...}` line; `implement/tests.rs:1588`
  asserts `ADD_RS` contains `store("the sum", &number_json(sum)).map_err(err)`. Dropping the
  `err` helpers there breaks `arc-build` tests, and slice 01 owns `arc-build` right now. So this
  slice adds the SDK conversion and uses it in the cargo guest fixtures; the GSM8K guests (and
  the copies in `arc-build` tests and `arc-cli/tests/data/root*.rs`) are a proposed deferral to
  wave 2 slice 05 (test infrastructure, which touches those suites; its README row does not list
  this yet), proposed in the PR for the manager to record in `docs/PLAN.md`, Follow-ups.

## Goal
Make the cache-lock test deterministic, reject `clean-targets` option combinations that do not
apply to the chosen mode, admit an entry payload once per call, keep the invocation counters in
one representation, let guests propagate SDK errors with `?`, and make the WIT `limit` comment
match what the host does.

## Paper reference
n/a (refactor of D29 limits, D51 entry admission, D30/D26 guest SDK; no paper semantics change).

## Acceptance criteria
**A5: cache-lock property, tested deterministically**
- [ ] No test asserts anything about lock contention observed with `try_lock` (the global
  "linked under lock" counter and its asserts are gone).
- [ ] A test proves that while one caller of the component cache is paused after linking, before
  it re-locks, another caller can look up and insert into the same cache; if it cannot, the test
  **fails within a bounded wait** (a few seconds), it does not hang. Mutation-confirmed: holding
  the cache lock across linking and the pause makes it fail.
- [ ] The other `component_cache_*` tests keep their assertions except the removed counter, and
  run the same number of threads or fewer. No test that pauses a caller in the link hook may
  hang under the mutation above: each such wait is bounded, or the new test replaces the
  overlapping one (`component_cache_concurrent_first_use_keeps_one_link`).

**A4: `clean-targets` option combinations**
- [ ] `--also-head <sha>` without `--after-merge` exits 64 with a message naming both options,
  before any repository discovery, `gh` or `git fetch` call, and deletes nothing (an otherwise
  eligible target in the test fixture survives).
- [ ] `--days` or `--gate-pr-cap-gb` (either one, any valid value, the default value included)
  given with `--after-merge` exits 64 with a message naming the conflicting options, before any
  discovery. A second `--after-merge` exits 64 as well (today the later one silently wins).
- [ ] "Before any discovery" is shown by running each rejected combination from a directory
  that is not a git repository: it still exits 64 with the option message, not a git error.
- [ ] Accepted combinations are unchanged: `--after-merge <pr> <sha> [--also-head <sha>]...
  [--dry-run]` (what `merge-pr` passes) and the full-run options in any order.
- [ ] The usage text states the rule. `clean-targets.test.sh` covers the three new cases in its
  option table; its runtime does not grow by more than a few seconds (the script-test phase is
  near its budget, `docs/PLAN.md` Follow-ups).

**B5: admit once**
- [ ] A successful `Executor::call` runs the D51 payload admission exactly once; a test shows it
  (for example a counter or hook under `cfg(test)`, or an observable cost), and fails if
  admission runs twice.
- [ ] The order of caller errors is unchanged: for `call`, description length, registry
  threshold, embedding memory, entry payload, then resolution (`NotFound`, a host fault on
  embedding), then wrong engine and the **resolved** description's length; for `invoke` /
  `invoke_named`, as their docs state. A refused payload still costs no embedder call. Existing
  tests of these orders pass unchanged; add one where a resolved description that is over
  `max_text_bytes` (while the query is not) is still refused, if no test covers it.
- [ ] The admitted key count and key bytes still count against `max_embed_calls` /
  `max_embed_bytes` exactly once, for `call` and for `invoke_named`.

**B5: one counter representation**
- [ ] Every counter that `InvocationStats` reports and the host accumulates directly is stored
  once (in an `InvocationStats` value in the store state, or another single owner), not as a
  parallel field copied at snapshot time. Accumulated directly: primitive calls and time, host
  time, embed calls and bytes, import-argument bytes, stored entries, returned and parsed JSON
  bytes, narration bytes, call-depth, outputs-handle and stored-bytes peaks, and the
  instance/memory/table counts (these may stay in their `Footprint` if the snapshot copies one
  value, not three fields). Values derived at snapshot time (fuel, memory and table peaks from
  the limiter, narration count, guest time) may stay derived.
- [ ] Every reported stat has the same value as before for the same invocation (the existing
  stats and limit tests pass unchanged); limits are still enforced against the same running
  totals; live balances that are not stats (live `do` payload bytes, live handles) stay separate
  from their reported peaks.
- [ ] `InvocationStats` stays `#[non_exhaustive]` with the same public fields and docs.

**B5: guest SDK errors with `?`**
- [ ] `arc_guest::Error` converts into `String` with its existing `Display` text, so a guest's
  `run() -> Result<(), String>` can apply `?` to SDK results.
- [ ] The cargo guest fixtures under `guests/*/src` use it where they now only stringify an SDK
  `Error`; a per-crate `err` helper is removed when every remaining use is such an `Error`.
  Calls that return the generated `HostError` directly (`outputs.get`/`to-json`, raw `host::*`),
  `.parse()` errors, and fixtures that inspect a specific `HostError` keep explicit handling (a
  helper may stay for those).
- [ ] The error text a guest returns is byte-identical to before for every fixture (tests that
  match guest error text pass unchanged). `guests/gsm8k/` is not changed (deferral above).

**B8: WIT `limit` comment**
- [ ] The comment on `limit` in `wit/arc-cache.wit` says that after the returned-bytes budget
  is used up, later reads that would return JSON are refused with `limit`, a miss (`load` or
  `outputs.get` finding nothing) can still return `none`, and model- and tool-backed calls are
  refused before they run. Comment only: the WIT types and every test are unchanged.

**All**
- [ ] Known cost, accepted: the SDK and WIT are embedded in `function_build.rs` and hashed into
  the `arc-build` test component cache key, so this slice makes the next test run rebuild those
  components cold once. No committed fixture depends on their text.
- [ ] `scripts/gate test` passes (it formats, lints and builds the guests workspace for
  `wasm32-wasip2`).
- [ ] The PR states before/after line counts for every touched file and is a net reduction for
  the production files (exec.rs + imports.rs + guest SDK + guest fixtures).

## Bounds
none (no limit or budget changes; admission stays bounded by D51's caps).

## Validation rules for model output
n/a

## Tests to add first
- `arc-host` `tests::dispatch`: the deterministic cache-lock test (A5), replacing the counter
  asserts; mutation-confirmed by holding the lock across the link hook.
- `arc-host` `tests::dispatch` (or `exec`): `call` admits once (B5); mutation-confirmed by
  re-adding the second admission.
- `arc-host`: resolved-description-too-long via `call`, if not already covered.
- `scripts/tests/clean-targets.test.sh`: the three wrong-mode rows (A4), plus the survival check
  for standalone `--also-head`; confirmed failing on the old script.

Before line counts (at `610f8ff`): `exec.rs` 816, `imports.rs` 1465, `tests/dispatch.rs` 1653,
`scripts/clean-targets` 589, `scripts/tests/clean-targets.test.sh` 728, `wit/arc-cache.wit` 42,
`guests/arc-guest/src/lib.rs` 131, other guest `.rs` (excluding `arc-guest`, `template`) 964.

## Platform-specific tests
none (no Linux-only code touched; `gate-linux` not needed).

## Out of scope
- `guests/gsm8k/*.rs` `err` helpers, and the guest-source copies in `arc-build` tests and
  `arc-cli/tests/data/` (deferred, see above).
- `arc-host/src/registry.rs` (slice 04), the test-fixture reuse of B6 (slice 05), the shared
  component filename and capped read of B2 (slice 07), arc-build / arc-llm / arc-core / arc-embed.
- Any WIT interface change.

## Alternatives considered
n/a

## Spec review
`reviewer-spec` on `docs/slices/quality/03-host.md` at `603c096266c25b82ba448bf927c5d93f73e708d9`:
0 blocker, 0 major, 6 minor (https://github.com/ofeksp/reasoning-cache/pull/118#issuecomment-7108503828).
Error order and the gsm8k cut confirmed against the code. Changed: bounded waits for every
link-hook pause test (1); which `err` helpers go (2); the embedded-SDK rebuild cost (3);
`clean-targets` rejects each wrong-mode option alone, defaults included, and a repeated
`--after-merge`, tested outside a git repo (4); counters classified stored vs derived (5); the
deferral's target is named as not yet in slice 05's row (6). No Codex spec run (not a one-way
door).
