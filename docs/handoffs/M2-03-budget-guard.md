# Handoff: M2 / 03-budget-guard (2026-11-20)

**From:** M2 lead (app session, worktree `m2-model-clients-c62161`) **To:** next lead (via manager)

## Done
- 01 wire types (#7), 02 pricing (#18), 05 record/replay (#19), 06 ONNX embedder (#14; superseded by D33,
  candle backend moves to M5).
- 03-budget-guard: `BudgetGuard` + append-only spend ledger in `crates/arc-llm/src/budget{.rs,/ledger.rs}`
  (PR #27, merged, manager-approved). Two review rounds incl. security; D18 updated, D32 added.

## In flight
- Nothing. Next: 04-http-client.

## Next
1. `04-http-client.md` — last M2 slice; it is the only public paid path.

## Public API (`arc_llm::budget`)
- Public: `BudgetGuard::from_env(lookup)`, `config()`, `report() -> RunReport` (per-role calls/refusals/cost,
  `Display`); `BudgetConfig`, `BudgetError`, `Cap`, `RunReport`, `RoleStats`, `default_ledger_path()`.
- Crate-private (only slice 04's `LlmClient` may call them): `reserve(role, &req) -> Reservation`,
  `Reservation::{settle, settle_response, settle_reply(&RawReply), settle_failed(&TransportError)}`,
  `BudgetGuard::new`, `Clock`. `compile_fail` doctests pin this.
- Semantics: reserve = `bundled` `max_cost` under an exclusive file lock; refuses (writes nothing) if
  run/month spend + estimate > cap, or on any pricing error. Settle records actual cost; `Flagged`
  (unknown model / nonstandard pricing / invalid served model) and `EstimateExceeded` are recorded *then*
  returned. `settle_failed` releases only on `Api` or `Network { sent: false }`; anything else stays open
  at its estimate. A dropped `Reservation` stays open.
- Env: `ARC_BUDGET_USD` (required, no default), `ARC_MONTHLY_BUDGET_USD` (default and hard max 200),
  `ARC_RUN_ID` (default: one per process), `ARC_LEDGER_LOCK_TIMEOUT_SECS` (default 30). No ledger-path or
  price-table override (D18).
- Ledger: per-user, `~/Library/Application Support/reasoning-cache/ledger.jsonl` (macOS) or
  `$XDG_STATE_HOME`/`~/.local/state` `/reasoning-cache/ledger.jsonl`; dir 0700, file 0600, owner/mode/
  nlink/regular-file checked on every open; fails closed on any corruption.

## Slice 04 must (carried forward; manager conditions 1–2)
1. `HttpTransport` not constructible outside the crate (no `pub fn new`); `compile_fail` doctest.
2. Manual `Debug` with the key redacted; test `{:?}` of `RecordingTransport<HttpTransport>` lacks the key.
3. `LlmClient` is the single public paid path: reserve → send → settle in one method; call the guard via
   `tokio::task::spawn_blocking` (it blocks on a file lock and fsync).
4. Stop the run (latched error) on `Flagged`, `EstimateExceeded`, `Ledger`, `LockTimeout`, `UnsafeLedger`.
5. Refusal → settle first, then `LlmError::Refused { category, explanation, served_model, cost }`.
6. Record mode: non-empty `RecordingTransport::take_record_errors()` → run error.
7. Remove the `#![cfg_attr(not(test), expect(dead_code, …))]` in `budget.rs` (it will fail the build once used).
8. Zero-calls proof: refused reservation → 0 calls (`FakeTransport::paid_for_test`) and 0 wiremock requests.

## Decisions made (and why)
- D18 (per-user ledger, no overrides, $200 ceiling, user-level limitations), D32 (ledger details). Recorded? yes.
- Known user-level limitations (not defended): changing `HOME`/`XDG_STATE_HOME`, deleting/editing the
  ledger, moving the clock forward. Backstop: a $200 Console spend limit (owner question Q2).

## Gotchas
- `File::lock` is advisory; the ledger must be on a local disk (not NFS/SMB).
- Production size ~859 lines (manager-accepted): most is required hardening.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm budget
```
