# Handoff: M4 / 02 judge J and narration check (2026-11-21)

**From:** M4 lead (subagent, slice 02) **To:** next lead (via manager)

## Done
- 02: judge J (`crates/arc-build/src/judge.rs`) and the static narration check
  (`crates/arc-build/src/narration.rs`), PR #78, merged with this handoff. Spec:
  `docs/slices/M4/02-judge-narration.md` (with "Added in review").
- Q5 (build environment) answered by the user: option C for M4/08, plus a **required Linux
  container build slice before the first live B run in M5** (recorded in
  `docs/owner-questions.md`, `docs/slices/M4/README.md`, `docs/PLAN.md` M5 row).

## Design (short; full text D38)
- Committee of `judge_committee_size` (default 1, the paper's single construction J; 2 = §3.4),
  members asked in order, first fail stops (unanimity). Each member's data carries its index
  so record/replay has one fixture per member.
- Verdict `{"pass": bool, "critiques": [string]}`, 1..=8 critiques on fail, none on pass, D37
  text rules; D37 extraction/re-ask per member through the shared role-parameterised loop
  (`Asker` in `phases.rs`). Invalid after retries, `LlmError`, truncation, oversized reply →
  `PhaseError` with `Phase::Judge { member }`, never a fail verdict.
- Inputs: transcript and expected answer measured raw (as Phases 1–4); the run (description,
  inputs, outputs, narration) measured escaped against `max_judge_case_bytes`.
- Narration check: byte, bracket-depth and 1024-token-run caps before `syn` parses on a
  128 MiB-stack thread (`check` blocks: use `spawn_blocking`; host faults are
  `NarrationError`); reachable helpers from `run` by local path or as values; SDK `narrate`
  sites only, conservative shadowing; pass when sites ≥ 1 + decision points / 2.

## Review
- Round 1 (tests, rust, security, spec): 2 majors (untested closure/generic comma run rule
  that could abort the process; identical committee requests sharing one replay fixture) plus
  minors (shadowing, escaped caps, reachability, typed host faults); all fixed.
- Round 2 (all four, security slice): minors only (J vs B transcript measure, enum-variant /
  local `use` shadowing, two missing tests, a nit), fixed in one lead-checked cleanup push.
- Size: ~570+ production lines against ~400 (narration rules grew in review).

## Next
1. Slice 03 spec (Phase 5 loop). It must:
   - run `narration::check` via `spawn_blocking` and treat `NarrationError` as a host fault
     (fail closed, not feedback to B);
   - reject a run whose host-recorded narration is empty (backstop for static-check gaming);
   - pass J's critiques back to B only inside the escaped data section, never as free text;
   - decide whether to parse the source once and share the nesting guard with `arc-host`'s
     source gate (currently duplicated; the run limit falsely rejects ~255+ top-level items).
2. Slice 08 can start in parallel (option C, `arc-host` only).
3. Slice 07: bound B's and J's transcript on the escaped (sent) size.

## Gotchas
- Known lows accepted: a local variable named like a helper makes that helper reachable; the
  static count can be gamed by dead branches (J and the empty-narration check are the backstop).
- Polling: `gh pr view <n> --json headRefOid` with `2>/dev/null` (gh prints a long hint
  otherwise).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build
```
