# Handoff: quality / 01 arc-build (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** quality/01 arc-build, PR #116 (merged with this handoff). Decisions: none (D56 was
reserved and not used; D52 (g) got one sentence: the store loader uses the as-sent rule).

## Next
1. Proposed deferral (PR #116 lead triage comment, round 1): a failed **reuse** reply's
   `previous` is not measured against `max_reply_bytes` (`implement.rs` `bounded_previous`,
   reuse arm). Accepted by the manager (PLAN Follow-ups). Pre-existing; bounded by `max_text_bytes` raw (about 6 KiB as sent at the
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
- B1(b) dropped by the manager: a runtime trust flag costs more clarity than the
  re-validation it saves. The driver still re-validates the plan per function and at root
  validation (cheap). If it is ever revisited, carry the proof in a type (a crate-private
  `CheckedAnalysis` only `analyze` can construct), never a boolean on the Clone-able `Builder`.
- Net line reduction over the touched files: 4993 -> 4975.
- `scripts/mutants` on arc-build source rebuilds the wasm stack per mutant: scope it to the
  changed files and prefer the pure unit tests.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build
```
