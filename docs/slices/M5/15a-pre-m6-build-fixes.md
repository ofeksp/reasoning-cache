# Slice 15a: pre-M6 build fixes (M5)

**Branch:** `m5/15a-pre-m6-build-fixes` **Depends on:** none (parallel with 15b, which owns
`arc-serve`, `arc-llm`, `arc-cli` and `scripts/`)
**Classification:** code; paper semantics or money: no (D67 a's contract check, D60's build
boundary); sandbox, generated code: **yes**
**Reviewers:** spec, tests, rust, security, codex
**Size:** about 120 production lines (A: a refusal on two public entry points; B: one profile key
in two manifests; C: one comparison), well inside one implementer's context. Files:
`crates/arc-build/src/{driver.rs,implement.rs,validate/contract.rs}` (`BuildError` is in
`driver.rs`), `crates/arc-build/Cargo.toml` (dev-dependency on `arc-host`'s `test-support`
feature, if the container-config test needs it), `guests/template/Cargo.toml`, `guests/Cargo.toml`,
tests in `arc-build` and `arc-host`.

**One-way door:** no. A tightens an existing trust boundary (D60) with a refusal that can be
lifted; no WIT, on-disk or "open" decision changes. Codex `spec` review runs anyway (sandbox).

**Decision:** D74 (one row, parts a-c).

## Goal
Close three defects the M5 milestone-end integration review (main 03415ef) found before M6's
GSM8K harness calls the build as a library: a library build with a live B compiles model-written
Rust on the host (Codex M5 B1), a guest integer overflow returns a wrong answer instead of
trapping (Codex B7), and `at_most` is decided in rounded `f64` (Codex B9). The brief's fourth
candidate (Phase 3 seed match, spec reviewer major 3) is confirmed as a defect but not fixed here;
see "Escalated: the seed match".

## Paper reference
n/a for the paper's semantics: the paper loads Python caches in-process, so how generated code is
built (D5, D60) and checked (D67 a) are this project's choices. §2.2.1 Phase 5 (candidates) and
Phase 3 (parameter contracts) are where the touched code sits.

## Confirmation of the candidates (lead, at origin/main f8eeb84)
1. **Holds** (*cited*). `FunctionBuildConfig::new` (`crates/arc-host/src/function_build.rs:288`)
   has `container: None`; only `arc-cli` (`build.rs:427-435`) switches a live build to
   `for_container`. `BuildEnv::new` (`crates/arc-build/src/driver.rs`) and `HostEnv::new`
   (`implement.rs:128`) take any config, and neither `build_cache` nor `Builder::implement`
   looks at the client, so a library caller with a paid `LlmClient` compiles B's source with the
   host toolchain (D35/D40 bounds only, not D60's container).
2. **Holds as a defect; the fix as briefed reopens a recorded wrong hit.** See "Escalated".
3. **Holds** (*cited*). Generated candidates compile with `guests/template/Cargo.toml`'s
   `[profile.release]` (`opt-level = "s"`, `panic = "abort"`, no `overflow-checks`), on the host
   (`guest_build.rs:354`, `--release`) and in the container (`container/entry.sh:43-44`, the same
   manifest copied into the image). Release has overflow checks off, so `i64` arithmetic wraps.
   `tests/opt_profile.rs` checks only the root workspace's dev/test profiles and is unaffected.
4. **Holds** (*walked*). `holds` (`validate/contract.rs:453`) decides `at_most` as
   `cmp(a.num.times(b.per), b.num.times(a.per))`: for `at_most(29 %, 0.29)` that is
   `29` against `0.29 × 100 = 28.999999999999996`, `Greater`, so an equal boundary is refused;
   for two percents near `f64::MAX` (`2e307 %`, `1e307 %`) both products are `+inf`, `Equal`, so a
   larger value passes. The exact `decimal` mantissa and exponent are already parsed per operand.

## Acceptance criteria

### A. A live B never compiles on the host (D74 a; D60)
- [ ] **A1.** `build_cache` with a paid B client (`BuildEnv::models`, paid as `LlmClient::is_paid`
      reports it: live and recording clients) and a function-build config that does not build in
      the container refuses before any model call: no request is sent, no budget is reserved, the
      store directory gains no file it did not have, and the error says that a live build must
      build its candidates in the container (D60) and how to configure it. "Builds in the
      container" means a checked container build is attached to the config
      (`FunctionBuildConfig::container()` is `Some`, i.e. `with_container` after
      `ContainerBuild::check`); `for_container` alone does not count.
- [ ] **A2.** `Builder::implement` (the public Phase 5 entry) with a paid client and a `HostEnv`
      whose build config does not build in the container refuses before any B call, the same way
      (its existing "invalid input" refusal path or an equivalent typed error).
- [ ] **A3.** Free clients (replay and fake) keep host compiles: a replayed `build_cache` and a
      fake-client `Builder::implement` with a host config still build candidates on the host
      (the existing replayed e2e and Phase 5 tests pass unchanged).
- [ ] **A4.** Neither `build_cache` nor `Builder::implement` combines a paid B with a host
      compile. (Trust, unchanged from D60: replay fixtures and fake responses are repository
      inputs reviewed like code, so a free client's host compile stays D35/D40's; the low-level
      `arc_host::build_component`/`build_function` compile whatever source their caller passes
      and are not B paths.) Tests that need a
      paid fake client with candidate builds keep working only through a test-only seam: explicit
      `#[cfg(test)]` state set where a test injects its own build function, never inferred by
      comparing build functions (production passes `build_component` explicitly through
      `HostEnv::metered`, and several tests pass it too); no public flag, setter or environment
      variable lifts A1/A2. A paid B with an attached container build is not refused: a test
      shows such a build reaching Phase 5 (a Phase 5 request seen by the fake transport), so a
      guard that refuses every paid B fails it.
- [ ] **A5.** The refusals depend on B's client only (the source is B's); J's and the
      primitives' clients being paid with a free B does not refuse.

