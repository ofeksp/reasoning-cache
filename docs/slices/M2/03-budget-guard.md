# Slice 03: budget-guard (M2)

**Branch:** `m2/03-budget-guard` **Depends on:** 02
**Reviewers:** spec, rust, tests, security

## Goal
The single money gate. Before a paid call: reserve its max cost and **refuse** if a cap
would be exceeded. After the call: settle with the actual cost. Everything is persisted to
an append-only ledger so a crash mid-call still counts.

## Paper reference
n/a (project constraint: $200/month). Reports cost per role per run for Build×/Savings×
(§3.4 / evaluation). Design: `docs/ARCHITECTURE.md#budget-guard-m2`.

## Design
`crates/arc-llm/src/budget.rs` + `budget/ledger.rs`.

```rust
pub struct BudgetConfig { pub run_cap: MicroUsd, pub monthly_cap: MicroUsd, pub ledger_path: PathBuf, pub run_id: String, pub lock_timeout: Duration }
impl BudgetConfig { pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, BudgetError> }
pub fn default_ledger_path() -> Option<PathBuf>;            // per-user state dir (dirs crate)
pub(crate) trait Clock: Send + Sync + Debug { fn now(&self) -> jiff::Timestamp; }
pub struct BudgetGuard { /* Arc<{config, prices, clock, in-process refusal counts}> */ }
impl BudgetGuard {
    pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, BudgetError>; // only public constructor
    pub fn report(&self) -> Result<RunReport, BudgetError>;  // cost per role for this run
    pub(crate) fn new(config: BudgetConfig, prices: Arc<PriceTable>, clock: Arc<dyn Clock>) -> Self;
    pub(crate) fn reserve(&self, role: Role, req: &MessagesRequest) -> Result<Reservation, BudgetError>;
}
#[must_use] pub(crate) struct Reservation { .. }   // Send + 'static (const assertion)
impl Reservation {                                 // all pub(crate): slice 04's LlmClient is the only paid path
    fn settle(self, served: &ServedUsage) -> Result<CallCost, BudgetError>;
    fn settle_response(self, resp: &MessagesResponse) -> Result<CallCost, BudgetError>;
    /// decode_response, else usage_from_body(&raw.body), else stay open (slice 04 uses this)
    fn settle_reply(self, raw: &RawReply) -> Result<(MessagesResponse, CallCost), BudgetError>;
    fn settle_failed(self, err: &TransportError) -> Result<(), BudgetError>;
}
```
`compile_fail` doctests show code outside the crate cannot call `reserve` or `new`, or name
a `Reservation` to settle it, so there is no caller-supplied cost. The guard is synchronous:
it blocks on the file lock and an fsync, so async callers use `spawn_blocking` (slice 04).
- Env: `ARC_BUDGET_USD` (per-run cap, **required**: unset or blank → `BudgetError::NoRunCap`,
  D18; no default run cap in library code); `ARC_MONTHLY_BUDGET_USD` (default `200`; a value
  above the hard ceiling of 200 → `InvalidEnv`, saying that raising it needs a code change
  and the user's OK); `ARC_LEDGER_PATH` (must be absolute, else `InvalidEnv`; default: one
  per-user ledger shared by every worktree, macOS
  `~/Library/Application Support/reasoning-cache/ledger.jsonl`, Linux
  `${XDG_STATE_HOME:-~/.local/state}/reasoning-cache/ledger.jsonl`, via `dirs`);
  `ARC_RUN_ID` (default: UTC timestamp + pid, generated **once per process** in a
  `OnceLock`); `ARC_LEDGER_LOCK_TIMEOUT_SECS` (default 30). Dollar amounts are parsed
  exactly (at most 6 decimals, no sign or exponent); parse errors → `BudgetError::InvalidEnv`.
  Tests never touch the real ledger: they always use a temp path.
