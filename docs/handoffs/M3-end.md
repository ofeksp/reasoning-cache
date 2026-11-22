# Handoff: M3 / end (2026-11-21)

**From:** M3 lead subagent for slice 06 (last M3 slice). **To:** the manager and the first M4 lead.
Read with [`docs/caches/README.md`](../caches/README.md) (the M3→M4 contract), ARCHITECTURE D25–D31,
D35, D36, and the per-slice M3 handoffs for detail.

## Done
M3 built the cache execution host (`crates/arc-host`, D5: `wasm32-wasip2` components in wasmtime)
and ran a hand-written cache end to end.

| Slice | What | PR (merged) |
|---|---|---|
| specs | slice specs 01–06, D25–D31 | #26 |
| 01 | WIT contract `arc:cache@0.1.0`, `guests/` workspace, host skeleton, import allowlist | #29 |
| 01b | generated-source build gate (`build_function`) and cargo isolation (D35) | #43 |
| 02 | sandboxed invocation: `load`/`store`/`narrate`, fuel, guest-time budget, store limits | #50 |
| 03 | host-atomic `do` (D27), function registry, `outputs` resource | #56 |
| 04 | `lm`/`extract`/`convert`/`smart-convert`/`invoke-tool` behind the sync `Primitives` trait | #60 |
| 05a | host hardening: component cache LRU, import-arg and embed-byte caps, payload accounting | #63 |
| 05b | hand-written GSM8K cache e2e (`guests/gsm8k/`), D29 calibration, M3→M4 contract | #65 |
| 06 | `LlmPrimitives` over `arc_llm::LlmClient` (feature `llm`), wasmtime address-space reservation, D35 residual risks recorded | #68 at `41488cb` |

