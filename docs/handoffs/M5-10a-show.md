# Handoff: M5 / 10a `arc show` (2026-11-27)

**Done:** 10a, PR #222 (merged with this handoff). Decisions: D69 (a). Spec
`docs/slices/M5/10-showcase.md` also holds 10b and 10c (sketches, to be refined).

**Peak context:** implementer r1 265k, r2 168k, r3 95k; lead about 180k.

## Next
1. 10b (after 08g `arc serve` merges): `arc serve --trace`, seed with ≥ 3 functions, demo
   script, report generator, and B5 (the manager's 2026-11-26 decision, option 3): `arc build`
   emits each accepted function's test cases, escaped. D66 keeps model content out of tracing
   fields, so 10b's spec picks the channel (stdout lines behind a flag, or a D66 amendment
   escalated with options). The demo script parses `arc show` output; the format is in
   `arc show --help` and D69 (a).
2. 10c: the recorded live run; compute the worst case from the caps as
   `docs/handoffs/M5-06-q6-spike.md` did; the user starts it, never a lead or subagent.
3. Proposed deferrals (PR #222 triage comment, rows 1, 2, 13): manifest structs accept
   positional JSON arrays (serde `visit_seq`, pre-existing in `load`; next `store.rs` slice);
   D38 c does not count `arc_guest::r#narrate` (next `narration.rs` slice); `arc_llm::escape`
   passes some Default_Ignorable code points such as U+3164 (next `arc-llm` slice).

## Gotchas
- The session scratchpad is shared by every subagent of the manager's session: another lead's
  `codex-r1.log` overwrote mine. Write logs inside your own worktree (and delete them before
  committing).
- `MUTANTS_ONLY` takes a regex, not a space-separated list.
- `CacheStore::inspect` skips component reads, digests and compile on purpose (D69 a); a
  tampered component shows in `arc show` and is refused only by `load`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-cli -E 'test(show)'
cargo nextest run -p arc-build -E 'test(inspect) | test(counted_sites)'
```
