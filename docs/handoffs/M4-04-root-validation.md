# Handoff: M4 / 04 root-level validation and entry points (2026-11-22)

**From:** M4 lead (subagent, slice 04) **To:** next lead (via manager)

## Done
- 04: PR #85, merges with this handoff. Spec `docs/slices/M4/04-root-validation.md`. Decision
  **D44** (proposed, M4/04).

## Design (short; full text D44)
- `Builder::validate_root(analysis, RootTexts { query, transcript, golden }, env, judge,
  library)` (`crates/arc-build/src/root.rs`). Caller errors come before any call: the analysis is
  re-validated, the texts are checked against the builder caps and J's own caps, the budgets must
  match, the root must be registered exactly (`FunctionRegistry::get_exact`), and the template
  must differ from the query.
- Stage 1: the root runs with the Phase 3 values, using the run and checks shared with Phase 5
  (`implement::run_function`). J then judges it with the golden label. If Stage 1 fails, no T
  call is made.
- Stage 2: `extraction_round_trips` rounds (`u8`, default 3, range 1..=10). Each round, T
  (`Role::Target`, through `Asker`, so metered by `BuildBudget`) gets the raw query, the
  parameter specs and the `round` index. It never gets values, the template, the transcript or
  the golden label. T replies `{"parameters": {...}}` with exactly the parameter descriptions.
  `Asker::with_free_field` exempts only that top-level field from D37's array-shape check. The
  root runs on T's values and J judges the run. The first failing round ends Stage 2.
- A failed validation is the value `RootFailure` (stage, round, reason). LLM errors,
  truncation, oversized replies, cost-cap refusals (`RootError::CostCap`) and host faults are
  errors. `PhaseError::phase()` tells a T failure from a J failure.
- `ValidatedRoot` can only be built from a passing validation (`compile_fail` doctest).
  `EntryPoints::register` adds both the template and the raw query, all or nothing (copy on
  write), pointing to one `EntryRecord`: the root description, the template, the parameter specs,
  and the component path plus the SHA-256 of the validated wasm.

## Review
- Round 1 found 2 test majors: the analysis re-validation was unguarded, and no test covered a
  J cost-cap refusal. It also found minors: an untested round index, cap boundaries and error
  paths, three adjacent `&str` arguments, a `parameters` skip applied at any depth, an entry
  record that didn't pin the component, and the golden label checked after the paid root run.
  All are fixed.
- Round 2 (all four reviewers, money and generated-code slice) found one minor: `phase()`
  coverage. It was fixed in a cleanup push that I checked.
- Size: about 385 production lines (code without comments); `root.rs` is about 460 lines with
  docs.

## Next
1. **05** (store and loader): persist `FunctionLibrary` and `EntryPoints`, and load components
   by the `EntryRecord` digest. Re-establish the narration-check invariant when loading from disk.
2. **06**: the `build_cache` driver decides what a failed root validation does. D44 has no fix
   loop back to B, so the build fails. The driver also has to escape `RootFailure` text and raw
   query keys wherever they are displayed or logged (security I2/I4), and meter `Primitives`
   calls (D43).
3. Eval/M6: Stage 2 can't detect a root that ignores its inputs, because the paper's design runs
   it on the original input only (security I3).
4. Possible optimisation (out of scope): skip J when T reproduces `o` exactly, which is only
   safe if the root calls no model primitives. M5 may move the T extraction prompt to a shared
   place for IS2.

## Gotchas
- Error-size clippy (`result_large_err`) forced `u8` for round counters.
- The paper isn't in the repo. A `web-fetch` subagent on arxiv.org/html/2611.09891v1 returned
  §2.2.1 and §2.2.2 accurately.
- `gh pr view --json headRefOid` polling prints a long `gh event listen` hint on stderr; use
  `2>/dev/null`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-build root::
```
