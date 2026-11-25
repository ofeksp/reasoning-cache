# Handoff: M5 / 06 the Q6 spike, built not run (2026-11-25)

**Done:** M5/06, PR #176 (merged with this handoff). Decisions: D65.

## Next
1. **The run (the user's go, asked by the manager with these figures).** Nobody has run it.
   - **Expected cost:** about $0.36 (likely $0.25–0.70): 6 Opus 5.5 calls at effort `high` (S,
     B Phases 1–4, J) and 1 Haiku call (T). Per-call table: spec, "Cost of one run".
   - **Worst case** (every reply at full `max_tokens`, S's transcript and each carried B artifact
     at 8 KiB, the guard's own `max_cost`): $3.023503 over 7 calls, largest single
     reservation $0.630283 (B Phase 4); printed by `a5_worst_case_fits_the_cap`. With every carried
     byte escaped six times it would be $4.870799, above the cap: the guard refuses the call
     that would cross it, so no run spends more than the cap.
   - **Hard cap:** $4.00 per run (`min(ARC_BUDGET_USD, $4.00)`, guard and D43 build budget); the
     $200 monthly ledger applies.
   - **Time:** 5–15 minutes (sequential Opus calls), plus the test build.
   - **Command**, in the user's own shell, from the main checkout:
     ```sh
     git fetch origin && test "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" \
       && test -z "$(git status --porcelain)" \
       && cargo nextest run -p arc-build --all-features --locked --no-run \
       && test "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" \
       && test -z "$(git status --porcelain)" \
       && ANTHROPIC_API_KEY="$(. ./.env; printf %s "$ANTHROPIC_API_KEY")" \
          ARC_LIVE=1 ARC_Q6_SPIKE=1 ARC_BUDGET_USD=4 \
          cargo nextest run -p arc-build --all-features --locked --no-tests=fail \
          --run-ignored only -E 'binary(=e2e_q6_spike)' --no-capture --retries 0
     ```
     It refuses to start unless the checkout is clean and at `origin/main`, checked again after the
     build, right before the paid run (security round 2 m1); it builds before the
     key is set; it takes only `ANTHROPIC_API_KEY` from `.env` (the subshell sources `.env`
     without exporting it), as a shell assignment, so the key is in no program's argument list;
     everything else in the caller's environment (`ARC_MONTHLY_BUDGET_USD`, `XDG_STATE_HOME`, so
     the same ledger and monthly limit) is kept, and the test masks the rest (A3). During the
     run the key sits in the test process's environment, readable by the same user (`ps -E`), as
     with `live-lite`: run it with no agent sessions active.
2. **Reading the report** (printed and written to `crates/arc-build/tests/fixtures/q6_spike/
   report.txt`; no model text):
   - `n-check`: the largest D61 d excess on Opus against N = 4,096: `ok` (< 80%), `close`,
     `over`. `close` or `over` means raise `structured_output_tokens` in `config/prices.toml`.
   - `prompt-cache`: B's cache writes and reads. Reads are 0 by construction (below).
   - Outcomes: `schema` or `invalid` on a B phase means Opus replies don't fit our formats:
     investigate before the IS1–IS4 / `serve()` spec is frozen. `too large` means a reply over 8
     KiB (the run's cap, A6), not format drift.
3. **After a PASS:** commit the fixture directory in a small PR. The replayed test
   (`q6_spike_replay`) then runs in `gate test`; check it locally first
   (`cargo nextest run -p arc-build --test q6_spike_replay`). A run with a cap, setup or
   transport outcome is not replayable: the replayed test refuses it; delete the directory
   instead of committing it. A model refusal (`refused`) is a recorded reply and does replay. A failed run leaves the directory, which makes `q6_spike_replay`
   fail in `gate test` until it is deleted or committed.
4. **Proposed Follow-ups** (manager to record):
   - **B's prompt cache, Phases 1–4.** `cache_read = 0` is by construction: automatic caching puts
     the breakpoint after each phase's own data; the phases share only ~200 tokens of system
     prompt (below the 512-token cache minimum) and each sends its own schema, so only a re-ask
     could read. On Opus the 25% write premium on B's ~8–12k input tokens costs about
     $0.008–0.012 per build (2–3% of the expected $0.36). If the phases shared a cached prefix
     (query + S transcript, ~800 tokens, read by 3 of the 4 phases) the saving would be about
     3 × 800 × ($4.00 − $0.20)/MTok ≈ $0.009 per build, the same order. Either change rewrites
     every B request and so every committed build fixture key (D61 h). Decide together with
     Phase 5's caching after the first live build, from its re-ask and iteration counts.
   - A shared `From<&Parameter> for ParameterSpec` in `arc-build` (the spike's test maps Phase 3
     parameters to T's specs itself; Stage 2 has its own mapping).
   - Passing the key to live tests through a file descriptor instead of the environment (same
     exposure as `live-lite`; needs a `live_from_env` change).

## Gotchas
- A plain `scripts/gate live` runs every ignored `e2e*` test; the spike skips itself without
  `ARC_Q6_SPIKE=1` (no call, no file), so it is never re-recorded by accident.
- A replay client is free: it never reserves or settles, so the replayed report's reservations,
  costs and guard block are not compared (A9's replay-stable part).
- The settings' `ARC_LIVE=1` deny is a prefix rule; agents are kept off this command by `.env`
  being unreadable to them, the key not being in their environment, and CLAUDE.md.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build --test q6_spike_fake --test q6_spike_replay --test live_lite_fake
```
