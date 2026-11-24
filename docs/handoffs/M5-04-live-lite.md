# Handoff: M5 / 04 live-lite gate (2026-11-25)

**Done:** M5/04, PR #158 (merged with this handoff). Decisions: D62.

## Next
1. **First run (the user's go, through the manager):** `ARC_LIVE=1 scripts/gate live lite`, run in
   the user's own shell with `ANTHROPIC_API_KEY` exported there. The script never reads `.env`.
   `ARC_BUDGET_USD` may be left unset; the run defaults to and clamps at $0.25. It makes 19 calls,
   all on Haiku 5.5: S 1, B Phases 1–4 (4), J 1, T 1, and 12 calibration calls (6 schemas, each
   with and without the format).
   - **Expected cost:** about $0.01–0.03.
   - **Worst case** (every reply at full `max_tokens`, padded inputs, 1.1x multiplier): $0.043.
   - **Hard cap:** $0.25, enforced by the budget guard before each send. The monthly ledger
     applies too.
   - **Run time:** a few minutes. Before running it builds the `arc-build` test binary, takes a
     gate slot, and needs `cargo-nextest`.
2. **Calibrate D61 d from the report:**
   - The calibration block gives the largest excess over all structured calls (excess = total
     prompt tokens, i.e. input + cache read + cache write, minus the request's serialised bytes),
     next to the current `structured_output_tokens` (4096). It also gives the with/without
     difference per schema.
   - Set `config/prices.toml` with a margin. The run measures Haiku only. Opus 5.5's injected
     prompt and tokenizer may differ, so the margin, or a recheck at Q6, is the manager's call.
3. **Reading a failure:** each call's outcome is pass, schema, invalid, too large, truncated,
   refused, cap, setup, transport, other or skipped.
   - Schema or invalid on a role means real Haiku replies don't fit. Investigate before Q6.
   - Too large (4 KiB reply cap) or truncated (`max_tokens`) means a limit in the run itself, not
     format drift. Raising either moves the A5 (b) figures; `worst_case_fits_the_cap` re-checks
     them.
   - A truncated calibration call is listed but passes, since only its usage is used.
4. **Follow-up for `docs/PLAN.md` (deferral accepted by the manager 2026-11-25; security round-1
   m1, Codex B2):** `.claude/settings.json` allows `cargo`, so an agent could start any ignored
   `e2e*` live test directly (for example `cargo --config 'env.ARC_LIVE="1"' test …`), with no
   gate script involved.
   - This predates M5/04 and applies to every live test. Each run still has its own guard cap and
     the $200 monthly ceiling.
   - On 2026-11-25 the manager checked (presence only): `ANTHROPIC_API_KEY` and `ARC_LIVE` are
     unset in agents' environment. So the route needs the user to export the key in the shell
     Claude Code inherits.
   - Fix (the user's): a settings deny for cargo `--config` env injection, or keep the key out of
     the environment agents inherit. Target: a tooling/settings slice, the user's decision.
5. Minor info items left in the PR comments (not fixed):
   - The call log caps its record count (1024), not record size.
   - The setup-error test skips two variables.
   - The undecodable-charge test compares against a fresh price calculation, not the ledger.

## Gotchas
- `scripts/gate live` (plain) now also runs nextest with `--retries 0` and prints the cap only
  when it is a plain dollar amount. Any other argument after `live` exits 64.
- The `e2e_live_lite` timeout override in `.config/nextest.toml` must stay before the `arc-build`
  watchdog override (nextest applies the first match). A test checks the order.
- `Builder::extract_parameters` is now Stage 2's own extraction path (`validate_root` calls it),
  so its request is byte-identical by construction. `root/tests/entry.rs` pins it.
- The run driver lives in `crates/arc-build/tests/live_lite/mod.rs`, shared by
  `live_lite_fake.rs` (in `gate test`) and `e2e_live_lite.rs` (ignored, live).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build --test live_lite_fake
bash scripts/tests/gate-live-lite.test.sh
```
