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
`crates/arc-llm/src/budget.rs` (+ `ledger.rs` if it helps size).

```rust
pub struct BudgetConfig { run_cap: MicroUsd, monthly_cap: MicroUsd, ledger_path: PathBuf, run_id: String }
impl BudgetConfig { pub fn from_env(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, BudgetError> }
pub struct BudgetGuard { /* config, prices: Arc<PriceTable>, clock: Arc<dyn Clock>, in-process state */ }
impl BudgetGuard {
    pub fn reserve(&self, role: Role, req: &MessagesRequest) -> Result<Reservation, BudgetError>;
    pub fn report(&self) -> Result<RunReport, BudgetError>; // cost per role for this run
}
#[must_use] pub struct Reservation { .. }
impl Reservation {
    pub fn settle(self, resp: &MessagesResponse) -> Result<CallCost, BudgetError>;
    pub fn settle_failed(self, err: &TransportError) -> Result<(), BudgetError>;
}
```
- Env: `ARC_BUDGET_USD` (per-run cap, **required**: unset → `BudgetError::NoRunCap`, D18),
  `ARC_MONTHLY_BUDGET_USD` (default `200`), `ARC_LEDGER_PATH` (default `runs/ledger.jsonl`),
  `ARC_RUN_ID` (default: generated, e.g. UTC timestamp + pid). Parse errors → error.
- **Reserve**: estimate = `prices.max_cost(req)` (unknown model → refuse). Under an
  exclusive OS file lock on the ledger (`std::fs::File::lock`, stable since 1.89; no new
  dep), recompute from the ledger: `month_spent` (all runs, current UTC calendar month) and
  `run_spent` (this run id), where an open reservation counts at its estimate and a settled
  one at its actual cost. Refuse with `BudgetError::WouldExceed { cap: Run|Monthly, spent,
  estimate, cap_usd }` if `spent + estimate > cap`. Otherwise append a `reserve` line and
  return. Refusal appends nothing (or a `refused` line; either is fine, document which).
- **Settle**: append `settle` line `{reservation_id, actual_cost, per_model breakdown, usage,
  served_model, stop_reason}`. `settle_failed`: append `release` with cost 0 **only** when
  the request provably was not processed: an HTTP error status (4xx/5xx with an API error
  body) or `TransportError::Network { sent: false, .. }` (DNS/connect/TLS before the body was
  sent). Any error with `sent: true` (timeout, connection drop after send) or `Decode` of a
  2xx leaves the reservation **open**, counted at its estimate (manager amendment, D18). A `Reservation` dropped
  without settling stays counted at its estimate (log nothing; it's conservative).
- If actual > estimate (should be impossible), record actual and return
  `BudgetError::EstimateExceeded` *after* recording, so the bug is visible.
- Ledger line schema (JSONL, versioned `"v":1`): `{v, ts, kind: reserve|settle|release,
  reservation_id, run_id, role, model, estimate_micro_usd?, cost_micro_usd?, ...}`.
  Never contains request/response bodies or headers. Corrupt line → `BudgetError::Ledger`
  (fail closed: refuse calls), not skipped.
- Ledger dir created on first write. `runs/` is already gitignored.
- `Clock` trait injected for tests (month boundary). Use `chrono` (default-features off,
  `clock`, `serde`) or `jiff` for UTC month math: pick one, add to workspace deps.
- `RunReport`: per role → calls, refusals, cost; totals. `Display` as a small table.
- Concurrency: two guards (two processes) on the same ledger must not both pass a check that
  only one fits in. The file lock covers this; test with two guards + threads.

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

## Out of scope
- Calling the API (slice 04 wires the guard into the client). Ledger rotation/compaction.