### B. A guest integer overflow traps (D74 b)
- [ ] **B1.** A generated candidate whose integer arithmetic overflows traps when run, built
      through the public function build on the host: the run returns the host's trap error, never
      a wrapped value. Covered: the overflow-checked operators (`+ - * / %`, negation, shifts by
      too much) and the std operations that inherit the caller's overflow checks (`pow`,
      `Iterator::sum`/`product`); tested with `*`, `sum` and `pow`. Not covered (B's explicit
      choice, not a trap): `as` casts, `wrapping_*`, `saturating_*`, `overflowing_*`.
- [ ] **B2.** The host build and the container build compile with the same release profile that
      has overflow checks on (both read `guests/template/Cargo.toml`); a test pins that the
      template's release profile enables them in the bytes the image is built from (the
      template entry of the image's build context, `arc_host::container`'s context files, which
      its inputs label hashes), and that the container entry builds that manifest in release
      mode. An `#[ignore]`d real-engine test (with the existing ones in
      `container/tests/real_engine.rs`) builds an overflowing candidate in the container and
      shows it traps while a small product returns its value; it needs the rebuilt image, so it
      is run after merge when the image is rebuilt (D3), not by the implementer.
- [ ] **B3.** The hand-written guests' workspace (`guests/Cargo.toml`) release profile enables
      overflow checks too, pinned by the same test. It changes only the hand-written fixtures
      (candidates build from the template); their tests and the e2e fuel and size caps
      (`e2e_gsm8k` included) pass unchanged, which the PR states.
- [ ] **B4.** No serve change: a trap is already a cache fault that falls back to S
      (`crates/arc-serve/src/tests/dispatch.rs` `traps_and_exhausted_limits_are_cache_fault`,
      `tests/serve.rs` `guest_error_is_run_failed_and_trap_is_cache_fault`). The PR names them.

### C. `at_most` is exact (D74 c; amends D67 a's condition check)
- [ ] **C1.** `at_most(a, b)` holds exactly when `a ≤ b` as decimal numbers, a `percent` read as
      value / 100, for every pair of numbers the contract check accepts (integers beyond 2^53,
      negatives, zero and floats as JSON writes them included): `at_most(29 %, 0.29)` and
      `at_most(0.29, 29 %)` hold; `at_most(0.30000000000000004, 0.3)` does not;
      `at_most(2e307 %, 1e307 %)` does not and `at_most(1e307 %, 2e307 %)` does; integers past
      `MAX_DIGITS` significant digits are exact too (`at_most(u64::MAX, u64::MAX)` and
      `at_most(i64::MIN, i64::MIN)` hold, `at_most(u64::MAX, u64::MAX - 1)` does not); a huge
      exponent gap is ordered (`at_most(1e-300, 1e300)` holds, the reverse does not); no operand
      pair is decided equal by overflow or rounding. The 18-significant-digit limit
      (`MAX_DIGITS`) stays confined to `integral_product` and `integral_quotient`.
