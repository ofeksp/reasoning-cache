# Handoff: M5 / 09a arc-build cleanup (2026-11-27)

**Done:** 09a, PR #218 (merged with this handoff). Decisions: D68 (a: Phase 3 size as Phase 4
measures it; b: secrets in built text fail the attempt / drop the Stage 2 tuple, all clients
scanned, documented limits; c: glued slots).

**Peak context:** implementer r1 278k (resumed once at ~275k for the one `mark-ready` command after
the lead's token-format mistake), r2 210k, r3 134k; lead 210k at handoff.

## Next
1. **09c (manager's request, 2026-11-26):** Phase 3 must check that the template rendered with the
   seed values reproduces the seed input (wrong-answer major from #223's spec review: a template
   that says "difference" for a "sum" seed is witnessed and fast-accepted). Do it after 08e2
   merges: reuse means moving `arc-serve`'s `render`/`same_words` into `arc-build` and switching
   `arc-serve` to it in the same PR (arc-serve was out of bounds for 09a). Reviewers: security,
   tests, rust, codex.
2. Proposed deferrals (PR #218 description, "Proposed deferrals"): scan each Phase 5 candidate and
   each Stage 2 tuple before compile/judging (`implement.rs`, `root.rs`); legacy glued templates
   (`{{1}}kg`, `flag_{{1}}`, `{{1}},5`, `({{1}},{{2}})`) can still fast-accept at serve when
   loaded from an old cache (next `arc-serve` slice, 08f); D67 b's raw-prose input scan refuses
   LaTeX (`\frac`) with a live client: scan caller prose as a JSON string (manager's call).
3. Not done here, row kept: "Size cuts skipped in 02b" lives in `arc-host` (stale file names in the
   row); retarget to the next `arc-host` slice.
4. Follow-up from the manager: `same_words` ignores internal whitespace runs (`render.rs:134`,
   #223 B2, minor).

## Gotchas
- Assignment tokens must look like `r1`, `r2`, ... (`scripts/mark-ready` refuses others).
- The scratchpad is shared between leads of one manager session: a generic `pr.md` draft file put
  09a/09b text onto PR #217. Always `gh pr edit <n>` with the explicit number and a body file name
  unique to the agent and PR.
- `withhold_secrets` scans each diagnostic in three forms (raw, as a JSON string, backslashes
  removed); a benign backslash diagnostic may be withheld (accepted residual, D68 b).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build secrets glued
```
