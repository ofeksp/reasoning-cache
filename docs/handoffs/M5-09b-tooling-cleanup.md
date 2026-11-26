# Handoff: M5 / 09b tooling cleanup (2026-11-27)

**Done:** 09b, PR #219 (merged with this handoff). Decisions: none.

**Peak context:** implementer r1 277k (resumed once at ~265k for the one `mark-ready` command after
the lead's token-format mistake), r2 263k, r3 172k; lead 230k at handoff.

## Next
1. **B1 timing:** the script-test phase met 150 s in rounds 1 and 2 (medians 122 s, 134 s) but not
   in round 3 (156.5 s), measured while another session's `gate-pr full` and `gate full` ran
   (load 4-30); round 3 adds about 1 s to three jobs. Re-measure once with both gate slots free;
   if it is over 150 s on an idle machine, reopen the row with the numbers.
2. Follow-ups listed in the PR: a cancellation test for a TERM-resistant covered test; a real
   transcript `cwd` over 4096 characters is not listed by `context-budget --recent`.
3. Still open (not done here): the `.claude/settings.json` part of the tooling/05 row (the user's
   file).
4. Manager note (2026-11-26): `git-env-isolation.test.sh --case scripts/tests/container-entry.test.sh`
   failed once in #217's merge gate ("FAIL unreadable oom count", `container-entry.test.sh:147`)
   under load ~25, then passed 5/5 alone. 09b did not touch that test; it may be timing-dependent
   under load. Look at it if it recurs.

## Gotchas
- The gate's script-test phase now runs each script test once, inside its isolation case (by its
  path, under a nested `run-in-group`); every script test must start with the env-reset line
  (`resets_first` checks it).
- `docs.yml` runs only by hand now; `merge-pr` runs `gate docs` locally before every docs-only merge.
- Shared scratchpad: keep PR body drafts and logs under agent- and PR-unique names, or inside the
  agent's own worktree.

## Resume
```sh
git fetch origin && git switch --detach origin/main
scripts/tests/manager-status.test.sh && scripts/tests/git-env-isolation.test.sh --controls
```
