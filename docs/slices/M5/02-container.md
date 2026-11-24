# Slice 02 (02a): container build environment (M5)

**Branch:** `m5/02-container` **Depends on:** M4/15b (merged). Runs in parallel with M5/01
(`arc-embed`) and M5/03 (`arc-llm`, `arc-build`).
**Classification:** code; paper semantics or money: no paper semantics; money only through the
live gate's order (a refusal must come before anything is sent); sandbox, generated code,
network, secrets, money or `unsafe`: **yes** (the trust boundary around compiling model-written
Rust)
**Reviewers:** security (mandatory), rust, tests, spec, codex (round 1)
**Size:** about 450 production lines, excluding tests and docs: `arc-host` runtime discovery,
preflight and run (~300), the builder switch in `function_build.rs` (~30), `arc-cli` selection,
refusals and Ctrl-C cleanup (~80), plus the Containerfile, the in-image entry script and the
image script (~80 non-Rust). Crates: `arc-host`, `arc-cli`, `container/`, `scripts/`.
**`arc-build`: no edits in 02a.** If the implementer finds one unavoidable, it stops and tells
the lead (the manager sequences `arc-build` with M5/03). `arc-embed`, `arc-llm`, `guests/` and
`wit/` are untouched.

**One-way door:** yes (trust boundary). Brief `docs/slices/M5/02-container-brief.md` at
`4db082b4128ff396341697045bcd6e1385b91aa7`; drafts and choices under Alternatives considered.

**Decision:** D60 (this slice adds the row; 02b amends it as D60 b).

## Goal
Model-written Rust is compiled inside a container started through `docker` or `podman`, never on
the bare host, so a live B run is safe (Q5 option C; D40 (a), (e), (f); D55 (f), (g)). A live
`arc build` always uses the container; `ARC_ALLOW_HOST_BUILD` (D58 b, the stopgap) is removed.
Replayed builds, every test and `gate full` keep the hardened host build and need no container
runtime.

The second half of the brief, cancellation-safe staging and publication (D52 (i)(3), triage C4,
C6), is slice **02b** (outline at the end); it edits `arc-build` and is sequenced by the manager.

## Paper reference
n/a. The paper's caches are Python loaded in-process; how generated code is built is this
project's choice (D2, D5, D28, D35, D40, D55).

## Design (from the drafts; the criteria below are binding, this section is the intended shape)
- **Only the compiler moves.** The host keeps the source gate, digesting and publishing
  (`build_component`); in container mode the cargo run happens in a fresh container instead of
  `CargoBuilder`. The host prepares no `CARGO_HOME`, work directory, target directory or locks for
  it.
- **No host path enters the container.** The gated source goes in on stdin; the `.wasm` comes
  back on stdout; stderr is the compiler log. No bind mount, volume or `cp` (colima shares only
  part of the host filesystem, and a mount would bring back D55 (f)/(g)).
- **The image** (`container/Containerfile`) holds the pinned toolchain (`PINNED_TOOLCHAIN`, from a
  digest-pinned base), the `wasm32-wasip2` std, a C compiler for the locked build scripts, the
  template, the guest SDK and WIT it needs, and the template's locked crates (fetched at image
  build, each checked against `Cargo.lock`). Building the image is the only step that uses the
  network, done once by an explicit command, never by `arc build`.
- **Image identity:** the image carries a label with a hash of its inputs, computed by the same
  code that checks it; `arc` inspects the image, refuses a stale or missing one, and runs it by
  the inspected immutable image ID with pulling disabled.
- **Lifetime:** host deadline and kill, an in-container deadline the build cannot stop, container
  teardown when the client's stdin closes, and Ctrl-C cleanup by job identity.

## Acceptance criteria

**A. Selection and refusals (`arc-cli`, `arc-host`).**
- [ ] A1. A live `arc build` (no `--replay`) builds every candidate and the D52 (f) known-good
  probe in the container. There is no host fallback on the live path.
