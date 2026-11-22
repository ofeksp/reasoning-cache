# Handoff: M4 / 11 replay recorder and ledger hardening (2026-11-22)

**Done:** 11, PR #95 (merged with this handoff). Decisions: D50 (proposed; D18 and D34 point at
it). Closes M2 triage M2 (ledger), M5, M6, M7, M8, m3. M2 triage is now fully triaged into slices
10, 11 and 12.

## Next
1. Residuals (D50 and PR #95 triage), for a later arc-llm slice if anyone wants them:
   - The recorder holds one lock across all keys and re-reads and re-scans a key's fixture on
     every append (O(k²) per key, blocking IO in `send`). Accepted for a user-run record job.
   - No digest check before appending, so an earlier response edited by hand mid-session is
     carried into the rewritten fixture.
   - Strings the caller puts in a request (a model id, a raw block type) are not redacted from
     budget errors. M5 covered only what the server echoes.
   - Keys that are base64, doubly escaped or otherwise re-encoded are not detected in fixtures.
2. Fixtures are now v2 (`responses: [{status, body, retry_after_secs?}]`), and replay serves a
   key's responses in recorded order and errors when they run out. Any new replay test that sends
   one request twice needs two recorded responses. v1 fixtures still load.
3. Production size came out at about 600 net code lines, against the ~400 target. Review rounds added
   about 200 of them (scan-work accounting, the capped writer, strict fixture shapes, lenient
   unescaping).

## Gotchas
- Live setup now refuses an API key that is empty or has leading or trailing whitespace
  (`InvalidKey`). Redaction matches the exact key, and the server trims it.
- A reply that starts with more than 100 nested `[` or `{` is refused as `Unscannable` (fail
  closed, D50), below serde's limit of 128.
- Under load, the gate's arc-host timing tests (`do_fuel_is_shared`, `do_guest_time_is_shared`)
  time out and pass when run alone. That's slice 07's scope.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```
