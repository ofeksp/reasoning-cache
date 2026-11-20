# Handoff: <milestone> / <slice or "end"> (<YYYY-MM-DD>)

**From:** <lead id/session> **To:** next lead (via manager)

## Done
- <slice>: <one line> (PR #…, merged)

## In flight
- <slice>: <state, branch/worktree, what's left, blocking issue>

## Next
1. <slice spec path>: <why it's next>

## Decisions made (and why)
- <decision>: <reason>. Recorded in ARCHITECTURE.md? <yes/no>

## Gotchas
- <things that cost time, non-obvious behaviour, flaky tests>

## Resume
```sh
git switch <branch>
cargo nextest run -p <crate>
```
