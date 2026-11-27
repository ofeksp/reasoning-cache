# Handoff: M5 / 10b1 showcase script, seed and report (2026-11-27)

**Done:** 10b1, PR #236 (merged with this handoff). Decisions: none new (B3q in the spec records
the user's Q1-Q3 answers as `caps.env` switches).

**Peak context:** implementer r1 263k, r2 217k, r3 160k; lead about 195k.

## Next
1. 10b2 (after 08g #227): re-check the flag names `scripts/showcase` already passes against the
   stub (`solve --question/--out/--replay/--max-cost`, `build --source-model/--print-tests/
   --judge-committee/--trace`, `calibrate --store/--dev/--out/--embedder/--record-embeddings`,
   `serve --trace/--max-serve-cost/--record-fixtures`) and the `answer` line format (08g at
   `fa1eb4a`); then add only the `path` column comparison to `summary_lines` in
   `scripts/lib/showcase_report.py`. B7's flag must be named `--record-fixtures` or the script
   and its preflight check updated: the live preflight refuses unless `arc serve --help` lists it
   (`SERVE_RECORD=fixtures`, the default since Q1 = a).
2. `--demo-dir DIR` (manager request for more seeds): not done; r3 judged it well over ~60
   lines. Its own small slice: every `demo/showcase` read goes through DIR, live requires DIR
   tracked and clean in git, absolute cap ceilings (build ≤ 10, solve ≤ 0.5, serve ≤ 0.5,
   count ≤ 12), DIR recorded in run.json and checked on resume.
3. Follow-ups, all "After MVP (hardening freeze)": the PR's Follow-ups section and the two
   triage comments (rows marked defer): docker from PATH in preflight / a free `arc preflight`,
   transcript secret scan, symlinked `fixtures/` on resume, control chars in the summary, FIFO
   and size checks before parse, report aggregate bound (11 steps exceed B4's 20 streams; `show`
   section can pass 1 MiB), local paths outside the three roots, key reaching show/calibrate,
   stale lock / surviving `arc` child, owner-check-to-mkdir gap, many unlisted step dirs on
   resume, variant files re-read after the comparison.

## Gotchas
- Accepted deviation: a step's `status` holds the raw exit code (128+N for a signal), not
  `signal N`; bash cannot tell 130 from SIGINT.
- A killed run leaves `RUN_DIR/lock`; remove it (`rmdir`) before `--serves-only`.
- `end-of-file-fixer` would add newlines to the question files: `demo/showcase/` is excluded in
  `.pre-commit-config.yaml`.
- Untracked files in a worktree change the `gate test` pass stamp: keep Codex logs and PR body
  files under `target/`.
- An implementer may end its turn while waiting on its own background gate; resume it with
  `SendMessage` (allowed: it stopped before its marker, below 250k).

## Resume
```sh
git fetch origin && git switch --detach origin/main
scripts/tests/showcase.test.sh
```
