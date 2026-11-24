# Handoff: M4 / 15a builder reply parsing (2026-11-24)

**Done:** 15a, PR #134 (merged with this handoff). Decisions: D57 (a)–(e) (`proposed (M4/15a)`);
D37 and D44 f amended. Triage group 1 (C5, C3, C1, C15, C14) closed.

## Next
1. 15b (`docs/slices/M4/15b-phase3-checks.md`, PR #143, spec reviewed): starts from a branch
   that contains 15a. It appends D57 (f) onward. Its Phase 3 checks add template problems:
   they must go through `validate::Capped` / the shared counting line (`phases::more_line`) so
   the exact "N more problems" count keeps surviving `summarize` and `check_artifact`.
2. M5 prompt tuning: lookalike `<` characters (e.g. U+FF1C) are not escaped in the data section
   (security info 1, pre-existing since D37); a single problem larger than the room left is
   dropped and counted, not cut (accepted by the spec).

## Gotchas
- Problem lists: every host problem starts with its own subject; a line equal to the counting
  line's exact text is folded into `summarize`'s count. A new problem source must not prefix
  counting lines (`check_artifact` shows how).
- The duplicate check replaces the `Value` parse (`phases::Unique`, one pass); keep any new
  reply parsing on `parse_artifact` so B, J and T all get it.
- `max_reply_bytes` has a 1 KiB minimum now; tests that need a tiny cap pad their replies.
- Writing spec text through a file tool turned `\u` escapes into the characters; check escapes
  in specs after writing them.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build
```
