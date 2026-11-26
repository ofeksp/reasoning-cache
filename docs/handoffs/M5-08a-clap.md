# Handoff: M5 / 08a clap (2026-11-26)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** 08a (clap replaces lexopt in `arc-cli`), PR #198 (merged with this handoff).
Decisions: D53 (a) amended (no new number). The amended row now also states: a usage error always
wins over help (help is answered only for an otherwise valid command line); a `--` or a bare `-`
before the subcommand is refused; a subcommand error can be reported before an earlier unknown
flag.

**Peak context:** implementer r1 unknown (paused lead's agent gone), r2 143k, r3 84k; lead r1
unknown (replaced), lead r2 ~105k.

## Next
1. 08g (`arc serve`, `--source-model`): adding a build flag is one name in `BUILD_VALUE_FLAGS`
   plus one `single_value(m, "<name>")?` line in `parse_build` (values are read by name, R-2).
   `serve` has only optional flags: the `--`/bare-`-` refusal in `check_raw` and the
   non-swallowed `MatchesError` in `count`/`single_value` are what keep its flags from being
   silently dropped; keep both, and keep `check_raw` in step with any new subcommand.

## Gotchas
- clap's `allow_external_subcommands` turns anything clap can't match before the subcommand
  (`--`, `-`, a non-UTF-8 name) into an external subcommand that swallows the rest. `check_raw`
  (args.rs) refuses those before clap runs; the dispatch fallback arm is an error, not reached.
- `scripts/wait-pr --ready` matches the whole comment body: the marker comment must be the
  marker only (r1's had extra text and didn't match).
- Help-after-bad-argument behaviour differs from lexopt on purpose (D53 a); the Codex suggestion
  to re-create lexopt's in-order semantics was declined (triage comment on #198).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-cli
```
