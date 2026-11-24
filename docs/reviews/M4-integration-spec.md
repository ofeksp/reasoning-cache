# M4 integration review (spec / paper fidelity), main @ b3d6dabd6f11c061b786bcf4887da5cf939cd9ed

Reviewer: m4-int-spec. Read-only worktree at that commit. Paper text: arXiv:2611.09891v1 HTML,
§2.2.1 (Construction), §2.2.2 (Invocation), §3.4 (Cache construction / perturbation judges).

**Headline: minor.** 0 blocker, 0 major, 2 minor, 5 nit.

## 1. M4 acceptance concepts → code + tests

| Concept (PLAN M4 / §2.2.1) | Code | Tests |
|---|---|---|
| Phase 1 isolation, 2 decomposition, 3 parameters (template, description, format example, validity range), 4 plan (bottom-up order, root, host-set granularity, tools) | `phases.rs:83-197`, `artifacts.rs`, `validate.rs:103-295` | `phases/tests.rs`, `validate/tests.rs` |
| Phase 5 loop: reuse search first, write, build (syntax), static narration check, dispatch with original params (root) / B's `test_inputs` (helpers, D39 b), J, feedback, register | `implement.rs:421-518`, `733-833`, `844-912` | `implement/tests.rs` 379-1495 (e.g. `critiques_are_fed_back_as_data` 870, `reuse_accepted_registers_alias_without_build` 1157) |
| Max-iteration cap | `implement.rs:459`, `513-517`; `config.rs:223` (default 5, ceiling 20, zero rejected) | `iteration_cap_with_failing_judge` (implement/tests.rs:990) |
| Cost cap | `cost.rs:296-349` (reserve under one lock, cap checked against spent + in flight + estimate), `phases.rs:323-326` (the only `.complete(` in arc-build), primitives `cost.rs:429-448` installed only by `driver.rs:585-597` | `cost/tests.rs:80-464`, `cost_cap_ends_loop` (implement/tests.rs:1567), `m3_a_refused_primitive_ends_the_build…` (driver/tests.rs:510) |
| Pipeline caps (calls, builds, bytes, wall time; D52 e) | `cost.rs:222-244`, `311-349`; `driver.rs:446-472` | `each_cap_ends_the_build_before_the_call_that_would_exceed_it` (driver/tests.rs:876), `wall_time_cap_returns_in_time_with_a_build_in_flight` (1163) |
| Static narration check (present + commensurate with control flow) | `narration.rs:52-131`, run before dispatch `implement.rs:791-799` | `narration/tests.rs`, `narration_problems_block_dispatch` (implement/tests.rs:539) |
| J committee, unanimity | `judge.rs:112-139` | `judge/tests.rs` |
| Root Stage 1: root on original params, J vs transcript **and** golden | `root.rs:250-279`, `387-423` | `stage1_uses_phase3_values_and_golden` (root/tests.rs:205), `stage1_fail_makes_no_t_call` (220) |
| Root Stage 2: T extracts from raw input, run, J; N rounds | `root.rs:287-298`, `359-381` | `stage2_runs_on_extracted_values` (256), `first_failing_round_stops_stage2` (352), `t_calls_metered_by_build_budget` (368) |
| Registration of template + original input, many-to-one onto the root | `root.rs:507-520`, `driver.rs:657-661`; store round trip `store.rs:520-530` | `passes_and_registers_both_keys` (root/tests.rs:164), `registration_all_or_nothing` (615), store tests |
| End to end | `driver.rs:385-440` | `tests/e2e_build.rs` (rebuild GSM8K, load from disk, IS1 hit on a reworded variant), `arc-cli/tests/e2e_build_cli.rs:199` (replayed `arc build`) |

All concepts are implemented and tested. Paper behaviour checked and matching: Phase 5 searches
the build's registry before writing (`implement.rs:450`, per-sample isolation as in §3.4);
narration problems block dispatch; a failed candidate's critiques go back to B as data; only a
root that passes Stage 1 and all N Stage 2 rounds can be registered (`ValidatedRoot` has no
public constructor, `root.rs:72-81`); both keys resolve to one `EntryRecord`.

## 2. Do the caps bound work and money? (walked)

