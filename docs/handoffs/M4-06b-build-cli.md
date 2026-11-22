# Handoff: M4 / 06b `arc build` CLI (2026-11-22)

**Done:** 06b, PR #98 (merged with this handoff). Decisions: D53 (proposed).

## Next
1. **07** (arc-build): nothing needed from 06b; `arc build` only calls `build_cache` with
   `BuilderConfig::default()`, so new pipeline caps reach the CLI unchanged.
2. Follow-ups outside arc-cli, found by Codex on PR #98 (not fixed here: other crates):
   - arc-host: `prepare_cargo_home` recursively deletes `<store>/.build/cargo-home`, so an
     existing `--store` directory that already has one loses it (Codex M3).
   - **Slice 14** (arc-host): refuse control characters (U+001F is the `CARGO_ENCODED_RUSTFLAGS`
     separator) where the compiler flags are built, and close the check-to-use gap on the work
     path (security L4 on PR #98). The CLI refuses control characters and `..` in `--store`
     (lexical and canonical), which covers its own inputs only.
   - arc-llm: the budget ledger's `eprintln!` (`budget/ledger.rs`) prints a path unescaped and
     panics on a closed stderr (rust review, PR #98).
   - arc-llm: `TransportError::Api` prints the server's message, which would include a key if
     a gateway echoed it (Codex M8). (Codex M6 / security L2, unbounded or blocking fixture
     reads, is closed by D50 from slice 11, merged into this branch.)
3. M5 swaps `FakeEmbedder` for the real one (D33); the CLI's embedder notice then goes.

## Gotchas
- Size: about 800 production lines against ~250 (argument lexing, the bounded reader, env
  snapshot, signals and output escaping; lead-approved).
- The first implementer stalled after pushing; its commit was complete. Check the branch before
  replacing an implementer.
- Interrupts: first SIGINT/SIGTERM cleans up and exits 130; a second exits at once (D53).
  The binary signal tests keep the build in flight by holding arc-host's candidate-build
  target lock (`<store>/.build/target/.arc-function-build.lock`); D50 refuses FIFO fixtures.
  `e2e*` binaries run only in `gate full`, so run it after touching them.
- Implementers stalled twice after pushing; each time the pushed commit was complete.
- A cold `gate test` times out `driver::tests::d1` (fail-fast then skips the rest); re-run warm.
- Binary tests set `HOME`/`XDG_*` to a 0700 temp dir but keep `CARGO_HOME` and `RUSTUP_HOME`
  real (guest builds need them). The C1 replay build and C8 run in the `function-build` group.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-cli
```
