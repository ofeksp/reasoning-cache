# Handoff: M5 / 08c entry record, manifest v3, provenance (2026-11-26)

**Done:** 08c of slice M5/08, PR #188 (merged with this handoff). Decision: D67 (b). Spec
`docs/slices/M5/08-invocation-serve.md` C0–C3 (C1/C2 amended in review, c372a81).

## Next
1. **08d** (`arc-serve` pure core) inputs from this slice:
   - `EntryRecord` now carries contracts, answer output (`None` unless the root has exactly one
     planned output: always falls back), tested tuples (non-empty, distinct by value, ≤ 1 + max N,
     canonical integers, first = Stage 1). Compare tuples with the value equality in
     `validate::contract` (`2` equals `2.0`), not `Value ==`.
   - `LoadEnv` takes an `EmbedderIdentity`; `load` refuses an identity that is not its embedder's
     (`IdentityMismatch`) and a cache under another profile (`EmbedderMismatch`).
   - **Security r2 I3:** a loaded `Provenance` has no client scanners, so a re-save checks
     markers only; if `arc-serve` ever re-saves, attach its clients' scanners first (serving
     never writes a cache per F4, so today this is only a guard for later code).
2. **08g:** `arc build --source-model ID` feeds `BuildEnv::source_model` (today `unknown`).
3. **Proposed deferral (security r2 L3, second half):** a secret found by the whole-manifest scan
   at save still fails the whole build (all paid roots lost). The inputs are now scanned before
   any call, so only a T value or B-written text carrying a key can trigger it; failing only the
   affected root needs driver changes. Target: the next `arc-build` driver slice.

## Gotchas
- `arc-llm` gained two public helpers outside the approved file list (`LlmClient::may_contain_secret`,
  `has_secret_marker`), the seam for the scans; reviewers judged it right. Also touched:
  `validate/contract.rs` (~25 lines, value equality) and `artifacts.rs` (serde attributes).
- Optional manifest fields are required-present (explicit `null`); a hand-written v3 fixture
  must spell every field.
- No v2 migration: every existing store must be rebuilt (the CLI says so).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build --all-features -E 'test(store) | test(root)'
```
