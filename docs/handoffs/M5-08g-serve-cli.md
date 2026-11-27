# Handoff: M5 / 08g arc serve CLI (2026-11-27)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 08g, PR #227 (merged with this handoff). Decisions: D67 (b) amended (input prose scan),
D67 (f) (the CLI). Round 1 full review; round 2 cut short by the user's decision (2026-11-27,
shortest path to 10c): one targeted fix (C2-2) and no further review of it. Triage:
PR comment #issuecomment-7214472174 plus the deferrals below.

**Peak context:** implementer r3 286k (handed off), r4 240k, r5 197k, r6 117k; r1a/r2 per the
interim handoff (272k, 232k); first lead ~230k (interim), replacement lead 164k.

## Next
1. **10c live run**: `arc serve` works end to end on replay (`e2e_serve_cli`); a LaTeX query,
   transcript or golden label passes the build's input scan on a live client, a JSON transcript
   holding LaTeX included.
2. **Pending manager decision (C5)**: switch the serve log's extra scan in
   `crates/arc-serve/src/session.rs:277` to `may_contain_secret_in_prose` and flip
   `a_raw_question_with_a_backslash_loses_its_raw_part_today`; until then `--log-raw-question`
   drops the raw part of a LaTeX question on a live client (D67 e says so).
3. **Deferred, "After MVP (hardening freeze)"** (proposed for PLAN Follow-ups): round-1 rows in
   the triage comment; round 2: C2-1/R2-m1 a key split across text blocks of a body escaped
   twice passes the prose scan (bounded repeated decode suggested); `{\"o}…` LaTeX umlaut-led
   texts refused (rust r2-m1, tests nit; quoted-name-and-colon rule suggested); Codex r2 minors
   3 (keyless escaped-body fixture split point) and 4 (bare-calibration test changes the cwd,
   safe under nextest only); r6's second fix (`4f78c99`) has had no Codex or reviewer read.
4. `e2e_serve_cli` compiles a guest but is not in nextest's `function-build` group
   (`.config/nextest.toml`).

## Gotchas
- G5 now refuses before D58 c, so `arc build` with a plain path never reaches D58 c's refusal;
  its unit tests are its only coverage.
- `e2e*` binaries run only in `gate full`: run `e2e_build_cli`/`e2e_serve_cli` by hand after
  touching serve or store-path code.
- Disk sat at the 30 GB gate floor through this slice; implementers freed only their own
  `target/debug/incremental`.
- The prose scan (`scan::prose_may_contain`) churned in every round: each narrowing for LaTeX
  opened an escaped-body case. Any next change needs both the LaTeX and the escaped-split-key
  tests in `driver/tests/input_scan.rs`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-cli serve && cargo nextest run -p arc-cli --test e2e_serve_cli
```
