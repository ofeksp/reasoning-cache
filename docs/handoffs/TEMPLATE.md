# Handoff: <milestone> / <slice or "end"> (<YYYY-MM-DD>)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** <slice>, PR #<n> (merged with this handoff). Decisions: <D-numbers or none>.

## In flight
- <only for an interim handoff: state, branch, what's left, what blocks it>

## Next
1. <slice spec path or name>: <what it needs from this slice>
2. <follow-ups for later slices, with the slice they belong to>

## Gotchas
- <what cost time, non-obvious behaviour, flaky tests>

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p <crate>
```
