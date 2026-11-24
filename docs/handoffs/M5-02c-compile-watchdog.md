# Handoff: M5 / 02c compile watchdog (2026-11-25)

**Done:** M5/02c, PR #155 (merged with this handoff). Decision: D60 c. Every native compile
(`CacheModule::compile`) runs under a watchdog. Past its deadline or its RSS-growth cap, the
process kills its host cargo groups and then itself (SIGKILL, status 137; SIGABRT, 134, as PID 1
in a container).

## Next
1. **02b** carries A7: it lifts 02a's A10 live-build refusal, because 02b merges last (manager
   decision 2026-11-24, option 2). It has no spec yet. The refusal message in
   `crates/arc-cli/src/build.rs` already names 02b. The 02b outline is in
   `docs/slices/M5/02-container.md`.
2. Follow-ups (proposed):
   - On macOS, RSS comes from `/bin/ps`. A `ps` that hangs to its 2 s timeout leaves 2 s
     unmetered (stated in D60 c's ceilings). The lead kept 2 s, because a shorter timeout risks
     killing healthy builds on a loaded machine. Measuring in-process (unsafe FFI or a crate)
     would remove it.
   - `HostEngine::engine()` is public, so "every compile is watched" is enforced by review only
     (security info: a clippy `disallowed-methods` entry would script it).

## Gotchas
- **Size:** about 400 production lines against a 200-line estimate. Review added the
  timer/sampler split, the cargo-group registry, the PID 1 abort fallback and the failure
  tolerance.
- On macOS, `kill(self, SIGKILL)` returns before the process dies, so the terminator must wait
  and must not abort straight away. As PID 1 on Linux the self-kill is ignored: wait 1 s, then
  abort.
- The build-group registry is a value (`BuildGroups`). Tests must use local instances, or they
  SIGKILL other tests' cargo groups.
- The disk sat at the gate's 30 GB floor during this slice. Reviewers cleaned their copies.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host watchdog
cargo test -p arc-host --test compile_watchdog
```