**Slice 06 detail.** PR #68, head `77acc59`, CI `gate full` run 44906875919 green, approved by the
manager. `LlmPrimitives::new(Arc<LlmClient>, Handle, LlmPrimitivesConfig)` is the only constructor;
the guard is `LlmClient`'s, and the only paid test constructor (`arc-llm` feature `test-support`,
dev-only, checked by a dependency test) requires a `BudgetGuard`. Guard refusal and `RunStopped` →
`llm("budget")` with zero transport calls; refusal → `llm("refused")`; everything else → fixed
`llm(...)` strings (no key, prompt or inner text). Calls are spawned on the handle and waited for
with `recv_timeout(call_timeout + 1 s)`, then aborted: works from `spawn_blocking` and plain threads,
a runtime without timers or shut down gives `llm("runtime unavailable")`, a call from a runtime
worker always times out. `call_timeout` 60 s; prompt cap 64 KiB and response cap 1 MiB (D36);
`stop_reason: max_tokens` → `llm("reply truncated")`; `invoke_tool` → `unsupported`; fallbacks
rejected per role (D17). Memory reservation sized to `max_memory_bytes`: the 128-memory fan-out now
reserves ~8 GiB instead of ~510 GiB (D29). Reviews: round 1 had one blocker (my spec's
in-runtime check rejected `spawn_blocking`; fixed with the rust reviewer's design) plus two test
majors; round 2 minors only, fixed in one lead-checked cleanup push. Security sign-off: yes; the
guard is the only way to the paid API.

## M3 in numbers
- 8 implementation slices (01, 01b, 02, 03, 04, 05a, 05b, 06), 8 feature PRs, 1 spec PR and a
  handoff PR per slice. Slice 05 was split into 05a/05b.
- Every slice had exactly 2 review rounds with four reviewers (spec on Sonnet, rust, tests,
  security) = 16 rounds, 64 reviewer runs. 05b and 06 each added one lead-checked cleanup push.
- Security signed off on each slice, and on the whole sandbox in 05b (with the conditions below).
- Paid API calls: zero. Recorded fixtures added: zero.

## Decisions
- D25 (arc-host crate, sync host, adapter placement behind `llm`, current-thread runtimes
  rejected), D27 (atomic `do`), D29 (limits, calibration table, call timeout, reservation), D31
  (failure policy): **proposed (M3)**. D26, D28 decided (M3/01), D30 and D35 decided (M3/01b).
  **D36** (adapter prompt/response caps, truncation as error): proposed (M3/06).
- For the manager: D25, D27, D29, D31, D36 could be promoted to "decided" now M3 is done; that is
  outside this handoff PR's standing approval.
- **Next free decision number: D37.**

## M3→M4 contract
[`docs/caches/README.md`](../caches/README.md): B writes exactly one file with `pub fn run() ->
Result<(), String>`, using `BTreeMap`/`BTreeSet` and only allow-listed macros/derives; the builder
calls `build_function` and feeds `SourceError`s back to B verbatim. Paid model calls from caches go
through `Executor::with_primitives(.., Arc::new(LlmPrimitives::new(..)))` (feature `llm`).

## Open items for M4 (one list)
**M4 entry conditions (security, binding):**
1. M4's cache loader accepts only `build_function`-produced components, pinned by digest (05b
   whole-sandbox sign-off, PR #65 comment 7060456170).
2. D35 (a) inherited `PATH`: run the builder in an OS sandbox/container with a fixed toolchain.
3. D35 (b) `HOME`/`RUSTUP_HOME`: call the pinned toolchain's `cargo` by absolute path.
4. D35 (d) target-directory reuse: fresh target per build digest if caches are built for other users.
5. D35 (e) no memory limit on macOS: untrusted builds run on Linux (or add an RSS watchdog /
   file-size rlimit).

**Other D35 residuals (accepted, revisit in M4):** (c) index dependency metadata (revisit if the
index cache source changes); (f) `setsid()` grandchild escapes `kill(-pgid)` (process namespace or
cgroup kill).

**Host limits and performance:**
- Store-wide table-element cap: per-instance host memory (VMContext, tables) is outside
  `max_total_memory_bytes` (05b security m4; D29 residual).
- O(n) `outputs.get` (05b rust minor, PR #65 comment 7060372875); the `outputs.load` double
  lookup is gone since M4/13 (it serialises from the borrowed hit).
- ~~`load`/`outputs.load` charge only the value, not the description (03).~~ **Fixed in M4/13
  (D51; `docs/reviews/M1-triage.md` m7):** the matched description's bytes count against
  `max_returned_bytes` together with the value. It was never bounded by `max_import_arg_bytes`,
  which charges only the query.
- Still uncalibrated (D29): `do_min_score` and the embed caps (need EmbeddingGemma in `models/`),
  `max_primitive_calls`/`max_primitive_time` and the adapter's `call_timeout` (need real model latency).
- Cache the `Linker` and placeholder `Context` across invokes (02, perf, unbenchmarked).
- Concurrency/async host (D25 is sync; M4 decides).

**Adapter (06):**
- VSZ test nit: `tests::reservation` passes with a message instead of failing when `ps` is missing.
- No replay fixtures for the adapter's requests; recording needs a live run and the user's OK.
- Host-registered tools for `invoke-tool` (adapter returns `unsupported`).

**Tests and API follow-ups:**
- Slice 02: `RestoreFailed { restore, after }` variant; tests for last-write-wins within one call
  and for a payload shadowing a lower layer; instance/table/memory breaches surfacing as
  `Instantiate` (wasmtime error untyped); host-time exclusion guarded by one wall-clock test.
- Slice 03: untested `ctx.depth` mismatch guard in `dispatch.rs` `exit`; `check_registry`
  `-0.0` ≠ `0.0` nit (05a fixed the threshold; check the registry compare).
- Slice 01b (PR #43, not blocking): allow-list `#[allow(…)]` lint names; reject `as <derive>`
  renames; forbid `__wit_bindgen`/`wit_bindgen`; `control_*` tests also planting in `$CARGO_HOME`;
  behavioural `--offline` test; `FunctionBuildConfig::new` → `Result`; `SourceRejection` newtype;
  target-lock scope test hook; off-by-one at exact size caps; a `run`-signature check in the gate;
  make sure `docs/caches/README.md` lists the ASCII-identifier rule, reserved names
  (`line`, `file`, `column`, `env`) and the nesting limit. Some may have been closed by 05a/05b;
  check before scheduling.

## In flight
- None. No open M3 PRs.

## Gotchas
- **Spec bugs get caught, but cost a round:** the slice-06 blocker came from my own spec text.
  Leads should state the intended *behaviour* (works from `spawn_blocking`, errors on a worker)
  rather than prescribing an API check.
- **Waiting:** `gh pr checks --watch` and loops over ~180 s move to the background; use
  `for i in $(seq 15); do …; sleep 10; done`. Complex `git` commands (loops, `cd` chains) are refused
  in an isolated worktree; run plain `git` commands.
- **CI minutes:** after PR #69, CI runs on `pull_request` and pushes to `main` only; docs-only PRs run
  `gate docs`. Batch fixes into one push per review round.
- **Pre-fetch first:** `cargo fetch --manifest-path guests/Cargo.toml --locked` before arc-host tests.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo fetch --manifest-path guests/Cargo.toml --locked
cargo nextest run -p arc-host --all-features
```
