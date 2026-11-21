# Handoff: M4 / 03a Phase 5 candidate loop (2026-11-22)

**From:** M4 lead (subagent, slice 03a) **To:** next lead (via manager)

## Done
- Slice 03 split into **03a** (this) and **03b** (`docs/slices/M4/README.md`).
- 03a: `crates/arc-build/src/implement.rs`, PR #79, merged with this handoff. Spec:
  `docs/slices/M4/03a-build-dispatch.md`. Decision **D39** (proposed, M4/03a).

## Design (short; full text D39)
- `implement(.., &HostEnv, &Arc<FunctionRegistry>)`: for one planned function, a fresh B request
  per iteration (spec, previous candidate bounded on its escaped size, capped feedback, all in
  the data section). B replies `{"source"}` (root) or `{"source","test_inputs"}` (helper, keys
  = planned inputs exactly). Root is dispatched with the Phase 3 parameters, helpers with
  `test_inputs` (our reading of "dispatched with the original parameters").
- Before any B call: registry threshold and every planned callee registered under its exact
  description (`ImplementError::UnresolvedCallee`).
- Per candidate: gate + build and narration check (both reported together; narration problems
  listed first), then `CacheModule::compile` from a size-capped read, then `invoke_named` in a
  fresh `Context`; all host calls via `spawn_blocking`. Then planned outputs present (exact) and
  at least one own (depth-0) narration entry.
- Feedback vs host fault by error type, unknown = host fault. Feedback stages
  gate/build/component/narration/run/outputs, `MAX_PROBLEMS` entries, `max_feedback_bytes`
  (default 32 KiB, minimum 1 KiB) on the escaped text including the dropped-count entry.
- `max_function_iterations` (default 5, ceiling 20); `Exhausted` carries the last feedback in
  a field (short Display). Phase 4 now caps inputs/outputs per function (`max_function_io` 16).
- `Candidate` (`#[non_exhaustive]`) carries source, wasm path, digest, `Arc<CacheModule>`,
  iterations and the `CandidateRun` for `Judge::judge`.

## Review
- Round 1 (tests, rust, security, spec): 1 major (feedback list overshot its cap by the count
  entry) plus minors (surviving mutations, narration problems dropped behind gate errors, late
  callee/threshold checks, registry locked in `HostEnv`, previous source 6× when escaped,
  unbounded `.wasm` read, long `Exhausted` Display); all fixed.
- Round 2 (all four, security slice): minors/nits only (exact callee match, `==` threshold,
  doctest error code, `bounded_previous` and `read_capped` tests, test cache key), fixed in one
  lead-checked cleanup push.
- Size: about 670 code-only production lines (~550 after round 0, +120 in review) against ~450.

## Next
1. **03b**: J in the loop (critiques as a feedback stage through the same capped data path),
   registry reuse search (arc-host's `FunctionRegistry` has no `search` yet: minimal API add),
   registration of the accepted candidate under its planned description, per-build cost cap,
   cleanup of failed candidates' `.wasm` in `cache_dir`.
2. Follow-ups for slice 08 (`arc-host`): `HostError::GuestBuild` also covers toolchain/disk
   failures, so they become feedback B cannot fix (needs a typed split); `cache_dir` owner check
   and the build → read-back swap window; one shared parse/nesting guard for gate + narration
   check (D39 g).
3. Minor follow-ups: `RunStopped` untested in `implement` (shares the `?` path); a
   `max_reply_bytes` under ~100 lets the previous candidate exceed it by a few bytes.

## Gotchas
- Real builds in `arc-build` tests are cached on disk by source (warm run ~5 s, cold ~25 s);
  the tests sit in nextest's `function-build` group. Pre-fetch
  `cargo fetch --manifest-path guests/Cargo.toml --locked`.
- The implementer could not check out the lead's branch (it was checked out in the lead's
  worktree); it worked on its own branch and pushed `HEAD:m4/03a-build-dispatch`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build
```
