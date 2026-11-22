# Handoff: M4 / 12 embedder and similarity fixes (2026-11-22)

**Done:** slice 12, PR #91 (merged with this handoff). Decisions: D49 (proposed). D12, D13, D21
and the D33 notes were amended to point at it.

## Next
1. Slice 07 (arc-build): `crates/arc-build/src/root/tests.rs:218` asserts
   `hit.score >= reg.min_score()`. Since D49 (b), `resolve` may return a hit up to
   `SCORE_TOLERANCE` below `min_score`. Switch the assertion to `arc_core::meets_threshold`.
   It passes today only because the fake scores are not at the edge.
2. Slice 13 (arc-host): the docs at `exec.rs:229`, `error.rs:211` and `dispatch.rs:56` still say
   "scores at least `do_min_score`". Add "within `arc_core::SCORE_TOLERANCE`" or point at D49.
3. The candle backend slice (D33, M5) re-enables a working embedder. It must:
   - replace the `BackendDisabled` refusal in `GemmaEmbedder::from_dir`;
   - reuse or remove the private `load_verified` path (its `dead_code` expect names D49);
   - follow the carry-over rules in the D33 notes (non-blocking open of model files, regular-file
     check through the handle, the M9 prefix bound);
   - also bound `GemmaConfig::with_checksum_file` (unbounded read that blocks on a FIFO; operator
     config; security review info).
4. Optional, any slice touching the root `Cargo.toml`: raise the workspace floor to
   `url = "2.5.9"`. This PR only bumped `Cargo.lock` (RUSTSEC-2026-0592 blocked the cargo-deny
   pre-commit hook on `main`'s 2.5.8).

## Gotchas
- RUSTSEC-2026-0592 (`url` 2.5.8) makes the cargo-deny pre-commit hook refuse every commit on a
  branch cut from `b2f5860`. Parallel slices 06 and 10 hit it too; the lockfile bump is
  identical, so it merges cleanly.
- `tempfile::tempdir()` creates directories with mode 0755 under umask 022. Use
  `tempfile::Builder::new().permissions(0o700)` for the 0700 rule.
- The fake-embedder test with more than 2^24 tokens takes about 6 s in debug.
- `arc-host tests::reservation::reservation_fan_out_address_space_is_bounded` failed once under
  heavy load ("measured only 2 MiB") and passed on rerun. It is not touched by this slice.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-embed -p arc-core --all-features
```