- Every B/J/T call goes through `Asker::ask`, which reserves against `BuildBudget` before
  `LlmClient::complete` (`phases.rs:323-325`); `grep '\.complete('` finds no other call site in
  arc-build. The M2 guard sits under it.
- Primitive calls from dispatched functions are metered by `PrimitiveMeter`, which only the driver
  installs (`driver.rs:585-597`); arc-host refuses to send without a ticket (`arc-host/src/llm.rs:278-279`).
- The client retries only unbilled outcomes (`arc-llm/src/client.rs:823-840`), so one reservation
  covers one billed attempt. A reply from an unknown served model is priced at the dearest rate
  (`arc-llm/src/pricing.rs:429-433`), and a failed or dropped call keeps its estimate (`cost.rs:392-396`).
- Work: candidates ≤ `max_function_iterations` per function, functions ≤ `max_functions`,
  attempts ≤ 3, and all of these are cut by `max_builder_calls` 160, `max_judge_calls` 160,
  `max_target_calls` 32, `max_candidate_builds` 64 (plus at most one uncounted probe build for
  each failed build, D52 f), and wall time 2 h. The `run` loop restarts only while
  `attempts < build_attempts` (`driver.rs:649`, `663`). No unbounded path found.
- Known residuals (primitive call after return, response-byte counting, compile deadline) were
  not re-checked.

## 3. Findings

### m1 · minor · walked · `crates/arc-build/src/artifacts.rs:10-11`, `crates/arc-build/src/implement.rs:453-456`
**Problem:** Phase 1's `Isolation::expected_output` is documented as "the correctness reference of
Phase 5", and slice 01's spec says the same (`docs/slices/M4/01-builder-phases.md:37-38`). The
paper agrees: the expected output "serves as the correctness reference against which candidate
implementations are tested in Phase 5" (§2.2.1 Phase 1). But nothing reads it after Phase 2. The
only reads are `validate.rs:32` (non-blank) and the Phase 2 data (`phases.rs:133`). The Phase 5
judge gets `Reference { transcript, expected_answer: None }` for every candidate, root included.
D41 d records "transcript only" but never mentions the Phase 1 output. So a documented paper
concept is computed and paid for, then dropped, and the doc comment is wrong.
**Impact:** low today. The transcript holds S's answer, and Stage 1 checks against the golden
label. But the doc and spec claim a check that does not exist.
**Fix:** either pass `expected_answer: Some(analysis.isolation.expected_output)` for the root
candidate in Phase 5 (the paper's design; helpers stay transcript-only), or record in D41 d that
Stage 1's golden check replaces it and fix the doc comment.

### m2 · minor · walked · `crates/arc-build/src/root.rs:287-298`, `crates/arc-build/src/judge.rs:118-133`
**Problem:** When T's extracted values equal the Phase 3 values (the normal case, and the exact
case in `tests/e2e_build.rs:121-122` vs `102-103`), each Stage 2 round runs the same deterministic
root again. It then sends J a request byte-identical to Stage 1's:
`{"member", "function": CandidateRun{description, inputs, outputs, narration}, "reference"}`,
where `Outputs` is key-ordered, so the JSON is identical. That is N × committee extra J calls per
attempt (default 3) on evidence that has not changed. Each call is another chance of a false J
fail, so a correct root passes with probability p^(1+N) instead of p, and with
`build_attempts = 1` one spurious fail throws away the whole build's spend. §2.2.1 says the round
trip is repeated "to test robustness to variance in the extraction process". Identical rounds test
J's variance, not T's.
**Fix:** if a round's extracted values equal the Stage 1 payload, and Stage 1's run made no
primitive calls (so the run is deterministic), count the round as passed without re-running or
re-judging, and record this in D44 d. Or record in D44 d that identical rounds are re-judged on
purpose.

### n1 · nit · cited · `crates/arc-build/src/root.rs:307`, `crates/arc-build/src/phases.rs:153`
The second entry key is the raw `query`, but the template is derived from Phase 1's
`Isolation::input`. The paper registers "the original user input", which Phase 1 "extracts …
from the query". D44 h says "raw query" but gives no reason for it over `isolation.input`. When
the query wraps the problem (a prefix or instructions), the two keys are different kinds of text.
Add one sentence to D44 h. It is defensible: IS1 sees raw queries.

