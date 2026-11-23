# Handoff: M4 / 14 build-environment and compile limits (2026-11-23)

**Done:** 14, PR #107 (merged with this handoff). Decisions: D55 (proposed; D29, D35, D40, D45,
D52 c point at it). Closes M3 triage M7–M11, m4, m6; PR #98 security L4 and Codex M3
(pre-existing `cargo-home`); arc-host's part of D52 (c). Last fix slice of M4.

## Next
1. M4 end (manager): integration review and report. Slice 14 is over the ~400-line target
   (net about 430 production lines, mostly review-round fixes); accepted by the lead rather than
   splitting after review.
2. M5 container slice (required before the first live B run): compile deadline / memory cap for
   Cranelift in a child process (needs wasmtime's `unsafe` deserialize, D55 e); the swapped
   work-directory ancestor residual (code execution via a planted cargo config, D55 f); D40
   residuals unchanged.
3. Later, optional: `catch_unwind` backstop around native compilation (wasmtime 50.0.3 panicked
   on a fused adapter between two memories; now refused by the precheck as
   `UncountableComponent`), and an upstream wasmtime issue for it.
4. arc-build's by-path accesses in D52 (c) stay accepted as D52 (c) states (not changed here).
5. Same rounding pattern as m4 is fixed in all three GSM8K fixture files; nothing left there.

## Gotchas
- The managed cargo home is now `<work_dir>/cargo-home-v2` with a marker file. Old
  `cargo-home` directories (no marker) are left on disk untouched (~29 MiB each, harmless); a
  marker-less `cargo-home-v2` is refused as `ForeignCargoHome`.
- The move to `cargo-home-v2` changes cargo's fingerprints, so a persistent shared test target
  (`target/guests-fn-work`, `target_per_source = false`) rebuilds deps next to the old ones and
  can pass the 2 GiB target cap once; the first gate-linux run on 281fc8a failed that way. Test
  configs now set `max_target_bytes = u64::MAX` (984eb31); a production shared target empties
  itself at the cap.
- Every symlink in the toolchain sysroot is now refused (rustup toolchains contain none, on
  macOS and in the Lima VM); a distro toolchain with symlinks needs an explicit unpacked copy.
- Generated components are capped at 4 MiB (`FunctionBuildConfig::max_wasm_bytes`) and 1 MiB per
  function body (`HostConfig::max_function_body_bytes`); stored components and guest fixtures
  keep `max_component_bytes` 16 MiB.
- The session scratchpad is shared between agents: reviewer-tests posted another session's
  report from a same-named file once (stray comment 7087726640 on #107). Have reviewers write
  reports to uniquely named files in their review copy.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host
```
