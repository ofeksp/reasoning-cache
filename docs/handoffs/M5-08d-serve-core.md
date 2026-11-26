# Handoff: M5 / 08d serve core (2026-11-26)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** 08d `arc-serve` pure core, PR #192 (merged with this handoff). Decisions: D67 (c),
amended in review three times (D4, D5, Bounds; see the spec's "Amended" paragraphs).

**Peak context:** implementers r1 and r2 not recorded (first lead's agents are gone); r3 (gone,
left the unpushed d3c1023) unknown; r4 122k, r5 132k; lead (second) ~130k, the first lead unknown.

## Next
1. 08e (serve flow): E4's equivalence call must show each value beside its parameter
   description. It is now the only guard for every new text value (no lexical fast accept for
   text: a new name costs one T call) and for the D4 residuals listed in D5's round-3 paragraph.
2. Follow-up (proposed in PR #192, round-3 triage): Phase 3 should refuse a template slot glued
   to letters (`{{1}}kg`); today such an entry never serves (safe miss). Belongs to the next
   slice touching `arc-build` phases.
3. 08f logging: `Fallback.values` carries per-value D3/D4 results for the log.

## Gotchas
- The fast-accept-for-text assumption failed three review rounds in three forms (joined
  collections, a clause in a text value, a clause in a "single word"). Don't re-add a lexical
  shortcut for text values; the fix that held was "only build-tested text tuples skip T".
- Roman numerals are read only in upper case, so `CD`, `ID`, `MIX` in a question are
  `unexplained-number` (false miss towards S, pinned in `tests/review2.rs`).
- On 2026-11-26 PR #192's description was overwritten with 08a's text (another lead's
  `gh pr edit` on the wrong number); r5 restored it from the edit history. Check the PR number
  before editing a description.
- An implementer that ends its turn while `gate test` runs in the background loses the run:
  brief implementers to wait in the foreground with bounded loops.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-serve
```
