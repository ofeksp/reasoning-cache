# Handoff: M5 / 08g arc serve CLI (2026-11-27, interim)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done so far:** spec and spec review (PR #227; reviewer-spec and Codex `spec` folded in, see
the spec's "Spec review", 08g entry), round-1 assignment r1a (everything independent of 08f2),
`ready 9a07fd7dd283754af78081a5eb0fa75d5cb39126 r2`. Decisions: D67 (b) amended (input-scan
fix), D67 (f) part 1 started. PLAN Follow-ups added in this PR (manager's go): calibration file
in the macOS ACL row, `hf_` in provenance for library callers, a library caller's recording
client vs its lookup.

**Peak context:** implementer r1a 272k (handed off, local commit, no marker), successor (token
`r2`, renamed from `r1a2`) 232k; first lead ~230k (this interim handoff).

## In flight
- Branch `m5/08g-serve-cli`, head `9a07fd7` (+ this handoff). `arc serve` runs up to a stub
  (`NOT_YET` at the end of `run_with` in `crates/arc-cli/src/serve.rs`); `serve_cli.rs`
  assertions on `NOT_YET` change when the stub goes.
- **Blocked on 08f2 (PR #226)** for r1b: the logging serve (log outcome beside
  `Result<Served, ServeError>`), the error-record constructor, the result's per-role cost and
  model ids, the open-time overlap refusal. r1b = the rest of G1 (embedder, calibration parse
  against the profile, client, store key, D58 c, open, serve), G2 output (incl. M8/B3 text
  window), G4 e2e and fixtures, logging (G5's error records, `--log-raw-question`). The PR's
  "Notes for the next implementer" has the details.
- Review has **not** started. Round-1 review (reviewers: spec, tests, rust, security, codex)
  runs on r1b's `ready` head. Triage must include the r2 pre-ready Codex rejections in the PR
  body (#1 stub by design; #4 `hf_` tokens in build inputs, proposed follow-up) as
  "Codex (pre-ready)".

## Gotchas
- `scripts/mark-ready` and `wait-pr` accept only tokens `^r[0-9]+$`: name r1b's token `r3`.
- `docs/slices/M5/08-invocation-serve.md` is also edited by 08f2 (#226) and 09c (#225): expect
  a merge of `main` before approval.
- The Edit tool decoded a literal backslash-u escape in the spec text into its character; the
  spec now describes it in words.
- `dirs::state_dir()` is `None` on macOS: the serve log is under `HOME/Library/Application
  Support` in tests with a private `HOME`.

## Resume
```sh
git fetch origin && git switch --detach origin/m5/08g-serve-cli
cargo nextest run -p arc-cli serve
```
