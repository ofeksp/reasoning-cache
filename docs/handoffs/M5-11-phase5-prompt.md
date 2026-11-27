# Handoff: M5 / 11 Phase 5 prompt fixes (2026-11-27)

**Done:** M5/11, PR #246 (merged with this handoff). Decisions: D70 (a-d: the `arc_guest`
reference and its drift test, the stated narration rule, B's cache layout, the build-feedback
filter).

**Peak context:** implementer r1 299k (handed off at the threshold; the gate failed only on
main's H7, fixed by #247), r2 145k (round-1 successor, briefed as r1a; `mark-ready` takes only
`r<digits>`), r3 176k (fix round 1); lead ~240k.

## Next
1. **Manager, after the merge (paid, the manager's call):** re-record the Q6 spike, which this
   slice deleted because every B request changed (cap $4.00, D65):
   `ARC_LIVE=1 ARC_Q6_SPIKE=1 ARC_BUDGET_USD=4 cargo nextest run -p arc-build --run-ignored only -E 'binary(=e2e_q6_spike)' --retries 0`
   Then repeat the live Maya build to compare root tries and `cache_read_tokens` against
   `/private/tmp/claude-501/live-maya-{1,2,3}/` (expected: B Phase 5 calls after the first read
   about 2.1k tokens each; B Phases 1-4 show no cache write; estimate -$0.024 per build, -18% of
   B's input cost, PR section "A6").
2. If #245 merges first: regenerate `crates/arc-cli/tests/fixtures/build` (free; command in the
   PR's "Fixtures (A9)" section, restore `embeddings/` afterwards).
3. After #245 merges: fix `crates/arc-llm/src/client.rs`'s module doc (line 10) on `cache_ttl`
   (B now overrides the top-level breakpoint), in any arc-llm slice.
4. `docs/PLAN.md` Follow-up "B's prompt cache in analysis Phases 1-4" is resolved by D70 c.
5. Option for the manager: an `arc_guest` helper returning a parsed `Value` with the SDK `Error`
   would remove the `Outputs::get` error class at the source (out of this slice's scope).
6. Round-2 Codex minors, deferred to the next arc-build slice that touches the Phase 5 prompt
   (triage comment on #246): the stated glob rule is stricter than the check for
   `use arc_guest::host::*` (conservative, harmless); `reference_import_paths_build` would accept
   a `use ... as HostError` alias of the wrong type; the WIT alias reader rejects a trailing
   `//` comment (false drift failure). The A2 parser reads only a signature's first line (a
   wrapped one fails loudly).
7. After MVP (hardening freeze): filter cargo status lines in the host before the log-tail cap;
   strip or refuse a `fallback` response block carrying `cache_control` before a re-ask echoes it.

## Gotchas
- The "narration failure" in the live runs was the static check (D38 c), not J: J passed every
  root. B was told only "more for branches and loops"; the rule is now stated exactly.
- Words in the Phase 5 prompt reach other crates' request assertions (`Unsupported` in arc-cli
  C8, `multiply` in a reuse test): run the arc-cli lib tests after editing the reference.
- A WIT mutant breaks arc-host's build; run the arc-build test binary directly
  (`cargo test -p arc-build --lib --no-run` prints its path).
- Branch names: `M5/...` fails on this case-insensitive disk because `refs/heads/m5/` exists;
  use lowercase `m5/`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-build -E 'test(api_reference) | test(prompt_cache) | test(narration_rule)'
```
