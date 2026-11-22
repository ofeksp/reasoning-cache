# Handoff: M4 / 03b J in the loop, reuse search, registration (2026-11-22)

**From:** M4 lead (subagent, slice 03b) **To:** next lead (via manager)

## Done
- README's 03b split again: **03b** (this) and **03c** (per-build cost cap, failed-candidate
  cleanup; draft spec `docs/slices/M4/03c-cost-cap.md`, decision number still to take).
- 03b: PR #81, merged with this handoff. Spec `docs/slices/M4/03b-judge-reuse-register.md`
  (with "Added in review"). Decision **D41** (proposed, M4/03b).

## Design (short; full text D41)
- `FunctionLibrary` (`crates/arc-build/src/library.rs`): arc-host `FunctionRegistry` plus per
  description the source, planned I/O and component path. Only the accept path adds to it.
  Registration is copy-on-write (registry `Clone` reuses stored embeddings; swap on success),
  so cancel/panic leaves it unchanged. A cancel after J passes discards the paid candidate
  (documented).
- `Builder::implement(.., &Judge, &mut FunctionLibrary)`: reuse search (top
  `reuse_candidates`, default 3, ceiling 8, 0 disables) before the first candidate; hits
  (description, I/O, source) in every request's data section within `max_reuse_bytes` (64 KiB,
  escaped; hits are a prefix, sources cut, rest counted). B may reply `{"reuse": <shown hit>}`
  (+ `test_inputs` for helpers): no build, no narration check, same dispatch, output checks and
  J; accepted = alias of the same module.
- J judges every candidate that passes 03a's checks (no expected answer); fail critiques are
  `judge` feedback through 03a's capped data path; J errors end the loop. Planned description
  already registered → error before any B call.
- Slice 08's `Toolchain` and `BuildMemoryExceeded` are explicit host faults (fail closed).
- arc-build tests use `phases::tests::private_tempdir()` (0700), umask-independent.

## Review
- Round 1: 2 majors (registration via `Arc::get_mut`: `Shared` after a cancelled call threw
  away a paid accepted candidate, `Lost` was permanent; no test made registration fail) plus
  minors (dropped-hit reuse untested, prefix of hits, root reuse, docs); all fixed.
- Round 2 (all four): minors only (slice 08's new errors only in the catch-all, untested;
  spec wording on arc-host changes); fixed in one lead-checked push.
- Size: about 370 production code lines.

## Next
1. **03c** (`docs/slices/M4/03c-cost-cap.md`, draft): finalise against 03b's API, take a
   D-number, then implement.
2. Then 04 (root Stage 1/2, entry points).
3. Follow-ups: environment-vs-source build error split (M4/07); slice 05 must re-establish
   the "accepted source passed the narration check" invariant if it loads a library from disk.

## Gotchas
- The implementer could not use the branch while the lead's worktree held it; detach the
  lead's worktree before spawning the implementer, and expect the implementer's worktree to
  hold the branch afterwards (commit lead docs from a detached HEAD and push `HEAD:<branch>`).
- A resumed implementer may push before its final gate finishes; wait for its completion
  notification, not only for a head change.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-build
```
