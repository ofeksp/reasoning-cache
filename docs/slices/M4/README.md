# M4 slices: Builder pipeline

M4 builds B's construction pipeline (paper §2.2.1) in a new crate `arc-build`: the four
analysis phases, the Phase 5 implement → build → run → judge (J) → fix loop with iteration and
cost caps and the static narration check, root-level validation (Stage 1 correctness, Stage 2
N extraction round-trips via T) and entry-point registration of the template `q(•1…•n)` and
the original input `q(o)`. Every model call goes through `arc_llm::LlmClient` (budget guard);
all tests use fakes or replay, no paid calls (no API credits exist yet anyway).

Inputs: `docs/handoffs/M3-end.md` (entry conditions, open items), `docs/caches/README.md` (the
one-file contract B writes to), ARCHITECTURE D25–D36. New decisions start at **D37**.

Order: 01 → 02 → 03a → 03b → 03c → 04 → 05 → 06a → 06b → 07. Slice 08 touches only `arc-host` and can run in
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
| 07 | Builder hardening: pipeline-wide caps (functions per plan, total build attempts, total B/J/T calls, prompt and response bytes, wall time), review-driven residuals known by then | 06 | tests, rust, security |
| 08 | [Build-environment hardening in `arc-host`](08-build-env-hardening.md) (**entry conditions 2–5**, D35 residuals c/f), scope per the manager's answer below | 01 (independent crate) | tests, rust, security |
| 09 | [Linux test fixes and a local Linux gate](09-linux-test-fixes.md): failures from the first Linux run (Lima VM), actionable toolchain refusal, umask-independent arc-host test dirs, `scripts/gate-linux` | 08 | tests, rust, security |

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
