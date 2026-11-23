# Handoff: quality / 03-host (2026-11-23)

**Done:** quality/03 (arc-host admit-once, `InvocationStats` in `HostState`, guest SDK
`From<Error> for String`, WIT `limit` comment, `clean-targets` mode checks), PR #118 (merged with
this handoff). Decisions: none.

## Next
1. Slice 05 (test infrastructure): proposed follow-up from this slice, drop the `err` helpers in
   `guests/gsm8k/*.rs` and use `?` on SDK errors. `arc-build`'s `driver/tests.rs` (~45-55,
   ~883) and `implement/tests.rs` (~1588) edit those sources by exact string replacement
   (`.map_err(err)`, `err(Error::Host(e))`, the `use arc_guest::{Error, ...}` line), so change
   both sides together; `arc-cli/tests/data/root*.rs` carry the same helper.
2. Slice 04 (`registry.rs` rewrite): `Executor::call` now resolves, then hands a private
   `Admitted` value to the shared run path; keep `admit` before resolution (D51).

## Gotchas
- The guest SDK and WIT are `include_str!`-embedded by `function_build.rs` and hashed into the
  `arc-build` test component cache key: editing either makes the next test run rebuild those
  components cold once.
- Cache-lock tests: every cache caller runs on a worker under `within(10 s)`; the test-only
  `LinkStage` hook pauses a caller mid-link and after linking. The two non-pausing cache tests
  still rely on nextest's slow-timeout if the mutex ever self-deadlocks.
- Timing tests (`do_guest_time_is_shared`, `build_function_cpu_limit_kills_a_spinning_compiler`)
  failed once each under load average ~118 during review and passed alone; not caused by this
  slice.
- Two implementers writing the PR body to the same scratchpad file name clobbered each other's
  PR description briefly; use unique file names.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host
scripts/tests/clean-targets.test.sh
```
