# Handoff: quality / 08 secret scan (2026-11-23)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** quality/08 secret scan, PR #123 (merged with this handoff). Decisions: D50 (b), (d)
amended in place; D61 unused.

## Next
1. Manager: remove the quality/08 row from `docs/PLAN.md` Follow-ups (the split-secret
   exclusion is closed).
2. Slice 07 / 05: `scan.rs` now carries a per-body "role" through the streaming visitor (body →
   `content` → block → member) and keeps rebuilt text/thinking views in a separate `Scan` on the
   same budget. Any change to the scanner keeps that separation: the rebuilt views must never
   append into the original per-field/per-level buffers (Codex round 1, item 2).

## Gotchas
- The view must follow the reader's per-block semantics exactly (`ContentBlock` decodes through a
  `Value`: last member wins, non-string included). Two review rounds each found one place it did
  not; differential tests against `decode_response(..).text()` use raw JSON because `json!`
  drops duplicate keys and sorts keys (a truncated `json!` body puts `text` before `type` and
  silently tests nothing).
- `SCAN_WORK_PER_BYTE` is now 64 (was 35); memory is not bounded by the work count alone (many
  small strings have fixed overhead), worst case about 6 GiB at the 96 MiB fixture cap, accepted
  for a user-run record job.
- Don't push to the PR branch while `scripts/codex-review` runs: a moved head makes it keep the
  report instead of posting it (happened in round 1; the lead posted the kept report by hand).
- `clean-targets.test.sh` B7 timing failed twice under load (load ~30) during this slice; passed
  on re-run (already a Follow-ups row, target quality/06).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```