- [ ] **C2.** One check for build and serve (the existing shared `contract::check`); the other
      relations (`integral_product`, `integral_quotient`) are unchanged.

### D. Records
- [ ] **D1.** `docs/ARCHITECTURE.md` gets row D74 (a-c) and D60/D67 a cross-references; D60's
      text says library builds with a paid B are refused without the container.
- [ ] **D2.** No recorded LLM request changes (the MVP fixtures in
      `crates/arc-cli/tests/fixtures/mvp/`, Q6 in `crates/arc-build/tests/fixtures/q6_spike/`):
      the replayed e2e tests pass on the unchanged fixtures. If one does change, the PR says which
      and why, and the lead lists the re-record in the approval request.
- [ ] **D3.** The handoff says the container image's inputs label changes with the template, so
      `arc build` refuses the stale image until it is rebuilt with the setup command (nobody
      rebuilds the shared image tag before merge: main's binary would then refuse it).

## Bounds
none (no limit is excluded or added).

## Validation rules for model output
n/a: no new parsing. B1 changes how B's source behaves when run, not how it is accepted.

## Tests to add first
Mutation-confirmed (each fails when the guarded code is removed or inverted).
- `arc-build` driver tests: a paid fake B with a host config refuses `build_cache` before any
  call (the fake transport saw no request, the budget spent and reserved 0, no new file in the
  store); the same with a container config gets past the check (the refusal is not raised; the
  build may fail later for an unrelated reason in the test); a free client with a host config
  is not refused; a free B with a paid J is not refused.
- `arc-build` implement tests: `Builder::implement` with a paid client and a host `HostEnv`
  refuses before any B call; with a free client it proceeds.
- `arc-host` function build test: a candidate that multiplies two `i64` inputs, run on
  `[4294967296, 2147483648]`, traps (host build, real compile; macOS and Linux).
- `arc-host` profile test: both release profiles enable overflow checks; the container entry
  builds `guests/template/Cargo.toml` with `--release`.
- `arc-build` contract tests: the C1 cases, each as its own assertion.

## Platform-specific tests
- The B1 trap test compiles a real guest on the host: same on both platforms; evidence is
  `gate test` on macOS plus the approval-time CI run, or `scripts/gate-linux <head-sha> test`
  while Actions is off (`docs/PLAN.md`).

## Out of scope
- N2 pronoun swaps, f64 noise in unrounded roots, M6's build-time variant check, every
  hardening-freeze row (brief).
- Float overflow (`f64` to infinity) in generated code: the answer contract and serve's answer
  check own it; not a wrapped-integer case.
- `arc-serve`, `arc-llm`, `arc-cli`, `scripts/` (15b's crates). `arc_host::build_function`'s
  public host compile (no client in sight; Follow-ups row "make `build_function*` test-only").
- The seed match (below).

## Escalated: the seed match (brief item 2, spec reviewer integration major 3)
**The defect holds** (*cited*: D68 d, `validate::seed_match`): a seed writing `$2.50`, `1,000`,
`5.0`, `1e3`, `three` or `3, 4 and 5` cannot match a number or list slot, Phase 3 re-asks B, and
the build can fail after paid calls.

**The fix as briefed reopens a recorded wrong hit** (*walked*, D68 d's amendment after 09c
round-1 Codex #2): normalising so that equal values in different spellings match lets a seed
"How many decimal places does 2.50 have?" (golden 2) pass with template "… {{1}} have?" and value
2.5. Stage 1 then validates a root with root(2.5) = 2: J judges the root against the seed's
golden answer, so B writes whatever maps 2.5 to 2 (the value has lost the trailing zero the
answer depends on). At serve, "How many decimal places does 2.5
have?" renders exactly (`render` writes 2.5), so it is fast-accepted and answered 2 (right: 1).
The same holds for number words ("How many letters are in three?") and, in principle, any
spelling that carries meaning. No two different values match here, so the brief's guard ("never
two different values") does not stop it. The PLAN Follow-ups row's own fix (record on the entry
that the seed needed a spelling change, refuse it as a fast-accept witness) is not enough either:
serve's non-fast path asks T whether the rendering ("… 2.5 have?") is equivalent to the question
("… 2.5 have?"), which it is. The template has lost the seed's spelling, so only something that
keeps the spelling closes it. Every such design changes the entry record and serve's renderer
(`arc_build::render`, shared with `arc-serve`), which is a one-way door and in 15b's crate.

**Options** (the decision is the manager's; the lead recommends A):
- **(A) Spelling-carrying slots** (as an M6 slice before the GSM8K harness): each numeric
  slot carries its seed style (fixed decimals, digit grouping; maybe a scientific form) and
  `render` writes values in that style, so the seed renders back exactly and a same-style
  question can still fast-accept; number words and prose lists stay unmatched or get a style
  later. The style is either a new entry field (manifest version bump) or derived at load from
  the raw seed query the v3 manifest already saves (the template's literals locate each slot's
  spelling; an ambiguous alignment is refused): an on-disk decision either way, plus a serve
  behaviour change in both crates. Old caches keep the shortest form. Spec questions: which styles, and whether a seed
  with mixed styles in one slot is refused.
- **(B) Keep the exact match, measure first:** M6's harness counts seed-match build failures on
  its GSM8K seeds and decides (A) from the rate. Cheap middle step: refuse at once (no re-ask)
  when the only mismatch is the spelling of an equal value, since B cannot fix it with a number
  slot; this saves the paid re-asks but changes Phase 3's re-ask flow (a re-record only if a
  fixture holds such a re-ask; none is known).
- **(C) Tolerant match as briefed:** rejected here: it reopens D68 d's B1 as walked above.

## Escalated: stores built before D74 b (Codex spec B1)
**Holds** (*walked*): B changes only new compiles. `CacheStore::load` compiles the saved Wasm
bytes (`crates/arc-build/src/store.rs`), so a cache built before this slice keeps wrapping
arithmetic, and an exact-template numeric question can fast-accept a wrapped answer that fits
the answer contract. Not introduced by this diff (it is the pre-existing behaviour of every
saved cache), and refusing old stores is an on-disk-format decision that would also retire the
paid showcase and sweep caches. **Options** (manager's decision; the lead recommends (i) folded
into the M6 manifest change the seed-match option A needs anyway):
- (i) Record the guest profile in the manifest (a version bump or field) and refuse, with a
  rebuild message, stores built before it.
- (ii) Accept as a residual: the showcase caches are demos; every M6 cache is built after this
  slice.

## Alternatives considered
n/a (not a one-way door). For A, a refusal in `FunctionBuildConfig::new` itself was considered
and rejected: arc-host does not see the client, and replay builds and tests use that config.

## Spec review
Reviewed `docs/slices/M5/15a-pre-m6-build-fixes.md` at `d5fcba863247f1ba949f0e943dadbf6b13e6f32c`.
- `reviewer-spec` (https://github.com/ofeksp/reasoning-cache/pull/269#issuecomment-7241797970):
  no blockers or majors, 6 minors; candidates and the seed-match argument confirmed, no other
  public B compile path found. Changed: the A4 test seam (explicit test-only state, no
  build-function comparison); C1 adds full-width integers and exponent gaps; file list
  (`BuildError` in `driver.rs`, `test-support` dev feature); B3 states the fixture caps; B1
  scopes which operations trap; the escalation names the lead's recommendation and why the root
  over-fits.
- Codex `spec` (report `~/.cache/reasoning-cache/codex-review/spec-15a-pre-m6-build-fixes-d5fcba863247-ded1d7bc95afb531.md`,
  1 blocker, 3 major, 3 minor). B1 (old stores keep wrapping): holds, pre-existing and an
  on-disk decision, escalated above. M2 (decimal operands): folded into C1. M3 (guard tests
  pass if every paid B is refused): A4 now requires a paid B with a container to reach Phase 5,
  and A1 defines "builds in the container" (`for_container` alone does not). M4 (container
  test inspects repo files only): B2 now pins the template bytes in the image's build context
  and adds an ignored real-engine trap test, run after the image rebuild. m5: A4 scoped to the
  two entry points with D60's trust statement. m6: option A notes the load-time derivation from
  the saved seed query. m7: `scripts/gate-linux` allowed as Linux evidence.
