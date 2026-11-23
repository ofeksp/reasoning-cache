# Handoff: quality / 02 arc-llm (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** quality/02 arc-llm, PR #117 (merged with this handoff). Decisions: none new (D32, D34,
D48 (i), D50 (b) text updated; D57 unused).

## Next
1. Follow-up proposed to the manager (security round 2 on PR #117, pre-existing on `610f8ff`):
   a key split across two response `text` blocks is still accepted by the recorder and missed
   by `may_contain` when another block (e.g. an unknown block) holds a same-named `text` field
   at the same level between the halves. Now documented as an exclusion in D50 (b) and the
   `RecordingTransport` rustdoc. Two fixes per round only patched shapes; the next attempt
   should pick one invariant: either also scan what readers rebuild
   (`decode_response(..).text()` and thinking text) for every 2xx body, or accept and keep the
   exclusion. Likelihood is low (the model never sees the key; it travels only in a header).
   Target: a hardening slice or slice 07.
2. Slice 05 (test infra): arc-llm's shared ledger readers and the gateway-error table were left
   for it, as was routing the CLI fixtures through `RecordingTransport`.

## Gotchas
- `#[serde(flatten)]` buffers the flattened fields' values through serde `Content`, which
  rejects numbers outside f64 range and lone surrogates that a direct struct field would skip.
  That is why `cache_creation` stays a direct field of `Usage`/`UsageIteration` and only the
  four scalar counters live in the flattened `TokenUsage`. Keep it that way.
- A `null` cache counter decodes as absent (it always did); the slice spec first claimed
  otherwise.
- The scan bound is now 35 work units per byte (`SCAN_WORK_PER_BYTE` = 7 × 5) because the
  per-level concatenation adds one append per decoded string.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```
