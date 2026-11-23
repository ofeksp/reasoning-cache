# Handoff: quality / 01 arc-build (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** quality/01 arc-build, PR #116 (merged with this handoff). Decisions: none (D56 was
reserved and not used; D52 (g) got one sentence: the store loader uses the as-sent rule).

## Next
1. Proposed deferral (PR #116 lead triage comment, round 1): a failed **reuse** reply's
   `previous` is not measured against `max_reply_bytes` (`implement.rs` `bounded_previous`,
   reuse arm). Pre-existing; bounded by `max_text_bytes` raw (about 6 KiB as sent at the
   defaults, against a 128 KiB `max_reply_bytes`). Fix in the next arc-build slice (quality/05
   or the M4 integration-review fix slice): measure as sent, replace an oversize description
   with an omission note, test `previous_reuse_is_bounded_as_sent`.
2. quality/05 (test support): the PR adds tests to `implement/tests.rs` and `root/tests.rs`
   that use the existing shared fixtures; move them with the rest. The implementer also noted
   a duplicated `sent_len` in `implement.rs` and `judge.rs` (PR description, follow-ups).
3. quality/07 (one owner per contract): `prompts::sent_text_problem` is now the single-text
   cap rule and `RootTexts::problems` the three-text one; the per-phase checks
   (`phases.rs`, `judge.rs`, `implement.rs`) still call `prompts::over_cap` with their own
   error types.

## Gotchas
- The net line reduction is small (4993 -> 4991 over the touched files): the checked
  candidate and the `trusts_analysis` flag cost about what they removed. A typed
  `ValidatedAnalysis` (security's suggestion) was tried first and cost ~30 lines; the flag is
  documented on `Builder::for_attempt` instead. Anyone adding an in-crate caller of
  `for_attempt` must pass only that builder's own `analyze` output.
- `scripts/mutants` on arc-build source rebuilds the wasm stack per mutant: scope it to the
  changed files and prefer the pure unit tests.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build
```