### n2 · nit · cited · `crates/arc-build/src/lib.rs:35`, `crates/arc-build/src/root.rs:127`
These say Stage 1 is judged "against the golden label". The code judges against transcript and
golden (`root.rs:250-253`), as §2.2.1 says. Fix the doc wording.

### n3 · nit · cited · `docs/ARCHITECTURE.md:25`
The concepts row says "the per-build cost cap in 03c" with no D43 link and no mention of the D52 e
pipeline caps or the D52 h `Exhausted` retry. A reader looking for PLAN M4's "max-iteration and
cost caps" lands here. Add "D43; pipeline caps and retries D52 e/h".

### n4 · nit · cited · `docs/ARCHITECTURE.md:78` (D44 b)
D44 b says the golden label must fit `max_text_bytes`. The code checks
`min(max_text_bytes, max_query_bytes)` as sent (`root.rs:112`), per D52 g. D44 has no
"amended by D52 g" pointer, while D46 c does have one for D52 h.

### n5 · nit · cited · for M5 · `crates/arc-build/src/root.rs:484` (EntryPoints resolve via D13)
§2.2.2 IS1 accepts a hit when the similarity "exceeds" the threshold. The registry accepts ≥
within `SCORE_TOLERANCE` (D13, D49 b). This makes no practical difference, but M5's IS1 slice
should cite D13/D49 as the recorded rule instead of the paper's strict ">".

## 4. Drift (ARCHITECTURE / PLAN vs code)
Apart from n2–n4, the docs match the code: D37–D46, D52 and D53 describe the driver, budget,
root validation, store and CLI as implemented. Defaults agree with `config.rs:89-231`
($10 cap, 5 iterations, N = 3, 1 attempt, committee 1, caps 160/160/32/64, 64 MiB/16 MiB, 2 h).
PLAN row M4 still says "in progress", which is expected until this review closes.

## 5. PLAN Follow-ups and residuals: fix before M5?
Open Follow-ups rows: 6. Per `docs/PLAN.md:51`, a sixth open row triggers a cleanup slice.

| Item | Security / money / M5 builds on? | Before M5? |
|---|---|---|
| Pre-push gate dodge (multi-ref / non-Rust push) | process security; merges are still gated by `merge-pr` `gate full` on the exact head | No. Put it in the triggered tooling cleanup slice |
| `git-env-isolation.test.sh` coverage | no | No (tooling cleanup) |
| Shared capped reader leaf crate | no | No |
| Replay-miss message says `ARC_RECORD=1` for CLI fixtures | M5's `e2e_mvp` runs on replayed fixtures (developer UX only) | No. Fold into M5's first arc-llm/arc-cli slice |
| `opt_profile` URL-form package spec | no | No (tooling cleanup) |
| Script-test phase near 150 s | no | No (tooling cleanup, if it drifts) |
| Residual 07a: primitive call after `build_cache` returns | money, but the ticket is reserved in the build budget and the M2 guard bounds it (one call per running dispatch) | No. Needs arc-host/arc-llm cancellation; do it before relying on `--primitives` in a live build |
| Residual 14: compile deadline in a child process, swapped work-dir ancestor (D55 f) | security (code execution through a planted cargo config) | **Yes, as already planned:** it must be in the M5 container slice's spec. PLAN's M5 row names only "container build environment (Q5, conditions 2/5)", so list D55 f and the compile deadline there explicitly |
| Residual 06b: ledger `eprintln!` (`arc-llm/src/budget/ledger.rs:353`) can panic on a closed stderr | still present (checked); happens once, when the ledger is first created; fails closed (no spend) | No |
| Flaky `do_guest_time_is_shared` | no | No (test robustness) |
| M4-12 candle checksum bound, `url` floor | supply chain; M5 builds the candle backend on it | Do it in the M5 candle slice, not as a separate slice |

Two 06b follow-ups were checked and are closed. `prepare_cargo_home` now deletes only a home that
carries its own marker (`arc-host/src/function_build.rs:908-931`). API errors are redacted by the
client's `Redactor` (`arc-llm/src/client.rs:627-634`).
