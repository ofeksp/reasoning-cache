# Handoff: M5 / 04b the manager runs live-lite (2026-11-25)

**Done:** M5/04b, PR #165 (merged with this handoff). Decisions: D64.

## Next
1. **First real run (the manager, after merge):** from the main checkout, clean and at
   `origin/main`, in the manager session: `scripts/live-lite`. It prints this month's live-lite
   spend before and after (expect $0.000000 before: the user's first run on 2026-11-25 carries no
   `live-lite-` mark, D64) and costs about $0.002. A refusal names its reason; exit codes are in
   `scripts/live-lite --help` and spec A7.
2. **Linux evidence:** the `XDG_STATE_HOME` branch of the ledger-location check (exit 6) and its
   test only run on Linux. The approval-time CI run (or `scripts/gate-linux <head> test`) covers it.
3. Full `scripts/gate live` and the Q6 spike stay user-only (CLAUDE.md); D64 does not cover them.

## Gotchas
- Subagents share the manager's `CLAUDE_CODE_SESSION_ID` and `CLAUDE_PID`, so
  `scripts/manager-lease check` passes for leads, implementers and reviewers. With the user's
  allow rule `Bash(scripts/live-lite:*)` (ce0010f), the `[none]` rule in CLAUDE.md is the only
  barrier for them. Briefs should keep saying "never run `scripts/live-lite`".
- The no-verify hook refuses Bash command text naming git's config environment variables; put
  such text in files (Write) and post with `--body-file`.
- `kill` is a bash builtin: a `kill` stub on `PATH` proves nothing (the test uses a static grep).
- The second `$-` guard in the wrapper exits 1/127, not 64; only reachable when a caller exported
  functions named `builtin`/`exit` and ran it through `bash` (documented in D64).

## Resume
```sh
git fetch origin && git switch --detach origin/main
bash scripts/tests/live-lite.test.sh && bash scripts/tests/gate-live-lite.test.sh
cargo nextest run -p arc-llm -E 'test(live_lite)'
```
