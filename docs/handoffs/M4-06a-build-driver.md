# Handoff: M4 / 06a build driver and primitive metering (2026-11-22)

**Done:** 06a, PR #87 (merged with this handoff). Decisions: D46 (proposed). Slice 06 was split
after spec review: 06a (driver, lock and sweep, primitive metering, `e2e_build`) and 06b
(`arc build` CLI, spec draft `docs/slices/M4/06b-build-cli.md`).

## Next
1. **06b** (`arc build`): re-check the draft spec against 06a's merged API (`build_cache`,
   `BuildEnv { models, judge, primitives, .. }`, `BuildOutcome`, `BuildFailure`, `display_safe`)
   and run its spec review. Print every untrusted string and path through `display_safe`.
   `BuildError` variants carry no `#[source]` on purpose (D46 g): anyhow's `{:?}` must not reach
   raw inner errors, so don't add a chain back. Primitives need a multi-thread runtime (the driver
   refuses a current-thread one when a primitives client is given).
2. **07**: pipeline-wide caps; the environment-vs-source build error split (then `Exhausted`
   could be retried, D46 c); the two known timing flakes under load
   (`do_guest_time_is_shared`, `a_similar_description_is_not_the_planned_callee`).
3. Residuals in D46: only `build_cache` guarantees primitive metering (the low-level
   `HostEnv`/`implement`/`validate_root` leave primitives to their caller); writers that bypass
   the driver are not locked out; a guest build still running when the future is dropped can
   leave one component.

## Gotchas
- Size: about 720 production lines against ~500 (lead-approved, the money path stayed one unit).
- The implementer twice ended its turn while waiting on a background gate; resume it with an
  explicit "wait in the foreground, push, then report".
- In a worktree-isolated lead, `cd`/`git -C` into another worktree and compound shell loops are
  refused; poll with a small script in the scratchpad instead.
- Cold guest-build cache: driver tests can hit nextest's 180 s timeout; `driver::tests`,
  `root::tests` and `e2e_build` are in the `function-build` nextest group.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-build driver::
cargo nextest run -p arc-build --test e2e_build
```
