# Slice 02b: build staging, cancellation and the live-build switch (M5)

**Branch:** `m5/02b-build-staging` **Depends on:** M5/02a (#150, merged) and M5/02c (#155). 02b
merges last, so it carries A7, the lifting of 02a's A10 (manager decision 2026-11-24, option 2).
**Classification:** code; paper semantics or money: money yes (it opens live builds, and it
changes what a build can write after its deadline); sandbox, generated code, network, secrets,
money or `unsafe`: **yes**
**Reviewers:** security, rust, tests, spec, codex (round 1)
**Size:** about 400 production lines, excluding tests and docs. arc-host publication, staging and
cancellation take about 180; arc-build reuse, alias checks and cancellation wiring about 120;
arc-cli about 30; the 02a follow-ups about 70.

**Files (for the manager's sequencing):**
- `arc-host`: `src/function_build.rs`, `src/container.rs` (and `src/container/`),
  `src/guest_build.rs`, their tests.
- `arc-build`: `src/implement.rs` (candidate and probe builds, reuse of an accepted component),
  `src/store.rs` (alias checks at save), `src/driver.rs` (cancelling builds at the deadline and
  on drop), and their tests (`src/implement/tests*`, `src/store/tests.rs`,
  `src/driver/tests.rs`).
- `arc-cli`: `src/build.rs` (lift A10, the leftover-container sweep, if it lives there),
  `src/args.rs` (help text), `src/build/tests/guards.rs`.
- `scripts/container-image` and `scripts/tests/container-image.test.sh`.
- No edits to `root.rs`, `reply.rs` or `lib.rs` in `arc-build` (M5/04), to `arc-build`
  construction (M5/05), to `arc-embed`, `arc-llm`, `guests/` or `wit/`.

**One-way door:** no. Staging lives in the existing host scratch area (`<store>/.build`, which
`save` and `load` never read). The manifest, the component names and the store layout do not
change, nothing changes in WIT, and no "open" decision is involved.

**Decision:** D60 d (under D60, M5/02), amending D52 (i)(3) and closing triage C4 and C6.

## Goal
Every build stops writing into the store once `build_cache` has returned. A rebuild never
replaces an accepted component. A held host build lock no longer blocks the deadline or Ctrl-C.
`save` checks every alias. With that, the last prerequisites of the first live B run are in place,
so this slice lifts 02a's A10. Live builds still need the user's `ARC_LIVE=1`, the M2 guard and
the D43 cap. It also takes three small follow-ups of 02a.

## Paper reference
n/a. The paper does not describe how or where its caches are built, nor store publication (D45,
D46 and D52 are this project's).

## Acceptance criteria

**A. Publication and reuse (C4).**
- [ ] A1. **No replace.** Publishing a component never replaces an existing file under that
  component name with different bytes:
  - Identical bytes are a success, and the file is left untouched.
  - Different bytes are a distinct error that arc-build treats as a host fault (never feedback
    to B). The existing file keeps its bytes.
  - This holds for both builders, host and container, and for a candidate, a probe or a store
    write.
- [ ] A2. **Validate before publish.** A component reaches the store's component name only after
  it compiled (`CacheModule::compile`) and passed the checks that come before its acceptance in
  the Phase 5 loop. Until then it lives in staging under `.build`. A candidate rejected for any
  reason leaves no file under a component name. The spec review M5 case is covered: output of
  only the Wasm magic bytes never reaches the store.
- [ ] A3. **Reuse.** A written candidate whose source is byte-identical to an already accepted
  function's source in the same build reuses that function's component and module, with no
  rebuild and no publication. It still runs its own checks (its test inputs, its judge).
- [ ] A4. **Aliases at save.** `save` refuses, before anything is signed or written, a library in
  which two entries share a component name with different digests. Each alias is checked against
  the bytes on disk, not only the first one seen.

**B. No late writes; cancellation (D52 i(3), C6).**
- [ ] B1. After `build_cache` returns (success, failure, deadline, interrupt), no build it started
  creates or replaces a file under a component name in the store, and nothing writes to the store
  directory outside `.build`. Staging leftovers under `.build` are removed by the next build, as
  `fn-*` leftovers are today (D55 c rules: exact names only, symlinks never followed).
- [ ] B2. A build whose future is dropped (at the deadline, on Ctrl-C, or because its caller
  stopped) stops its compiler promptly:
  - Container: the job's container is killed by its identity, as in 02a C1.
  - Host: the cargo process group is killed.
  - The blocking thread returns within a documented bound, and nothing is published afterwards.
- [ ] B3. **C6:** a host build waiting for the work or target lock does not delay the deadline or
  the first Ctrl-C. The wait ends when the build is cancelled, and `build_cache` returns on time.
  Two builds of different stores still never share a target, and one store's builds still
  serialise.
- [ ] B4. A save already started still finishes (D46 e, D52 e unchanged); B1 is about builds.

**C. Live builds (A7).**
- [ ] C1. A live `arc build` that passes every 02a container check is no longer refused (02a's
  A10 is removed with its message and test). A test shows a live build with a working fake
  container environment reaching the client.
- [ ] C2. Every other 02a refusal and the 02c watchdog are unchanged. `arc build --help` no
  longer says live builds are refused.

**D. 02a follow-ups.**
- [ ] D1. `scripts/container-image` shows the engine's build output. At least a bounded tail of
  it appears on failure, so a failed image build can be diagnosed without hunting for a scratch
  file.
- [ ] D2. A build container left stopped by an `arc` that was killed (no `--rm`, by design) is
  removed by a later run. The later run removes only exited containers that carry this
  project's label and whose creating process is gone. It never removes a running container, or
  one whose creator is alive. It still never cleans up by name prefix (02a C1).
- [ ] D3. The probe's mount allowlist accepts under `/proc`, `/sys` and `/dev` only the exact
  mount points the supported engines create, as recorded from the 02a colima run plus a listed
  podman set. Any other mount there is a refusal.

**E. Records.** D60 d in `docs/ARCHITECTURE.md`. Mark D52 (i)(3) and triage C4/C6 closed
there. The `docs/slices/M5/README.md` row for 02b.

## Bounds
- B2's return bound: the container kill and host group kill reuse 02a/02c's bounded calls.
  Unconfirmed removal is reported as in 02a C2.
- Staging space is bounded like the per-source target: one staging entry per running build,
  removed on every path and swept at the next build.
- D2's sweep: one bounded `ps`-style engine call per process at the first build, with an output
  cap.

## Validation rules for model output
n/a. No new parsing of model output; candidate source still passes the source gate.

## Tests to add first
Mutation-confirmed.
- A1: a second publish with identical bytes succeeds and leaves the file; with different bytes it
  fails, and the first file is byte-identical afterwards (host builder, container builder through
  the fake runner, store write).
- A2: a candidate whose compile or check fails leaves no file under a component name. Output of
  only the magic bytes never reaches the store.
- A3: an identical-source candidate makes no build call (counting `build_fn`) and still runs its
  checks.
- A4: two aliases with different digests are refused before signing. The second alias's file is
  checked.
- B1: with a builder that blocks until released, let `build_cache` return at its deadline, then
  release the build. The store directory is unchanged outside `.build`.
- B2: dropping the future kills the fake container or host group, and the thread returns within
  the bound.
- B3: hold the work lock from another thread. `build_cache` returns at its deadline, and the
  first interrupt exits.
- C1, C2: arc-cli guard tests.
- D1: the script test shows the engine output tail on failure.
- D2: fake runner. An exited, labelled container with a dead creator is removed; running ones,
  live-creator ones and unlabelled ones are not.
- D3: allowlist accept and refuse cases.
- Real engine (ignored, run on colima before approval): a killed `arc`'s stopped container is
  removed by the next run; the 02a real-engine suite still passes.

## Platform-specific tests
Host process-group kills and lock cancellation: Linux evidence from ci.yml at approval and/or
`scripts/gate-linux`. Real-engine tests run on colima (macOS); no Linux engine is installed.

## Out of scope
- Cross-build reuse of components (only identical source within one build, A3).
- Changing the store format or the signing.
- The macOS in-process RSS measurement and the `disallowed-methods` entry (02c follow-ups).

## Alternatives considered
n/a (not a one-way door).

## Spec review
(to be filled)
