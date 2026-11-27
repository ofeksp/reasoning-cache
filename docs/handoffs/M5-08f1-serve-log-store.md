# Handoff: M5 / 08f1 serve log store, interim (2026-11-27)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** nothing merged yet. Interim handoff: the 08f lead reached the context budget. PR #223.
Decision: D67 (e), part 1 written in ARCHITECTURE (to be corrected by the fix round, K6/K7/K10).

**Peak context:** implementer r1 242k, r2 ~263k (resumed once after it ended with gate test in
the background); lead ~255k.

## In flight
- PR #223, branch `m5/08f1-serve-log-store`, head `ce06516` (spec-only commit on top of the r2
  code `726297c`). Reviews done: round 1 (all five) and round 2 (spec, rust, security, Codex;
  tests r2 done). The r3 work list is the PR comment "Lead triage, round 2", including the
  tests-r2 rows (a umask-002 test failure, two boundary tests).
- **Left:** one more fresh implementer (token `r3`, `--since db83ed2c5b7f8eb50ccc421902fbd76f06b232e4`)
  for the round-2 triage (PR comment "Lead triage, round 2"): the two spec amendments at
  `ce06516` (bounded writer input; no mode repair, creation relative to an opened checked
  ancestor), test K5, docs K6/K7/K10/K11, Reviews are at the
  two-round limit: the lead checks r3 itself (diff + tests), then the Linux evidence on the
  final head, the criteria mapping and this handoff, then the approval request.
- Linux evidence: `scripts/gate-linux <sha> test` fails on aarch64 (known gemm-f16 Follow-up);
  use `scripts/gate-linux <sha> linux` to place the checkout, then
  `limactl shell ebpf -- bash -lc 'cd ~/src/reasoning-cache && cargo test -p arc-serve --lib --locked log:: && cargo test -p arc-build --lib --locked store::key'`.

## Next
1. **08f2** (spec "### 08f" Split, 08f2 bullet): round the per-key scores to 4 decimals (rust
   r1 m1); `LogError` is not `Clone`/`PartialEq` while `Served` derives both (rust r1 m4):
   choose the return shape in the brief. Cost fix in `arc-build/src/cost.rs`; `phases.rs` is
   free since #218 merged (manager, 2026-11-27). 09c moves arc-serve's renderer and `same_words`
   into arc-build: if 08f2 must touch `render.rs`, tell the manager first.
2. **08g**: G5 (two `check_store_path` calls: before any write, and after the log dir exists);
   Codex spec B4 (calibration ACLs) and M8 (S text without an answer line) from the manager.
3. Follow-up for the manager (proposed in PR #223): macOS ACLs (inherited entries included) on
   the key dir, ledger and serve log.

## Gotchas
- Implementers still end their turn with `gate test` in the background (r2 did, like 08e1's r4):
  insist on bounded foreground waits in the brief.
- The writer API invites "handle any input" findings round after round; the bounded-input
  amendment is the answer, not cleverer streaming.
- `scripts/mutants 223` runs the whole arc-serve suite per mutant (~147 s each on a loaded
  machine); the tests reviewer ran cargo-mutants directly with `--jobs 1` on the log/key tests.

## Resume
```sh
git fetch origin && git switch --detach origin/m5/08f1-serve-log-store
cargo nextest run -p arc-serve log
```