- [ ] A2. A replayed build (`--replay`) builds on the host exactly as today and never looks for,
  runs or inspects a container runtime. Every test in `scripts/gate test` and `gate full` passes
  on a machine with no `docker` or `podman`.
- [ ] A3. `ARC_ALLOW_HOST_BUILD` is removed: a live build with it set to any value (including
  `1` and `0`) exits 1 with a message saying it was removed in M5/02 and live builds run in the
  container; a replayed build ignores it. `arc --help` and `arc build --help` no longer name it
  and name what a live build needs instead (a runtime and the image, with the setup command).
- [ ] A4. Before anything is sent and before the client, key, ledger or store is created (the
  position D58 b's check had, D53's order), a live build checks the container environment
  (A5 to A8) and on any failure exits 1 with a message that names the problem and the fix; no
  request is sent, no store, key or ledger file is created.
- [ ] A5. **Runtime:** `docker`, then `podman`, found in a fixed list of install directories, or
  an absolute path given in `ARC_CONTAINER_RUNTIME` (a relative path or empty value is an error
  naming the variable). Resolved once per process, then always run by that absolute path. The
  resolved file and its directory pass the D40 owner/mode rule (this user or root, not group or
  world writable), with a refusal naming the path. No runtime found: the message names docker,
  podman, colima (macOS) and `ARC_CONTAINER_RUNTIME`.
- [ ] A6. **Engine:** an engine reached through a remote endpoint (`tcp://`, `ssh://`, a podman
  remote connection) is refused; only a local engine is used. An engine that does not answer
  within a bound is refused (not a hang).
- [ ] A7. **Image:** the expected image is missing, or its inputs label differs from what this
  `arc` binary expects, is refused with the setup command in the message. The build then runs the
  image by the immutable ID read at the check, never by a tag, and never pulls.
