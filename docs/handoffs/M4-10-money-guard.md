# Handoff: M4 / 10 money-guard fixes (2026-11-22)

**Done:** 10, PR #90 (merged with this handoff). Decisions: D48 (proposed; D14, D17, D24, D34
amended to point at it). Closes M2 triage B1, B2, M1, M3, M4, M11, m1, m2, m5, m6 (assert only),
m7 and the M3 Codex review blocker.

## Next
1. Slice 11 (replay recorder and ledger): `RecordingTransport` now publishes a failed fixture
   write to the run latch (D48); keep that when reworking the recorder. Triage M2, M5, M6, M7, M8,
   m3 are still open there. Live runs are deferred until after M4 and a design review (user),
   so slice 11 does not unblock any paid call.
2. Slice 07 ticket: `arc-host tests::dispatch::do_guest_time_is_shared` fails with "no stable spin
   size was found" under heavy load (load average ~21 from parallel sessions; passes alone). Its
   wall-clock calibration needs a load-tolerant design. Not touched here.
3. Follow-up (any later arc-llm slice): `LlmClient::guarded` (test-only) and `fake_paid`
   (`test-support`) skip the setup-time role `max_tokens` check; the per-request guard check still
   bounds every paid send. Making them fallible touches other crates' tests.
4. M5 first live run: `ARC_MAX_TOKENS_<ROLE>` above `opaque_block_tokens` (16000) now fails live
   setup; raising it means editing the bundled `config/prices.toml` (D18, D48).
5. Re-recording the S replay fixture with an explicit "show your working" prompt (triage m6)
   still needs the user (live spend).

## Gotchas
- Under `umask 002`, `tempfile::tempdir()` is group-writable and the ledger refuses it
  (`UnsafeLedger`); arc-llm test helpers now create 0700 dirs. Other crates' ledger-using tests
  should do the same.
- `complete` probes the tokio timer with `catch_unwind` (tokio has no non-panicking check): on a
  runtime without time, the panic hook still fires once and `panic = "abort"` would abort. The
  no-runtime case is checked first and is panic-free.
- `serde_json` sorts `Value` keys, so a `Raw(Unknown)` block is never byte-identical to the typed
  one; the estimate depends only on wire type and byte length.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```