- **Reserve**: estimate = `prices.max_cost(req)`. **Any** pricing error, including
  `UnknownModel`, refuses with `BudgetError::Pricing` and writes nothing. Under an exclusive
  OS file lock on the ledger (`std::fs::File::try_lock` polled up to `lock_timeout`, then
  `BudgetError::LockTimeout`; held across read → sum → append),
  recompute from the whole ledger: `month_spent` (all run ids, current UTC calendar month by
  the `reserve` line's timestamp; later months also count) and `run_spent` (this run id),
  where an open reservation counts at its estimate and a settled one at its actual cost.
  Refuse with `BudgetError::WouldExceed { cap: Run|Monthly, spent, estimate, limit }` if
  `spent + estimate > limit`. Otherwise append a `reserve` line (fsynced) and return. A
  failed append is truncated back to the old length under the lock, so errors write nothing.
  **Refusals append nothing**; `RunReport` counts them in-process.
- **Settle**: compute `prices.cost(usage, served_model)`, append a `settle` line
  `{cost_micro_usd, by_model, unknown_models?, nonstandard?}` (served model in `model`).
  Then, if `unknown_models` or `nonstandard` is non-empty, return
  `BudgetError::Flagged { unknown_models, nonstandard, cost }`. The guard has no latch: the
  client (slice 04) stops the run. A served model, `by_model` key or flag value longer than
  128 bytes or outside `[A-Za-z0-9._:@-]` is written as `"<invalid>"` (still priced at the
  dearest rates and flagged).
  If actual > estimate (should be impossible), return `BudgetError::EstimateExceeded`
  *after* recording, so the bug is visible.
- **Settle input**: `settle_reply` tries `wire::decode_response`; if that fails it falls back
  to `wire::usage_from_body(&raw.body)` (full body, never `Decode.body`) and settles from it.
  Either way a decode failure returns `BudgetError::Undecodable { source, settled,
  settle_error }`, which keeps the decode error even when the fallback settle fails; with
  `settled: false` the reservation stays **open** at its estimate.
- **settle_failed**: append `release` with cost 0 **only** for `TransportError::Api { .. }`
  (HTTP error status) or `TransportError::Network { sent: false, .. }` (DNS/connect/TLS
  before the body was sent). Everything else (`Network { sent: true }`, `Decode`, `Io`,
  `ReplayMiss`) leaves the reservation **open**, counted at its estimate (manager amendment,
  D18). A `Reservation` dropped without settling stays counted at its estimate (logs nothing).
- Ledger line schema (JSONL, `"v":1`, unknown fields rejected): `{v, ts, kind:
  reserve|settle|release, reservation_id, run_id, role, model, estimate_micro_usd?,
  cost_micro_usd?, by_model?, unknown_models?, nonstandard?}`. Only ids, role, model(s),
  amounts, flags and timestamps: never request/response bodies, usage blobs, headers or keys.
  Reservation ids are `r<N>`, assigned under the lock. Any invalid line (bad JSON, wrong
  `v`, unknown role, bad timestamp, duplicate id, settle without an open reserve, torn last
  line without `\n`) → `BudgetError::Ledger` for every reserve and report (fail closed).
- Ledger dir created on first write (Unix: mode 0700; fsynced once the file is created; a
  one-line notice on stderr). File mode 0600, opened with `O_NOFOLLOW`. Every open, including
  the shared read lock, `fstat`s the handle and refuses it (`UnsafeLedger`) unless it is a
  regular file owned by the effective user and not group- or world-writable. `report()` on a
  missing ledger creates nothing. The ledger must be on a local disk (no NFS).
- `Clock` trait injected for tests (month boundary). UTC month math uses `jiff`
  (default features off, `std`, `serde`). The read path deserialises `ts` as a `Timestamp`
  and `role` as a `Role` in a read-only view with `deny_unknown_fields`.
- `RunReport { run_id, roles: [RoleStats; 5] }`: per role → calls, refusals, open, cost;
  `total_cost()`. `Display` as a small table.
- Concurrency: two guards (two processes) on the same ledger must not both pass a check that
  only one fits in. The file lock covers this; test with two guards + threads.
- Decisions not given by D18 are recorded as D32.

## Acceptance criteria
- [ ] A request whose estimate exceeds the remaining per-run cap is refused; no ledger
      `reserve` line is written; error names the cap, spent, and estimate.
- [ ] Same for the monthly cap, counting entries from **other** run ids in the same UTC
      month and ignoring last month's.
- [ ] Open (unsettled) reservations count at their estimate; settled at actual.
- [ ] Settling records the per-model actual cost; refusals and fallbacks are priced at the
      serving model (via slice 02).
- [ ] `ARC_BUDGET_USD` unset → guard construction fails.
- [ ] Corrupt ledger → reserve fails closed.
- [ ] Two guards on one ledger, cap fits exactly one call, concurrent reserve → exactly one
      succeeds.
- [ ] `report()` gives cost per role for the run.
- [ ] `settle_failed` with `Network { sent: true }` keeps the reservation counted at its
      estimate; with `sent: false` or an API error status it is released.
- [ ] Unknown model at reserve → `BudgetError::Pricing(UnknownModel)`, no ledger line.
- [ ] A settled cost with unknown models or non-standard modifiers is recorded, then
      `BudgetError::Flagged` is returned.
- [ ] An undecodable 2xx is settled from `usage_from_body`; if that fails too, the
      reservation stays open.
- [ ] Ledger lines carry `"v":1` and no bodies, headers or keys; response strings are
      length- and charset-checked.
- [ ] The default ledger is per-user and absolute; a relative `ARC_LEDGER_PATH` is an error;
      the monthly cap cannot exceed 200; one default run id per process.
- [ ] Unix: a symlinked or group/world-writable ledger is refused; new files are 0600 in a
      0700 directory.
- [ ] Lock waits are bounded (`LockTimeout`).
- [ ] `reserve`, the settle methods and `new` cannot be called from outside the crate.

## Tests to add first
- `arc_llm::budget::tests::refuses_over_run_cap_without_writing`
- `arc_llm::budget::tests::refuses_over_monthly_cap_across_runs`
- `arc_llm::budget::tests::previous_month_not_counted`
- `arc_llm::budget::tests::open_reservation_counts_at_estimate`
- `arc_llm::budget::tests::settle_records_actual_per_model`
- `arc_llm::budget::tests::missing_run_cap_is_an_error`
- `arc_llm::budget::tests::corrupt_ledger_fails_closed`
- `arc_llm::budget::tests::concurrent_guards_share_cap`
- `arc_llm::budget::tests::report_groups_by_role`
- `arc_llm::budget::tests::timeout_after_send_stays_reserved`
- `arc_llm::budget::tests::connect_failure_before_send_is_released`
- `arc_llm::budget::tests::unknown_model_refused_without_writing`
- `arc_llm::budget::tests::flagged_costs_are_recorded_then_stop`
- `arc_llm::budget::tests::estimate_exceeded_is_recorded_then_reported`
- `arc_llm::budget::tests::settle_reply_decodes_or_falls_back_to_usage`
- `arc_llm::budget::tests::ledger_holds_no_bodies`
- `arc_llm::budget::tests::default_run_id_is_fixed_per_process`
- `arc_llm::budget::tests::monthly_cap_has_a_hard_ceiling`
- `arc_llm::budget::tests::ledger_path_must_be_absolute`
- `arc_llm::budget::tests::ledger_is_private_and_unsafe_files_are_refused`
- `arc_llm::budget::tests::lock_wait_has_a_deadline`
- `arc_llm::budget::tests::response_strings_are_cleaned_but_still_flagged`
- `arc_llm::budget::tests::closing_line_needs_a_cost_and_an_open_reservation`
- `arc_llm::budget::tests::later_month_reservation_counts_this_month`
- `arc_llm::budget::tests::other_runs_do_not_count_against_the_run_cap`
- `arc_llm::budget::tests::reservation_ids_are_sequential`

## Out of scope
- Calling the API (slice 04 wires the guard into the client). Ledger rotation/compaction.
