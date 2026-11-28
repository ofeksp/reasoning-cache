# Handoff: M5 / 15b pre-M6 serve and tooling fixes (2026-11-28)

**Done:** M5/15b, PR #268 (merged with this handoff). Decisions: D75 (a-d).

**Peak context** (`docs/ORCHESTRATION.md`, Context budget): implementer r1 277k (handed off
at the threshold before part b), r1a 292k, r2 287k, r3 265k; lead 213k.

## Next
1. M6 eval harness: `ServeSession::open(store, env)` no longer takes a lookup; recording and the
   run cap come from the client (`LlmClient::records_fixtures`, `LlmClient::run_cap`). Live
   `scripts/showcase`/`scripts/seed-sweep` now build `arc` themselves at a clean `HEAD`
   (stub `cargo` in tests) and record `arc: {revision, sha256}` in `run.json`/`sweep.json`;
   `--arc` matters only in replay. The hit-answer parser and `fallback_matches` live in
   `scripts/lib/showcase_report.py` and `e2e_mvp` calls them.
2. Proposed Follow-ups (hardening freeze), from the triage comments on #268: build from a
   private checkout of `HEAD` with a controlled cargo config (cargo config files under `HOME`
   or `CARGO_HOME` can still set rustflags or a wrapper; D75 b records it); a trusted build
   record outside the run directory authenticating revision and digest (a resume and the
   sweep's handed `ARC_SHOWCASE_ARC_*` identity are trusted because the run dir is owner-only).

## Gotchas
- A live showcase run recorded before this slice (no `arc` identity in `run.json`) cannot be
  resumed live; merge between live runs.
- The live `--out` must be outside the repository or under an ignored path (`runs/`).
- Every JSON decode of untrusted text goes through `json_value` (catches `RecursionError`);
  this class came up twice in review.
- The `no-verify` hook refuses shell text containing `-n`-like tokens (e.g. "git-reading");
  write such text with Write/Edit.

## Resume
```sh
git fetch origin && git switch --detach origin/main
bash scripts/tests/showcase.test.sh && bash scripts/tests/seed-sweep.test.sh
bash scripts/tests/showcase-answers.test.sh && bash scripts/tests/sweep-report.test.sh
cargo nextest run -p arc-serve -p arc-llm
```
