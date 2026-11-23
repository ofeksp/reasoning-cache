# Handoff: quality / 07 contracts (2026-11-24)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md.

**Done:** quality/07 one owner per shared contract, PR #126 (merged with this handoff).
Decisions: none (D61 reserved, unused; D38 (c) now names `arc_host::parse_limits`).

## Next
1. quality/05 (test support): new tests landed in `arc-host/src/parse_limits/tests.rs`,
   `arc-embed/src/capped.rs` (inline tests), `arc-llm/src/pricing/tests.rs`, `arc-build/src/cost/tests.rs`
   and `implement/tests.rs` (`previous_reuse_is_bounded_as_sent`); move them with the rest.
2. Proposed follow-ups (PR #126 body): `arc-llm`'s replay loader keeps its own capped read
   (`arc-llm` has no workspace dependency; a std-only leaf crate would cover all five readers);
   `json_len` cannot replace `sent_len` (that measures escaped text, so it needs the string).
3. The PLAN follow-up "after a failed reuse, `previous` is not measured against
   `max_reply_bytes`" is closed by this PR (spec item 5).

## Gotchas
- Net line count went **up** (+71 total lines, about +42 excluding comments and blanks, over
  the touched production files): the round-1 -4 came from compaction the reviewers rejected;
  the shared modules carry documented public API and item 5 adds behaviour. The duplicated
  walks, threads, name formatting and reads are gone. Owner's call recorded in the approval
  request.
- `max_cost` must look the models up before serialising (only `max_cost_counted` counts up
  front); a test pins the order inside the private `bound`, not in `max_cost` itself.
- `arc-host` test `locked_shared_target_holds_the_fixture_lock` failed once for the security
  reviewer under parallel load and passed alone (not touched by this PR).
- `scripts/mutants` survivor `gemma/load.rs` `>`/`>=` after the capped read is equivalent
  (needs a file that grows during the read).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-host -p arc-build -p arc-embed -p arc-llm
```