- [ ] A8. **Effective isolation (preflight):** once per process, a short probe run of the image
  with the build's own flags reports what is in force, and the live build is refused unless all
  hold: no network interface but loopback, root filesystem read-only, the memory limit (no swap
  beyond it) and the process limit applied, running as a non-root user. So an engine that
  silently ignores a limit (rootless podman without delegated cgroup controllers) or a VM with
  less memory than the limit (colima's 2 GiB default) is refused before spending, with a hint
  (`colima start --memory <n>`, cgroup delegation).
- [ ] A9. A live build no longer requires a host Rust toolchain: with no pinned toolchain on the
  host, a live build with a working container environment is not refused for it. A replayed
  build still requires it, as today (`check_toolchain`).

**B. The containerised compile (`arc-host`).**
- [ ] B1. The source the container receives is exactly the gated source (the gate runs first,
  as today, and a rejected source starts no container).
- [ ] B2. The container gets no host path, no host environment variable and no file from the
  host other than the source on stdin: argv and environment of the run are fixed by `arc-host`;
  a planted variable in `arc`'s environment (e.g. `ANTHROPIC_API_KEY`, `CARGO_HOME`, `RUSTFLAGS`)
  appears in neither the container's environment nor the runtime's argv.
- [ ] B3. The runtime CLI itself runs with a cleared environment plus only what it needs to reach
  the local engine (e.g. `HOME`, `DOCKER_CONFIG`, `DOCKER_CONTEXT`, `DOCKER_HOST`,
  `XDG_RUNTIME_DIR`, the `PATH` seen at resolution); the list is documented in D60 and no API key
  or `ARC_*` variable is passed.
- [ ] B4. The run is isolated: no network; read-only root; all capabilities dropped and no
  privilege gain; a non-root user; the engine's default seccomp profile and a private PID
  namespace; memory with no extra swap; a process limit; a CPU limit; every writable mount a
  size-capped `tmpfs` (`nosuid`, `nodev`), including `/dev/shm`. One test pins the full argv (the
  fake cannot observe isolation, so this mechanism test is the exception), and A8's probe checks
  the effect on a real engine.
- [ ] B5. Defaults are derived from today's `FunctionBuildConfig` (D40): wall timeout 300 s,
  memory 4 GiB plus the scratch space (tmpfs counts against the memory limit), scratch 2 GiB
  (`max_target_bytes`), and are recorded in D60 with the measured cold build (time, peak memory)
  of the GSM8K template in the container. A config with a limit disabled (`None`) or zero is
  refused for container mode (`InvalidConfig`): every limit is mandatory there.
- [ ] B6. Output: the bytes on stdout become `<cache_dir>/<sha256 of source>.wasm` through the
  existing publication (`write_at`, `0600`, temp file and rename), and `BuiltComponent` carries
  exactly those bytes and their digest. At most `max_wasm_bytes + 1` bytes are read; more is
  `BuildOutputTooLarge` and the container is killed. Empty output or output that does not start
  with the Wasm magic is `MissingArtifact`. Nothing is published on any failure.
- [ ] B7. A compiler failure (non-zero exit from the build inside the container) is
  `GuestBuild` with the tail of the log (`max_log_bytes`), so arc-build feeds it to B as today.
  Failures of the engine or runtime (cannot start, image vanished, daemon gone, the runtime's own
  exit codes) are a distinct host error that arc-build treats as a host fault (its catch-all),
  never as compiler output fed to B.
- [ ] B8. A build killed by the container's memory limit is `BuildMemoryExceeded` (a host fault,
  as today's watchdog), established from the engine's report, not from the exit code alone.
- [ ] B9. Log handling: stderr is drained while the build runs (a flood cannot block the
  compiler or grow memory past the tail cap), control characters are escaped as today's log
  is, and nothing in it is trusted as structure.

**C. Lifetime and cleanup.**
- [ ] C1. Each run has a random job identity, given before the container is created, and every
  kill or removal targets that identity only (never a name prefix or "all arc containers").
- [ ] C2. Timeout: past the wall timeout the container is killed and removed and the build
  returns `BuildTimeout`; the call returns within timeout plus a small documented grace.
- [ ] C3. Orphans: if `arc` dies (SIGKILL) at any point of a run, the container still ends: it
  exits when its stdin closes, and in any case within the timeout plus the grace through a
  deadline inside the container that processes of the build cannot stop or signal.
- [ ] C4. Ctrl-C: on the first interrupt `arc build` kills and removes the containers of its own
  runs before it exits 130 (today's message and exit code unchanged), so a blocked build thread
  returns instead of holding the runtime's shutdown.
- [ ] C5. A container left behind is never adopted or re-used: every run is a fresh container
  from the verified image ID.

**D. Image and setup.**
- [ ] D1. `container/Containerfile` pins its base image by digest, installs exactly
  `PINNED_TOOLCHAIN` and the `wasm32-wasip2` target, and vendors the template's locked crates
  with `--locked` checksum verification; its build context is an explicit list of files (no
  `.env`, no `target/`, no `.git`), enforced by a `.dockerignore`-style allowlist or by the
  setup command building the context itself.
- [ ] D2. One documented setup command builds and labels the image (`scripts/build-image`, or an
  `arc` subcommand the script calls); the inputs label is computed by the same code `arc` checks
  it with, so a change to the Containerfile, the entry script, the template files or the pinned
  toolchain makes the old image stale (A7). A test fails if the Containerfile names another
  toolchain than `PINNED_TOOLCHAIN`.
- [ ] D3. The in-image entry runs cargo offline and locked with the same remap and flags as the
  host build, from a fresh scratch copy of the template, and writes only the `.wasm` to stdout.

**E. Records.**
- [ ] E1. D60 in `docs/ARCHITECTURE.md` (proposed): the shape, the flags and defaults with the
  measurement, the runtime environment list, the trust model (the operator's runtime, engine and
  locally built image are trusted as the toolchain is in D40; the image label is a consistency
  check, not a defence against whoever controls the engine), which residuals close (D40 a, e, f
  and D55 f, g for live builds) and which stay (D55 e; replay host builds keep the D40/D55
  bounds; D52 i(3) until 02b). D58 b is marked replaced by D60.
- [ ] E2. `CLAUDE.md` Commands or a README section and `arc build --help` give the setup steps
  (Linux: docker or podman; macOS: colima with enough memory, or Docker Desktop).

## Bounds
- Runtime CLI calls other than the build (`version`, `info`, `image inspect`, `kill`, `rm`) and
  the preflight probe: each bounded by its own timeout and output cap; tested with a fake runner
  that hangs and one that floods.
- The build run: wall timeout (C2), container memory, processes, CPU and tmpfs sizes (B4, B5);
  stdout capped at `max_wasm_bytes + 1` (B6), stderr at `max_log_bytes` (B9).
- Excluded: image build time and size (operator-run, not on the build path), bounded by nothing
  in `arc`; the engine's own resource use, bounded by the operator's engine/VM settings.
- **D55 (e) is not closed here:** the host still compiles the returned component with Cranelift
  in-process. It stays bounded as today (4 MiB generated-component cap checked first, 1 MiB per
  function, validation before compilation; measured worst ~25 s, ~1 GiB). Escalated (below).

## Validation rules for container output (untrusted, as model output)
- stdout: at most `max_wasm_bytes` bytes, non-empty, starts with `\0asm`; anything else is
  refused as in B6 (the host's `CacheModule::compile` validates the rest, D55 e).
- stderr: kept only as a capped, escaped log tail; never parsed for structure.
- Exit status: only a clean exit with valid stdout is success; the runtime's own codes are
  engine errors (B7); OOM is decided from the engine's report (B8).
- Probe output (A8): a fixed, small line format with a size cap; anything unparseable or
  missing is a refusal, never a pass.

## Tests to add first
All with a fake runner behind a crate-private trait (records argv, environment, stdin; scripts
outputs, exit codes, hangs and floods); mutation-confirmed.
- `arc-host` container tests: A5 (fixed dirs, override, relative/empty override, owner/mode
  refusal), A6 (remote endpoint refused, engine timeout), A7 (missing, stale label, run by ID,
  never pull), A8 (each probe property missing is a refusal; garbage probe output is a refusal),
  B1, B2 (planted variables absent), B3, B4 (golden argv), B5 (`None`/zero limit refused),
  B6 (cap + 1, empty, bad magic, published bytes and digest), B7 (compiler failure vs each
  engine failure), B8, B9 (flood does not block), C1, C2 (kill and remove by identity, return
  within grace).
- `arc-cli` build tests: A1 (live path selects the container; probe too), A2 (replay never calls
  the runner: a runner that fails the test on any call), A3 (each value of the old variable),
  A4 (each refusal creates no store, key or ledger and sends nothing), A9, C4 (interrupt during a
  fake run kills that job's container before exit 130).
- D2: Containerfile toolchain matches `PINNED_TOOLCHAIN`; changing any labelled input changes the
  label.
- Real engine, `#[ignore = "container: …"]`, run locally only: build the GSM8K fixture source in
  the container, compile and run it; A8's probe passes; a 1 s timeout leaves no container of that
  job; killing the client mid-build leaves no container after the grace; a probe image run shows
  the isolation of B4. Results (command, engine, output) in the PR.

## Platform-specific tests
- The fake-runner tests are platform independent.
- The real-engine tests need a container runtime, which no development machine has today. The
  lead asks the manager for one of: rootless podman in the Lima VM (Linux, the stricter case
  for A8) and/or colima + docker CLI on macOS (the owner's live path). Evidence: the ignored
  tests' output on each engine available, in the PR. Without any, the slice cannot show C3 or A8
  on a real engine and the approval request says so.

## Out of scope
- **02b** (outline below): staging and no-replace publication, reuse of an accepted component for
  identical source and alias checks at save (C4), cancellable work/target locks for host builds
  (C6), cancelling a detached build when its future is dropped and discarding late results
  (D52 i(3)).
- D55 (e): an out-of-process Wasmtime compile; escalated with options.
- Running replayed builds in the container (possible later through the same config; not wired).
- Publishing images to a registry.
- macOS-native sandboxing of the host build path.

## Slice 02b outline (spec written after 02a's spec review; manager sequences `arc-build`)
Crates: `arc-host` (`function_build.rs`: staging/no-replace publish, cancellable locks, a
cancellation handle for both builders) and `arc-build` (`src/implement.rs`: candidate and probe
builds, reuse of accepted components; `src/driver.rs`: cancellation on deadline/drop;
`src/store.rs`: promotion under the store lock, alias checks at save; their tests). Criteria in
behaviour terms: a build whose future is dropped (deadline, Ctrl-C) stops its compiler and
never writes into the store afterwards; a rebuild of byte-identical source never replaces an
accepted component (identical bytes: reuse; different: fail closed, accepted bytes kept);
`save` refuses conflicting aliases before signing; a held host work/target lock no longer blocks
the deadline or the first Ctrl-C.

## Alternatives considered
Brief `docs/slices/M5/02-container-brief.md` at `4db082b4128ff396341697045bcd6e1385b91aa7`.
Drafts: Codex (`scripts/codex-review draft`, gpt-6.2-astra, report cached as
`draft-02-container-brief-4db082b4128f-71cbd725c4fa1515.md`) and one Claude agent (Plan).
Both drafts agreed on: only cargo moves into the container; stdin/stdout, no bind mounts
(colima's partial sharing, D55 f/g); digest-pinned base, vendored locked crates; run by image ID
with pulling off; cleared environments; remove `ARC_ALLOW_HOST_BUILD`; replay stays on the host;
02a/02b split with 02b in `arc-build` (`implement.rs`, `driver.rs`, `store.rs`); D55 (e) stays.
- **Base:** the Claude draft (concrete flags, layered lifetime, no `arc-build` edit in 02a).
- **Folded in from Codex:** the effective-isolation preflight (A8) instead of trusting flags;
  remote engines refused (A6); runtime from fixed directories plus an explicit absolute override
  rather than `PATH`; job identity, never prefix cleanup (C1); mandatory limits (B5); OOM from
  the engine's report, not exit 137 (B8); engine failures never fed to B (B7); `/dev/shm` capped.
- **Rejected:** Codex's committed per-platform image-ID lock (local builds are not reproducible,
  so a committed ID needs a published registry image: an outward-facing step for the owner, and
  more than this slice needs; the label check plus run-by-ID gives consistency, and the trust
  model already trusts the operator's engine); Codex's separate host supervisor process that
  outlives `arc` (the in-container deadline that the build cannot signal plus stdin-close
  teardown bound orphans without another long-lived process); Codex's proposal to keep live
  builds disabled until D55 (e) is closed (an owner decision, escalated, not taken by the lead);
  running all of `arc build` in the container (credentials, budget state and the signing key
  would sit next to the workload); bind mounts and `docker cp`; keeping a host escape hatch for
  live builds (Q5 C makes the container required).

## Escalated to the manager (not decided here)
- **D55 (e) compile deadline/memory cap.** D55 (e) names it a residual of "the required M5
  container slice ... before the first live B run". Options: (1) accept today's bounds for the
  MVP live run and amend D55 (e) (4 MiB/1 MiB caps, validation first; ~25 s, ~1 GiB measured
  worst); (2) a process-level watchdog around `CacheModule::compile` that ends `arc` (fail
  closed) past a deadline or RSS cap, no `unsafe`, small; (3) a separate bounded Wasmtime worker
  that compiles and dispatches (Codex's proposal; changes the executor boundary,
  cross-milestone); (4) compile in a child and `unsafe Component::deserialize` (unsound against
  a compiler exploit: a compromised child returns native code). Lead's recommendation: (2) as a
  small slice (02c) before the first live B run, or (1) if the owner accepts the measured bounds.
- **Container runtime for the real-engine tests** (Platform-specific tests).

## Spec review
(to be filled: `reviewer-spec` and `scripts/codex-review spec` on the committed spec)
