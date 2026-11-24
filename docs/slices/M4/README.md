# M4 slices: Builder pipeline

M4 builds B's construction pipeline (paper §2.2.1) in a new crate `arc-build`: the four
analysis phases, the Phase 5 implement → build → run → judge (J) → fix loop with iteration and
cost caps and the static narration check, root-level validation (Stage 1 correctness, Stage 2
N extraction round-trips via T) and entry-point registration of the template `q(•1…•n)` and
the original input `q(o)`. Every model call goes through `arc_llm::LlmClient` (budget guard);
all tests use fakes or replay, no paid calls (no API credits exist yet anyway).

Inputs: `docs/handoffs/M3-end.md` (entry conditions, open items), `docs/caches/README.md` (the
one-file contract B writes to), ARCHITECTURE D25–D36. New decisions start at **D37**.

Order: 01 → 02 → 03a → 03b → 03c → 04 → 05 → 06a → 06b → 07b → 07a. Slice 08 touches only `arc-host` and can run in
parallel with 02–07 once its environment question (below) is answered; it must merge before
the first live B run (M5).

| # | Slice | Depends on | Reviewers |
|---|---|---|---|
| 00 | [Parallel guest-building tests](00-parallel-guest-tests.md) (done, PR #75) | – | tests, rust |
| 01 | [`arc-build` crate: B's analysis phases 1–4 as validated artifacts](01-builder-phases.md) | – | tests, rust, security, spec |
| 02 | [Judge J (committee, unanimity, verdict schema) and the static narration check](02-judge-narration.md) | 01 | tests, rust, security, spec |
| 03a | [Phase 5 candidate loop: B writes a function, build (SourceErrors back to B verbatim), narration check, dispatch with the original parameters, feedback, per-function iteration cap](03a-build-dispatch.md) | 02 | tests, rust, security, spec |
| 03b | [Phase 5 completion: J in the loop (critiques back to B as data), registry reuse search, registration of accepted functions](03b-judge-reuse-register.md) | 03a | tests, rust, security, spec |
| 03c | [Per-build cost cap, cleanup of failed candidates' components](03c-cost-cap.md) | 03b | tests, rust, security, spec |
| 04 | [Root-level validation Stage 1 + Stage 2 (T extracts the parameters N times, D8) and entry-point registration (template and original input)](04-root-validation.md) | 03 | tests, rust, security, spec |
| 05 | [Cache store and loader](05-cache-store.md): persisted manifest of functions and entry points, components pinned by digest; the loader accepts only `build_function` outputs (**entry condition 1**) | 04 | tests, rust, security, spec |
| 06a | [Pipeline driver `build_cache(query, transcript, golden)`, store lock and sweep, metering of `Primitives` calls against the build budget, `e2e_build` on scripted B/J/T fakes that rebuild the GSM8K cache of `guests/gsm8k/`](06a-build-driver.md) | 05 | tests, rust, security, spec |
| 06b | [`arc build` CLI](06b-build-cli.md) | 06a | tests, rust, security, spec |
| 07b | [Builder residuals and load-robust timing tests](07b-builder-residuals.md): store order (M1 triage group 3), the 12 surviving mutants of #79, D49 threshold in root tests, cache-dir residual, timing flakes (first: unblocks gates) | 06a | tests, rust, security, spec |
| 07a | [Pipeline-wide caps](07a-pipeline-caps.md) (functions per plan, candidate builds, B/J/T calls, prompt and response bytes, wall time), environment vs source build faults (`Exhausted` retryable), escaped transcript bound | 07b | tests, rust, security, spec |
| 08 | [Build-environment hardening in `arc-host`](08-build-env-hardening.md) (**entry conditions 2–5**, D35 residuals c/f), scope per the manager's answer below | 01 (independent crate) | tests, rust, security |
| 09 | [Linux test fixes and a local Linux gate](09-linux-test-fixes.md): failures from the first Linux run (Lima VM), actionable toolchain refusal, umask-independent arc-host test dirs, `scripts/gate-linux` | 08 | tests, rust, security |
| 10 | Money-guard fixes from the Codex M2/M3 review (`docs/reviews/M2-triage.md`): pre-send pricing by wire block type, so a `Raw` thinking block prices like the typed one (B1, B2, m1, m5, m7, m6 assert); the run's stop latch is set by the settlement task itself, so cancelling `complete` cannot lose it (M3 + M3-review blocker), plus M4, M11, M1, m2. Split 10a/10b if over ~400 lines | 05 (arc-llm only) | tests, rust, security, spec, codex |
| 11 | Replay recorder and ledger hardening (M2 triage M6, M7, M8, m3, M5; ledger M2): lossless secret scan, bounded scan work, ordered responses per request, bounded fixture reads, closing records checked against the open reservation | 10 | tests, rust, security, codex |
| 12 | [Embedder and similarity fixes](12-embedder-similarity.md) (M1 triage groups 1 and 4; M2 triage B3, M9, M10, M12, m4): ONNX session creation disabled until the candle backend replaces it (D33), raw cosine in f64 with a shared threshold tolerance, integer counts in the fake, the deep-hit test, `ForeignFrame` returns the frame, bounded prefix copies | — (arc-embed, arc-core) | tests, rust, security |
| 13 | Host import budgets and adapter prompts (M1 triage group 2; M3 triage groups 1 and 2): borrowed `load`, matched descriptions charged to the return budget, refusals exhaust the `lm`/`extract` budgets, entry-payload admission before `ctx.enter`, `outputs.get` text limit, convert fixes, adapter instructions in the system block with inputs as one escaped object | 06 (arc-host) | tests, rust, security, codex |
| 14 | Build-env and compile limits (M3 triage groups 3 and 4): directory symlinks in the toolchain tree, size cap on failed builds, exact per-source target names, bounded registry reads, contract checks before Cranelift compilation (D29 note) | 13 | tests, rust, security |
| 15a | [Builder reply parsing](15a-builder-parsing.md) (M4 cleanup, triage group 1: C5, C3, C1, C15, C14): helper `test_inputs` as free JSON, duplicate JSON members refused, re-ask problems inside the data envelope, 1 KiB minimum reply cap, linear template scan | M4 closed (arc-build only) | tests, rust, spec, security, codex |
| 15b | [Phase 3/4 checks, preflight and D56](15b-phase3-checks.md) (M4 cleanup, triage group 2: C10, C12, C13, C9, C8, spec m1; D56; follow-ups D58 c key directory and shared escaping) | 15a | tests, rust, spec, security, codex |
| 16 | [Live-run guards](16-live-run-guards.md) (M4 integration review, triage group 3; before M5's first live B run): `#[allow(..)]` allowlist in the source gate (no `long_running_const_eval`), no live `arc build` on the bare host without `ARC_ALLOW_HOST_BUILD=1`, a `--store` holding the signing key refused, the ledger notice cannot panic, replay-miss hint (D58) | M4 closed (parallel with 15) | tests, rust, security, codex |

Slices 10–14 come from the cross-vendor Codex review of M1–M3 at `0036cc3` (`docs/reviews/`,
2026-11-22). Every finding there was checked by a Claude reviewer: 0 refuted; after re-rating,
3 majors (all M2, in 10 and 12) and the rest minors. The store-order finding (M1 major 1, D13
ties after a reload) goes to 07 with the other `arc-build` hardening. The M3-end handoff's claim
that returned descriptions are bounded by `max_import_arg_bytes` is wrong (M1 triage m7); 13
fixes the bound. Re-recording the S replay fixture (M2 m6) costs money and waits for the user.

Size target per slice: about 400 production lines (A9). 03 is the largest; if its spec runs
over, it splits into 03a (build + narration + dispatch, no J) and 03b (J, caps, registration); 03b split again into 03b (J, reuse, registration) and 03c (cost cap, cleanup).

## M3-end entry conditions → slices
| Condition (M3-end, binding) | Slice | How |
|---|---|---|
| 1. Loader accepts only `build_function`-produced components, pinned by digest | 05 | the manifest records each function's `ComponentDigest` as returned by the build; loading recompiles from the stored `.wasm`, checks the digest, refuses anything not in the manifest or not built by the pipeline |
| 2. D35 (a) inherited `PATH`: OS sandbox/container with a fixed toolchain | 08 | **Decided (user, 2026-11-21): option C** (below); OS sandbox/container deferred to a required M5 slice |
| 3. D35 (b) call the pinned toolchain's `cargo` by absolute path | 08 | resolve the pinned toolchain's `cargo` once at config time; no rustup proxy, no `HOME`/`RUSTUP_HOME` lookup at build time |
| 4. D35 (d) fresh target per build digest if caches are built for other users | 08 | a config switch (default on for the builder) that gives each source digest its own target directory |
| 5. D35 (e) no memory limit on macOS | 08 | RSS watchdog plus `RLIMIT_FSIZE` on every platform, or Linux-only untrusted builds (below) |
| D35 (c) index dependency metadata | 05/08 | unchanged: M4 does not change where the index cache comes from; 08 re-checks |
| D35 (f) `setsid()` grandchild escapes `kill(-pgid)` | 08 | process namespace / cgroup kill if the container option is chosen; otherwise stays accepted |

## Build environment (conditions 2 and 5, D35 f): decided (user, 2026-11-21): option C
Q5 in `docs/owner-questions.md`. Slice 08 does in-process hardening: the pinned toolchain's
`cargo` by absolute path, a fixed minimal `PATH` (the toolchain's `bin` plus the resolved
system `cc` directory), an RSS watchdog plus `RLIMIT_FSIZE`, and a target directory per source
digest. This relaxes condition 2 (no OS sandbox) **for M4 only**: a Linux container build
environment (option A: pinned toolchain and vendored locked crates, `--network none`,
read-only root, memory and pid limits, pid namespace) is a required slice that must merge
before the first live B run in M5, because model output is untrusted even on the owner's
machine. Options considered: A (container per build), B (native Linux sandbox, refuse
untrusted builds on macOS), C (chosen).
