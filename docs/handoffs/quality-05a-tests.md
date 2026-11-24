# Handoff: quality / 05a tests (2026-11-24)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** quality/05a (spec items 2, 5, 3: arc-build `test_support`, gsm8k guests on `?`,
pure tests out of the `function-build` group), PR #129 (merged with this handoff).
Decisions: none (D62 reserved, unused).

## Next
1. **quality/05b** (spec `docs/slices/quality/05-tests.md`, items 1, 4, 6, and 7/8): its own PR,
   branch `quality/05b-tests`, from `main` after #129. Item 1 needs 05a merged: the CLI
   `tests/data/root.rs` now has no `err` helper and is part of the recorded requests.
2. arc-build test layout for later slices: shared fixtures live in
   `crates/arc-build/src/test_support.rs`; a test that builds no guest goes in its suite's
   `tests::pure_tests` child module (excluded from the group by `!test(/::pure_tests::/)`).
   A pure test left in a suite's `tests` module just queues in the serial group: harmless, but
   put new ones in `pure_tests`.

## Gotchas
- Tests patch gsm8k sources through `test_support::patched`, which refuses a target that is
  absent, repeated or replaced by itself; editing a gsm8k source can now fail those tests
  loudly (that is the point).
- `store::tests` build guests through the memo but are deliberately outside the group (raised
  watchdog override instead), as before.
- The paid test client's run ids are now `arc-build-test:` + ledger path in every suite.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build
```
