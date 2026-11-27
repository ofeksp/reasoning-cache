# Interim handoff: M5 / 10b and 10c spec (2026-11-27)

**Done:** the 10b (split 10b1/10b2) and 10c sections of `docs/slices/M5/10-showcase.md`,
spec-reviewed (reviewer-spec and Codex `spec` at `3d00fef`, all findings but one Codex minor
taken; outcomes in the spec's Spec review section), PR #235 (docs only). Not started: 10b1's
implementation. The lead hands off at ~255k context.

**Peak context:** lead about 255k; reviewer-spec about 105k.

## Next
1. The manager reviews and merges #235 (docs only, `gate docs`), and answers Q1 (serve
   recording: options a/b/c, a recommended), and confirms Q2 (`--judge-committee 2`) and Q3
   (S solves the seed live, +$0.50).
2. The user's go for 10c: hard worst case **$12.00** (caps only: solve $0.50 + build $8 + 7
   serves × $0.50), expected about $1.10. Only after 10b1 and 10b2 merge.
3. 10b1 (a fresh lead, now; no Rust file, no conflict with #227): branch
   `m5/10b1-showcase-script`; `demo/showcase/*` (seed, golden, `caps.env`, `variants.tsv`,
   `variants/NN-*.txt`, `dev.tsv`, all byte-exact from the spec), `scripts/showcase`,
   `scripts/lib/showcase_report.py`, `scripts/tests/showcase.test.sh` (with
   `scripts/tests/showcase/transcript.txt`). Reviewers per the spec header: tests, codex,
   security.
4. 10b2 after 08g #227 merges: re-check the "Re-check when 08g merges" list in the spec first,
   then detail its spec (B1, B5–B9, B7 only if Q1 = a) and split it into two assignments.

## Gotchas
- The session scratchpad is shared across the manager's subagents: tell reviewers to write
  their report files under a unique name (this round a reviewer first posted an older 10a
  report from a shared `r.md`; corrected in place, same comment id).
- Compound shell commands with `cd` and pipes can be refused by the worktree-isolation check:
  write helper scripts into the worktree and run them plainly.
