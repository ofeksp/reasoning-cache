# M4 slices: Builder pipeline

M4 builds B's construction pipeline (paper §2.2.1) in a new crate `arc-build`: the four
analysis phases, the Phase 5 implement → build → run → judge (J) → fix loop with iteration and
cost caps and the static narration check, root-level validation (Stage 1 correctness, Stage 2
N extraction round-trips via T) and entry-point registration of the template `q(•1…•n)` and
the original input `q(o)`. Every model call goes through `arc_llm::LlmClient` (budget guard);
all tests use fakes or replay, no paid calls (no API credits exist yet anyway).

Inputs: `docs/handoffs/M3-end.md` (entry conditions, open items), `docs/caches/README.md` (the
one-file contract B writes to), ARCHITECTURE D25–D36. New decisions start at **D37**.

Order: 01 → 02 → 03 → 04 → 05 → 06 → 07. Slice 08 touches only `arc-host` and can run in
parallel with 02–07 once its environment question (below) is answered; it must merge before
the first live B run (M5).

| # | Slice | Depends on | Reviewers |
|---|---|---|---|
| 00 | [Parallel guest-building tests](00-parallel-guest-tests.md) (done, PR #75) | – | tests, rust |
| 01 | [`arc-build` crate: B's analysis phases 1–4 as validated artifacts](01-builder-phases.md) | – | tests, rust, security, spec |
| 02 | [Judge J (committee, unanimity, verdict schema) and the static narration check](02-judge-narration.md) | 01 | tests, rust, security, spec |
| 03 | Phase 5 loop per function: registry reuse search, source → `build_function` (SourceErrors back to B verbatim) → narration check → dispatch with the original parameters → J → register or feedback; per-function iteration cap and per-build cost cap | 02 | tests, rust, security, spec |
| 04 | Root-level validation Stage 1 + Stage 2 (T extracts the parameters N times, D8) and entry-point registration (template and original input) | 03 | tests, rust, security, spec |
| 05 | Cache store and loader: persisted manifest of functions and entry points, components pinned by digest; the loader accepts only `build_function` outputs (**entry condition 1**) | 04 | tests, rust, security, spec |
| 06 | Pipeline driver `build_cache(query, transcript, golden)`, `arc build` CLI, `e2e_build` on scripted B/J/T fakes that rebuild the GSM8K cache of `guests/gsm8k/` | 05 | tests, rust, security, spec |
| 07 | Builder hardening: pipeline-wide caps (functions per plan, total build attempts, total B/J/T calls, prompt and response bytes, wall time), review-driven residuals known by then | 06 | tests, rust, security |
| 08 | Build-environment hardening in `arc-host` (**entry conditions 2–5**, D35 residuals c/f), scope per the manager's answer below | 01 (independent crate) | tests, rust, security |

Size target per slice: about 400 production lines (A9). 03 is the largest; if its spec runs
over, it splits into 03a (build + narration + dispatch, no J) and 03b (J, caps, registration).

## M3-end entry conditions → slices
| Condition (M3-end, binding) | Slice | How |
|---|---|---|
| 1. Loader accepts only `build_function`-produced components, pinned by digest | 05 | the manifest records each function's `ComponentDigest` as returned by the build; loading recompiles from the stored `.wasm`, checks the digest, refuses anything not in the manifest or not built by the pipeline |
| 2. D35 (a) inherited `PATH`: OS sandbox/container with a fixed toolchain | 08 | **needs a manager/user decision** (below) |
| 3. D35 (b) call the pinned toolchain's `cargo` by absolute path | 08 | resolve the pinned toolchain's `cargo` once at config time; no rustup proxy, no `HOME`/`RUSTUP_HOME` lookup at build time |
| 4. D35 (d) fresh target per build digest if caches are built for other users | 08 | a config switch (default on for the builder) that gives each source digest its own target directory |
| 5. D35 (e) no memory limit on macOS | 08 | RSS watchdog plus `RLIMIT_FSIZE` on every platform, or Linux-only untrusted builds (below) |
| D35 (c) index dependency metadata | 05/08 | unchanged: M4 does not change where the index cache comes from; 08 re-checks |
| D35 (f) `setsid()` grandchild escapes `kill(-pgid)` | 08 | process namespace / cgroup kill if the container option is chosen; otherwise stays accepted |

## Question for the manager: build environment (conditions 2 and 5, D35 f)
Development runs on macOS, and condition 2 asks for an OS sandbox or container. Options:
- **A. Linux container for every function build** (Docker/OCI image with the pinned
  toolchain and the vendored locked crates; `--network none`, read-only root, memory and pid
  limits, pid namespace). Closes 2, 5 and (f) fully. Costs: Docker on the dev Mac (a Linux
  VM) and in CI, an image to build and pin, slower builds (container start per build), and
  container tests that are `#[ignore]`d where Docker is missing.
- **B. Native Linux sandbox only** (bubblewrap/landlock + cgroup v2) and refuse untrusted
  builds on macOS. Closes 2/5/(f) on Linux; on the dev Mac the builder could build only in a
  "trusted operator" mode.
- **C. In-process hardening now, container later** (recommended for M4): 08 implements 3, 4
  and 5's listed alternative (RSS watchdog + `RLIMIT_FSIZE`), and a fixed minimal `PATH`
  built from the pinned toolchain's `bin` and the resolved system `cc` directory (2 partially:
  fixed toolchain, no OS sandbox). Option A becomes a deployment slice before caches are ever
  built for other users or from inputs the operator doesn't control. Why: in M4 every "B
  output" is a scripted fixture; the first untrusted source is M5's live run; the source gate
  already keeps B's code out of build scripts and proc macros, so what runs natively at build
  time is `rustc` on the gated file plus the locked, checksum-pinned crates.
Option C relaxes condition 2 as written (no OS sandbox), so it needs the manager's, and
probably the user's, agreement (a security rule). Slices 01–07 don't depend on the answer.
