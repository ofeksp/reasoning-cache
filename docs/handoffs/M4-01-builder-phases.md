# Handoff: M4 / 01 builder phases (2026-11-21)

**From:** M4 lead (subagent, slice 01) **To:** next lead (via manager)

## Done
- M4 slice plan: `docs/slices/M4/README.md` (slices 01–08, entry conditions 1–5 mapped to
  slices 05 and 08, and the build-environment question for conditions 2/5).
- 01: new crate `crates/arc-build`; B (`Role::Builder`) runs §2.2.1 Phases 1–4 over
  `LlmClient` and returns host-validated artifacts (`Isolation`, `Decomposition`,
  `Parameters`, `Plan`); `Builder::analyze` runs all four in order (PR #77; merged with this
  handoff).

## Design (short)
- D37 (proposed, M4/01): async pipeline over `Arc<LlmClient>`; strict JSON artifacts in B's
  visible reply (exactly one JSON value, objects only, unknown fields rejected), validated by
  the host; an invalid reply is re-asked with B's reply plus a capped problem list (20
  entries, `max_reply_bytes`), at most `max_format_retries` (default 2) times per phase.
  `LlmError`s, `max_tokens` truncation and oversized replies end the phase without a re-ask.
- Template slots `{{1}}`…`{{n}}`; ids `[a-z][a-z0-9_]*` ≤ 64 bytes; text fields ≤
  `max_text_bytes` (1 KiB), no control or Unicode Cf characters (these become registry keys
  and code in slices 03/05).
- Plan checks: unique ids/descriptions, known callees, acyclic, root last and uncalled, all
  reachable, bottom-up order, no parameter value in a function description (numbers match by
  value however written).
- Untrusted query/transcript go in a delimited data section with `<` escaped as `<`.

## Review
- Round 1 (tests, rust, security, spec): 1 major (number rendering in the value check) plus
  minors (fence parsing, positional arrays, id/text rules, unbounded problem list); all fixed.
- Round 2 (all four; security slice keeps the full round): minors/nits only, fixed in one
  lead-checked cleanup push (92 tests). Security: no objection to merging.
- New workspace dependency `icu_properties` (`compiled_data` only; already in the tree via
  url → idna) for the Unicode Cf check; `cargo deny` passes.

## Next
1. Slice 02 spec (judge J + static narration check), from `docs/slices/M4/README.md`.
2. Manager answer on the build-environment question (README) unblocks slice 08, which can run
   in parallel (arc-host only).

## Gotchas
- Production size came out at ~1,160 lines against the ~400 target, mostly doc comments,
  prompt text and validation. Later specs should list validation rules up front (the review
  added the id/text rules) and budget for them, or split validation into its own slice.
- Info for 03/07 (security): parameter count and inputs/outputs per function are bounded only
  by the reply cap; add count caps when 03 turns them into a signature.
- Prompts are first drafts; quality against the real model needs a live run (M5, user's OK).
- In an isolated lead worktree, `git ls-remote` inside a shell loop is refused; poll the PR head
  with `gh pr view <n> --json headRefOid` instead.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build
```
