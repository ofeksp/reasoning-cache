# Handoff: M5 / 08b typed Phase 3 (2026-11-25)

**Done:** 08b of slice M5/08, PR #186 (merged with this handoff). Decision: D67 (a). Spec
`docs/slices/M5/08-invocation-serve.md` (B1–B5, amended twice in review: `mixed` kind, exact
conditions, contracts-only checks).

## Next
1. **The user** re-records the Q6 spike on the new `main` with D65's command in
   `docs/handoffs/M5-06-q6-spike.md` (hard cap $4.00, expected about $0.06; only the user runs
   it). 08b deleted the stale recording, so `q6_spike_replay` skips until then and `gate test`
   has no test on real Opus B replies. The report now has a `contract` outcome for T values that
   break Phase 3's contract.
2. **The manager** runs `scripts/live-lite` (D64) on the new `main`: the first real Haiku reply
   to the new Phase 3 schema (contracts, conditions, answer contract).
3. **PLAN (user, 2026-11-25, E4):** add to M6 the build-time variant check (spec E4 option d):
   a Stage 2 round on a variant with other values, solved by S, that the root must match.
4. **08c** (entry record, manifest v3, provenance): contracts live in `Analysis::contracts`
   (a `Contracts` value beside `Parameters`, not fields on `Parameter`), so thread it into
   `EntryRecord`; re-check a loaded entry with `Contracts::problems()` (contracts alone) and
   each tested tuple with `check`/`check_outputs`; the answer rule against Phase 1's output is
   build-only. Stage 2 already refuses a round whose T values break the contract
   (`RootFailReason::ContractBroken`), so saved tuples always pass.
5. **08d** (`arc-serve`): use `validate::contract::{check_outputs, canonicalize}` for D3.

## Gotchas
- Production size came out at about 800 lines (spec estimate ~350): the contract check, its
  exact decimal arithmetic and the B2 rules. Budget 08c/08d accordingly.
- Integer leaves are canonicalised (`24.0` → `24`), so two old tests that relied on `24.0` and
  `24` being different evidence now use a number slot.
- `driver.rs` got one display arm for `ContractBroken` (exhaustive match), nothing else.
- Survivors left: `Num::times` overflow fallback (unreachable).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build --all-features -E 'test(contract) | test(typed)'
```
