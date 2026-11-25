# Slice 02b: build staging, cancellation and the live-build switch (M5)

**Branch:** `m5/02b-build-staging` **Depends on:** M5/02a (#150, merged) and M5/02c (#155). Whichever
of 02b and 02b2 (embedding bounds, `02b2-embed-bounds.md`) merges last carries A7, the lifting
of 02a's A10 (manager decisions 2026-11-24, option 2 and the 02b2 split). If 02b merges first,
C1 moves to 02b2.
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

**One-way door:** no. Unaccepted components stay in memory or host scratch, which `save` and
`load` never read. The manifest, the component names and the store layout do not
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
- [ ] A1. **No replace.** Writing a component under its component name
  (`<sha256 of source>.wasm`) never replaces an existing entry:
  - an existing regular file with identical bytes is a success and is left untouched;
  - a file with different bytes, or any other entry under that name (symlink, directory, FIFO),
    is a distinct error that arc-build treats as a host fault, never as feedback to B (tested
    through `host_feedback`). The existing entry is left untouched.
  This holds whichever builder (host or container) produced the bytes.
- [ ] A2. **Publish at acceptance only.** A candidate's component is written under its component
  name only when the Phase 5 loop accepts the function: after it compiled
  (`CacheModule::compile`) and passed every check, the judge included. Until then it exists only
  in memory and host scratch. A rejected candidate leaves no file under a component name.
  Output of only the Wasm magic bytes never reaches the store (spec review M5). The known-good
  probe (D52 f) publishes nothing. The public `build_component` no longer writes into
  `cache_dir`. Publication is a separate step that arc-build takes at acceptance; the public API
  change is recorded in D60 d.
- [ ] A3. **Reuse (amended after review round 1).** A written candidate whose source is
  byte-identical to a component **this build published** (any Phase 5 attempt) is not rebuilt.
  It reuses that component's bytes and digest, which this build recorded when it published them,
  and still runs its own checks (its test inputs, its judge). A file under a component name
  that this build did not publish is never reused and never trusted: whatever the build does
  with such a file (refusing the store, or treating the name as a host fault) happens before
  any paid call. A test counts `build_fn` calls (zero for the reused candidate) and checks
  that the checks still ran. Another test plants a different source's real component under a
  name and shows it is not accepted.
- [ ] A4. **Aliases at save.** `save` refuses, before anything is signed or written, a library in
  which entries sharing a component name carry different digests. Every alias is compared with
  the bytes on disk, not only the first one seen. Tested on `save` directly, since A3 makes this
  unreachable through `build_cache`.

**B. No late writes; cancellation (D52 i(3), C6).**
- [ ] B1. After `build_cache` returns (success, failure, deadline, interrupt), no build or
  publication it started creates or replaces anything under a component name in the store. A
  publication either completes before `build_cache` returns or never starts. That includes one
  already queued on a blocking thread when the future is dropped. The B1 tests block both a
  compile and a publication across the deadline.
- [ ] B2. A build whose future is dropped (at the deadline, on Ctrl-C, or because its caller
  stopped) stops its compiler. A container job is killed by its identity (02a C1), and a host
  build's cargo process group is killed. The blocking thread returns within 10 s, or the
  documented bound of 02a's kill/remove calls if that is longer. Unconfirmed removal is reported
  as in 02a C2.
- [ ] B3. **C6:** waiting for the host work or target lock does not delay `build_cache`'s
  deadline or its handling of the first interrupt. The wait ends when the build is cancelled.
  Two stores' builds still never share a target, and one store's builds still serialise.
- [ ] B4. A save already started still finishes (D46 e, D52 e unchanged); B1 is about builds.

**C. Live builds (A7).**
- [ ] C1. (Manager's sequencing rule, 2026-11-24: whichever of 02b and 02c merges last lifts A10;
  D52 (i)(1) and (i)(2) stay open as recorded residuals, bounded by the D43 cap and the save
  rule.) A live `arc build` that passes every 02a container check is no longer refused (02a's
  A10 is removed with its message and test). A test shows a live build with a working fake
  container environment reaching the client.
- [ ] C2. Every other 02a refusal and the 02c watchdog are unchanged. `arc build --help` no
  longer says live builds are refused.

**D. 02a follow-ups.**
- [ ] D1. `scripts/container-image` shows the engine's build output. At least a bounded tail of
  it appears on failure, so a failed image build can be diagnosed without hunting for a scratch
  file.
- [ ] D2. A build container left stopped by an `arc` that was killed (no `--rm`, by design) is
  removed by a later run:
  - **Label.** Every build and probe container carries this project's label and the identity of
    its creating process: the pid plus something that tells a reused pid apart, e.g. the
    process start time.
  - **What the sweep removes.** At its first build, a later run removes only exited containers
    with that label whose creating process no longer exists. It never removes a running
    container, one whose creator is alive, or an unlabelled one.
  - **02a C1 is narrowed:** besides kills by job identity, this sweep by label and dead creator
    is the one other cleanup. It is recorded in D60 d.
  - **Engine errors.** An engine error during the sweep is a one-line warning and never fails or
    delays the build beyond the sweep's bounded call.
- [ ] D3. The probe's mount allowlist accepts under `/proc`, `/sys` and `/dev` only an exact list
  of mount points: the ones the 02a colima run recorded, plus docker's and podman's documented
  defaults (masked and read-only paths), each cited in D60 d. Any other mount there is a
  refusal. Podman and Linux docker remain unverified on a real engine, and D60 d says so.

**E. Records.** D60 d in `docs/ARCHITECTURE.md`, including the public `build_component`
change and the narrowing of 02a C1. D52 (i)(3), D43 (h)'s detached-build residual, and triage C4
and C6 are marked closed, and D46 (e) and D55 (c) are amended where they describe late or
leftover component files. The `docs/slices/M5/README.md` row for 02b.

## Bounds
- B2's return bound: the container kill and host group kill reuse 02a/02c's bounded calls.
  Unconfirmed removal is reported as in 02a C2.
- Unpublished components are held in memory, bounded by `max_wasm_bytes` per running build.
- D2's sweep: one bounded `ps`-style engine call per process at the first build, with an output
  cap.

## Validation rules for model output
n/a. No new parsing of model output; candidate source still passes the source gate.

## Tests to add first
Mutation-confirmed.
- A1 (publication step):
  - identical bytes succeed and leave the file;
  - different bytes fail and leave the first file byte-identical;
  - a symlink, directory or FIFO under the name is refused and left alone;
  - arc-build classifies the new error as a host fault.
- A2: a candidate failing compile, a check or the judge leaves no file under a component name.
  Output of only the magic bytes never reaches the store. The probe writes nothing.
- A3: a candidate whose component name exists (accepted earlier in this build, in another
  attempt, or left by an earlier build) makes zero `build_fn` calls and still runs its checks.
- A4: `save` with two aliases of different digests is refused before signing, and the second
  alias's file is compared.
- B1: one builder and one publication, each blocking until released, held across the
  deadline. After `build_cache` returns and both are released, the store is unchanged outside
  `.build`.
- B2: dropping the future kills the fake container or host group, and the thread returns within
  the bound.
- B3: hold the work lock from another thread. `build_cache` returns at its deadline.
- C1, C2: arc-cli guard tests.
- D1: the script test shows the engine output tail on failure.
- D2: fake runner.
  - Removed: an exited container with the label and a dead creator.
  - Left alone: running ones, ones with a live creator, and ones created in another pid namespace or on another host sharing the engine (a reused pid with a different start time counts as a dead creator, so its container is removed; amended after review round 1). Unlabelled ones are left alone too. (Old wording: including a reused pid with a different
    start time), and unlabelled ones.
  - An engine error is only a warning.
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
`reviewer-spec` on `776582d2fed7978f3aad393f3c10a5e18817f65d`: 0 blockers, 3 majors, 8 minors
(https://github.com/ofeksp/reasoning-cache/pull/159#issuecomment-7146482160). Changes:
- M1: A3 reuses any existing component under the name, across attempts and builds, so A1's
  conflict cannot end a build after paid work.
- M2: A2 and B1 specify where publication happens. It happens at acceptance, the judge
  included, and never after `build_cache` returns, including a publication already queued. The
  probe publishes nothing. The `build_component` API change is named.
- M3: D2 specifies the label and creator identity, records the narrowing of C1 and gives the
  engine-error rule.
- Minors:
  - No staging directory: bytes stay in memory.
  - Non-regular entries are refused, with a classification test.
  - B2 has a numeric bound.
  - B3 is narrowed to the lock wait.
  - A3 is counted, and A4 is tested on `save`.
  - D3's evidence limits are stated.
  - C1 cites the manager's rule and the remaining residuals.
  - E covers D43 h, D46 e and D55 c.
  - D1 to D3 stay in this slice at the manager's request.
