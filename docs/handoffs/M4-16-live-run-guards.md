# Handoff: M4 / 16 live-run guards (2026-11-24)

**Done:** 16, PR #135 (merged with this handoff). Decisions: D58 (proposed; D53's order and the
source-gate attribute rule point at it). Closes M4 triage group 3: security minor-2
(`#[allow(..)]` allowlist, `long_running_const_eval` refused), security minor-1 (live
`arc build` needs `ARC_ALLOW_HOST_BUILD=1`), C2 (CLI part: a `--store` that is the key
directory or an ancestor of it, by directory identity), C17 (ledger notice), and the PLAN
Follow-up on the replay-miss hint (close that row).

## Next
1. **Before the first live B run (manager/user):** the run needs `ARC_ALLOW_HOST_BUILD=1` next to
   `ARC_LIVE=1`, `ANTHROPIC_API_KEY` and `ARC_BUDGET_USD` until the M5 container slice lands;
   that slice replaces the opt-in (D58 b).
2. **Deferrals for PLAN Follow-ups (both arc-build, out of scope here):**
   - C2 library part: `CacheStore` should refuse a store that holds the key directory itself
     (library callers are not covered), and arc-build should expose the key directory so arc-cli
     stops deriving `<state>/reasoning-cache` separately from `StoreKey::user` (D58 c).
   - Rust review round 1 m2: arc-llm now has its own copy of `display_safe`'s escaping (and of
     `is_format_char`) for the ledger notice; make arc-llm's the single public function and have
     arc-build's `display_safe` call it.
3. Not done, by design: a compiler flag for the lint. Measured on rustc 1.100.0:
   `-F long_running_const_eval` does not stop an `#[allow]`ed spinning const (E0453, then it keeps
   evaluating), so the source gate is what keeps rustc's lint stop in force. Total compile time
   is still bounded only by RLIMIT_CPU and the build timeout (security round 1: ~2,500
   lint-stopped consts fit in 256 KiB, ~1 s each).

## Gotchas
- An early implementer draft test called `run` with the real `state_base()` and created
  `~/Library/Application Support/reasoning-cache/` (`store.key`, a $0 replayed `ledger.jsonl`,
  an empty `.arc-build.lock`) on this machine. Left in place; the user may remove it. Unit tests
  now inject the key (`run_with_key`) and never touch the real state directory.
- E2 skipped: a README in `crates/arc-cli/tests/fixtures/build/` would break
  `the_committed_source_reply_is_root_rs`, which parses every file there as JSON.
- `build_function_cpu_limit_kills_a_spinning_compiler` gets its spinning source past the gate
  only through a `#[cfg(test)]` seam; there is no public way to widen the lint allowlist, and
  `with_attribute` refuses `expect`/`warn`/`deny`/`forbid`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host -p arc-cli -p arc-llm
```
