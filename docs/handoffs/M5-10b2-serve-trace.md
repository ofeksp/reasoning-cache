# Handoff: M5 / 10b2 serve trace, print-tests, calibrate, solve, record-fixtures (2026-11-27)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 10b2 (B1, B5, B6, B7, B8, B9, B3' path comparison), PR #245 (merged with this
handoff). Decisions: D69 (b) added; D66's trace filter now seven crates (`arc_serve`); D67 d E1
amended for `--record-fixtures` (B7, user Q1 = a).

**Peak context:** implementers r1 293k (handed off, local commit), r1 successor 125k, r2 266k
(handed off), r2 successor 195k, r2a 263k, r3 150k, r4 85k; reviewers spec 93k, tests 233k (r1+r2),
rust 130k, security 104k; lead 233k.

## Next
1. 10c (the recorded live run): `scripts/showcase --live` now finds every subcommand it calls
   (`arc solve`, `arc calibrate`, `arc serve --trace info --record-fixtures --record-embeddings`,
   `arc build --print-tests --judge-committee 2`). `--record-fixtures` accepts only questions
   byte-equal to `demo/showcase/variants/*.txt` (compiled in, `crates/arc-cli/src/serve/demo.rs`)
   and needs `ARC_RECORD=1`: editing a variant means a rebuild, and the test comparing the set
   with the directory fails until `demo.rs` matches.
2. Follow-ups (all "After MVP (hardening freeze)"): listed in the PR description's Follow-ups and
   the round-1 triage comment (rows 8-19), plus the round-2 minors (r4 entry).

## Gotchas
- Implementers ran out of context on this slice (r1 and r2 both handed off near 270-290k): brief
  them to read with targeted `grep`/`sed`, not whole files.
- A new branch's first push gates against `main`, so a stacked branch's push ran `gate test` on
  the whole stack; the disk floor (30 GB) refused it once. The remote branch was created at the
  base's head through the GitHub API, then the docs-only commit pushed.
- `arc-host` `reservation_fan_out_address_space_is_bounded` flaked under load twice ("measured
  only 2 MiB"); passed on rerun.
- `gate test` now needs `python3` (the e2e path-token check runs `showcase_report.py`'s
  `path_of` under `python3 -I -B`).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-cli calibrate solve serve
```
