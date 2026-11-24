# Slice 05: test infrastructure (quality)

**Branch:** `quality/05-tests` **Depends on:** quality/01-04, 06-08 (merged; base `92c1af6`)
**Classification:** code (tests, test fixtures, `.config/nextest.toml`); paper semantics or
money: no (no production behaviour changes); sandbox, generated code, network, secrets, money
or `unsafe`: no. The committed replay fixtures are written by `RecordingTransport`, whose secret
refusal stays in force (a test sentinel secret), and the gate's secret scan covers them.
**Reviewers:** tests, rust, codex (round 1). Spec review: `reviewer-spec` on this file.
**Size:** about 0 production lines (no production code is expected to change; if one must, it is
a net reduction and adds no test-only switch). Test code: roughly 600-900 lines moved, a net
reduction of roughly 250-400 test lines, plus one committed fixture directory (data). Split
into 05a and 05b after spec review (section "Split").

**One-way door:** no. No WIT, manifest, ledger or replay-fixture **format** change (the new
fixtures are written by the existing writer in the existing format), no trust boundary, no open
decision.

## Goal
Less duplicated test scaffolding and less wasted gate time, with every existing assertion kept:
the CLI replay tests use committed fixtures produced by the real recorder instead of building a
guest per test to regenerate them by hand; `arc-build`'s shared fixtures get a home of their own
and only the tests that build guests are serialised; host tests stop recompiling guests they
already compiled; one copy each of the fake embedders and ledger readers per crate; the gsm8k
guests use `?` on SDK errors. Source: `docs/reviews/quality-2026-11-triage.md` B6; raw evidence
`docs/reviews/quality-2026-11-codex.md` (pass "cross" 3; "core" 5; "llm" 5, 6; "embed" 2;
"host" 3; "build" 5; "cli" 1); `docs/PLAN.md` Follow-ups (gsm8k `err` helpers, from PR #118).

Lead confirmation against the code at `92c1af6` (all hold; line numbers approximate, drifting
by up to ~30; host test files are under `crates/arc-host/src/tests/`):
- **CLI fixtures.** `crates/arc-cli/tests/e2e_build_cli.rs` `write_fixtures` (~241) runs
  `build_cache` on a scripted `FakeTransport` (a real guest build) and writes version-2 fixtures
  by hand (`Fixture { v: 2, .. }`, grouping by `key_of`, `<key>.json` paths): the decisions
  `arc_llm::replay::RecordingTransport` owns. Four tests call it (`c1_a_replayed_build_…`
  ~318, `c1_a_stdout_error_…` ~368, `c1_a_second_signal_…` ~1066, `c1_the_first_signal_…`
  ~1101); all discard the returned key. Its `script()`/`reply()` (~196-240) duplicate
  `crates/arc-cli/src/build/tests.rs` `script(source, primitive)`/`reply` (~41-90).
- **arc-build.** `driver/tests.rs` ~29, `root/tests.rs` ~15 and `store/tests.rs` ~24 import
  constants, `memo_build`, `shared_component`, `analysis`, `builder_with`, `judge_with`,
  `env_with`, `cost_of`, `estimate`, `data`, `fail`, `helper_reply` from `implement::tests`.
  `FailOn` is defined in `implement/tests.rs` ~2612, `root/tests.rs` ~889 and
  `store/tests.rs` ~1441 (plus `FailOnce` ~2299). `costly`/`cost_of`/`estimate`
  (`implement/tests.rs` ~2709-2730) sit beside the cost suite's own priced reply
  (`cost/tests.rs` ~70). `.config/nextest.toml` puts every `implement::tests::*`,
  `driver::tests::*` and `root::tests::*` test in the one-at-a-time `function-build` group,
  pure string/feedback tests included.
- **arc-host.** `tests/dispatch.rs` `Fixture::run` (~87) compiles the package again on every
  call although `Fixture::new` compiled and registered it; `script_registered` (~116) exists
  only to avoid that. `tests/primitives.rs` `Fixture::script` (~56) recompiles
  `use-primitives`, which `with_exec` registered. `footprint_matches_the_measured_counts`
  (~1634) and `memory_and_table_counts_are_refused_recoverably` (~1594) compile packages
  again for each probe (`f.module(..)` per call, plus `min_count`/`min_tables`).
- **Fakes and readers.** arc-core: `context.rs` `TestEmbedder` ~389, `layer.rs`
  `CountingEmbedder` ~263, `registry.rs` `Counting` ~310 (+ `Failing` ~329, which
  `Counting` with zero successful calls covers); `outputs` helper twice (`context.rs` ~425,
  `layer.rs` ~278). arc-host: `dispatch.rs` `CountingEmbedder` ~37, `budgets.rs` `Counting`
  ~253, `invoke.rs` `SwitchEmbedder` ~88. arc-llm: `lines`/`kinds` JSONL readers and a
  `Fixed` clock in both `budget/tests.rs` (~17, ~75, ~86) and `client/tests.rs` (~8, ~85, ~96),
  beside the existing `lib.rs` `test_util`; gateway-response tests `client/tests.rs` ~912,
  ~2006, ~2084, ~2105 repeat the same server/ledger/assert setup per case.
- **arc-embed.** `gemma/tests.rs` checksum test (~226) proves accepted pins by asserting that
  the *next* stage fails (`"tokenizer.json is not JSON"`, via `load_err` ~50), although
  `gemma/load.rs` `read_model_dir` (~110) returns the verified bytes.
- **gsm8k `err` helpers.** `guests/gsm8k/{add,multiply,entry}.rs` and
  `crates/arc-cli/tests/data/{root,root_lm}.rs` each define `fn err(e: Error) -> String` and
  `.map_err(err)`; `From<Error> for String` exists in the guest SDK since quality/03.
  `arc-build`'s `driver/tests.rs` (~45-55, ~886), `implement/tests.rs` (~45-71) and
  `narration/tests.rs` (~136) patch or mirror those sources by exact string.

## Paper reference
n/a (test infrastructure; no production behaviour changes).

## Split (after spec review)
Spec review recommended splitting now; the lead agreed. Two PRs on this one spec:
- **05a** (PR #129, branch `quality/05-tests`): items 2, 5, 3, in that order (arc-build tests,
  gsm8k guests, `crates/arc-cli/tests/data/root*.rs`, `.config/nextest.toml`). Item 2 first so
  the shared constants and the exact-string patches are edited once (PLAN row: "needs the
  arc-build test fixtures changed first").
- **05b** (its own PR, branch `quality/05b-tests`, after 05a merges): items 1, 4, 6. Item 1
  needs item 5 merged (`root.rs` is part of the recorded requests). The manager is told before
  05b is implemented.
Items 7 and 8 apply to both PRs. Status: 05a merged (#129, `5a3c31c`); 05b PR #130.

## Acceptance criteria
1. **(05b) CLI replay fixtures are committed and written by the recorder.** The `arc build`
   replay tests read one committed fixture directory under `crates/arc-cli/tests/` instead of
   generating fixtures per test; no test in the e2e binary runs `build_cache` in process or
   constructs `Fixture`/`Recorded` or a fixture path by hand.
   - **Generator.** An ignored test in the `arc-cli` **library** tests
     (`crates/arc-cli/src/build/tests.rs`, `#[ignore = "regenerates committed fixtures: …"]`),
     which no gate selects (`gate live` runs ignored tests only in `e2e*` binaries). It runs the
     scripted one-function build through `arc_cli::build_env` exactly as the binary does, on the
     existing `script(source, primitive)` (so the one-function reply script exists once in
     arc-cli and the e2e copy goes), then hands the captured requests and scripted replies to a
     writer. Its doc comment gives the command to run it.
   - **Writer** (cheap, no guest build): sends each request through
     `arc_llm::replay::RecordingTransport` (offline inner transport, a non-empty test sentinel
     secret) into a fresh directory, fails if `take_record_errors()` is non-empty, refuses any
     fixture containing a machine-specific value (the workspace path, the temp dir, `HOME`,
     `CARGO_HOME`, and the absolute-path prefixes `/Users/`, `/home/`, `/private/`, `/tmp/`,
     `/var/`), and replaces the committed directory as a whole (no stale key survives).
   - Running the generator twice on an unchanged tree yields byte-identical files (a one-off PR
     proof: two runs, `diff -r`, output in the PR).
   - A request change (prompt, role default, guest source in a request) makes the replay tests
     fail with a replay miss until the fixtures are refreshed; the PR shows this once by hand (a
     one-character prompt edit, the failing output, reverted).
   - The committed fixtures replay on Linux too: `scripts/gate-linux <05b head> full` (Actions
     is down), its result line in the PR.
2. **(05a) arc-build has one crate-private test support module.** A `#[cfg(test)]` module holds
   every fixture more than one suite uses (guest sources and descriptions, the memoised build,
   seed analysis, builder/judge/env constructors, priced replies and cost helpers, one failing
   embedder replacing the three `FailOn` copies). `FailOnce` folds into it unless its behaviour
   does not fit, and then the PR says why. No suite imports from another suite's `tests`
   module. The memo lock and its boundary assertions keep their behaviour.
3. **(05a) Only tests that build or load a candidate are serialised.** In `.config/nextest.toml`
   the arc-build `function-build` override selects test **modules** whose tests build a guest
   component (directly, through the memo, or through `build_cache`); pure tests (feedback caps,
   escaped prefixes, reply bounds, cost arithmetic) live in modules the filter does not name, so
   a new pure test lands outside the group by default, and the filter lists no individual test
   names for membership. Every exact-name filter left in the file (`test(=…)`) names an existing
   test. Pure tests may sit in a child module of a suite's test module (sharing its private
   helpers) as long as the filter excludes that module by name. `store::tests` stays outside
   the group as today (its builds go through the memo under the raised watchdog; adding it would
   change scheduling, not duplication). The PR lists, from `cargo nextest list`, the arc-build tests in the group before and
   after (name diff), names each test that left it, and reports one cold-cache
   `scripts/gate test` run (fresh `target/`) after the change.
4. **(05b) Host tests reuse compiled guests.** In the arc-host dispatch and primitives fixtures
   (`crates/arc-host/src/tests/{dispatch,primitives}.rs`), running a package the fixture
   registered uses the registered module; `script_registered` is gone. The footprint tests
   compile each package once per test and vary limits on fresh stores. Tests that deliberately
   compile (hand-written WAT, build tests) are unchanged. Exception (05b triage):
   `memory_and_table_counts_are_refused_recoverably` compiles once per limit case, since each
   case needs its own executor (limits live in the engine's `HostConfig`, and a module from
   another engine is refused); sharing would need a production change. The PR gives
   `cargo nextest run -p arc-host -E 'test(/^tests::(dispatch|primitives)::/)'` wall time
   before and after on the same machine.
5. **(05a) gsm8k guests use `?` on SDK errors.** `guests/gsm8k/*.rs` and
   `crates/arc-cli/tests/data/root*.rs` have no `err` helper and propagate SDK errors with `?`
   (`From<Error> for String`). The arc-build tests that patch or mirror those sources are
   updated in the same change and still exercise what they did: each exact string a test
   replaces in a source occurs there exactly once, checked by the test itself, so a patch can no
   longer be a silent no-op. The sources still pass the source gate and narration check (the
   existing gsm8k e2e and arc-build tests that build them stay green).
6. **(05b) One copy of each shared fake and reader per crate.**
   - arc-core: one crate-private counting embedder (call and text counts, a settable number of
     successful calls left, which also covers `registry.rs`'s always-failing `Failing`) and one
     `outputs` helper serve the context, layer and registry tests; malformed-batch,
     lying-dimension and batch-limited fakes stay local to the tests that use them.
   - arc-host (`crates/arc-host/src/tests/`; beyond B6's wording, kept on purpose since it is
     the same duplication): one counting embedder replaces `dispatch.rs` `CountingEmbedder` and
     `budgets.rs` `Counting`; `invoke.rs` `SwitchEmbedder` joins it unless its fail/panic modes
     do not fit, and then the PR says why. `function.rs`'s `Counting` (a cell counter, not an
     embedder) is out of scope.
   - arc-llm: the JSONL `lines`/`kinds` readers and one fixed clock (`Fixed(Timestamp)`, the
     budget suite's shape; the client suite's unit clock becomes a value of it) live once in
     `test_util` (the client's path-qualified run ids and the budget tests' absent ledger
     directory stay explicit). The four gateway-response cases become one table-driven test
     whose rows are named `(status, body)` cases with the shared assertions (one send, zero
     sleeps, a reserve-only ledger, reservation left open); a failing row names its case.
   - arc-embed: the checksum-acceptance test calls `read_model_dir` directly with distinct
     contents (so distinct pinned digests) for the model, tokenizer and external-data files and
     asserts each comes back in its own field; it keeps the `.part`-ignored and uppercase-digest
     cases; one focused test keeps the tokenizer-error propagation.
   - Any fake kept separate in these crates is listed in the PR with its reason.
7. **(both) No assertion is lost.** Every test that is removed, merged or moved is listed in the
   PR with where its cases went (backed by a `cargo nextest list` name diff before/after); table
   rows keep each original case. `scripts/gate test` passes on the final head, and the PR states
   the gate's per-phase times before and after (same machine; note the load average).
8. **(both) Line counts.** The PR states before/after line counts for every touched file, split
   into production (required: no change, or a net reduction with no test-only switch) and test
   code (required: a net reduction, excluding committed fixture data). No compaction to hit a
   number (one statement per line, no merged helpers that obscure a case).
   **Amendment (05b triage):** the item 1 generator, writer and their tests are new test code the
   criterion did not budget for, and round 1 added robustness to them (escaped-value scan, atomic
   swap, drift guard, per-value tests). 05b's test code is therefore a net increase (the
   duplicated code is still gone); the lead flags it to the manager rather than compact.

## Bounds
none (no budget, limit or cap changes).

## Validation rules for model output
n/a (no model output is parsed; the recorded replies are the existing scripted ones).

## Tests to add first
This slice is a test refactor: most criteria are structural and are checked by review and by the
moved tests still passing. The tests that are new or newly binding:
- (05a) arc-build patch-target check (item 5): each exact string a test replaces in a gsm8k
  source is present exactly once; hand-made mutant: edit the source so the string is absent, and
  the test fails instead of silently testing the unpatched source.
- (05b) arc-cli writer (item 1), on a tiny synthetic request/reply set, no guest build: a record
  error fails it; a fixture containing the temp path or `/Users/` is refused (hand-made mutant:
  drop the check, and the test fails); stale files in the target directory are gone afterwards.
- (05b) arc-cli e2e (item 1): the four former `write_fixtures` callers pass against the committed
  directory; the PR shows the replay-miss failure after a one-character prompt edit.
- (05b) arc-llm gateway table (item 6): mutation-confirmed: break one shared assertion's subject
  (e.g. let the client retry a gateway error once) and the table fails naming the row.
- (05b) arc-embed `read_model_dir` (item 6): mutation-confirmed: swap two returned fields or
  accept a wrong digest, and the test fails.

## Platform-specific tests
none new; item 1 needs `scripts/gate-linux <05b head> full` (machine-independent fixtures). The
moved signal tests (`c1_a_second_signal_exits_at_once`,
`c1_the_first_signal_stops_the_build_and_exits_130`) keep their behaviour; they are unix tests
already run on macOS and are not Linux-specific.

## Out of scope
- Other guest fixtures with an `err` helper (`guests/caller-double`, `guests/callee-loads-caller`):
  not in the follow-up; they test the host, not the gsm8k cache.
- Sharing fakes **across** crates (a public test-support API or feature in `arc-embed`): it
  would add test-only surface to production crates (manager rule). Per-crate only.
- `FakeEmbedder::add_token` multiplicity (triage: low value, dropped).
- Changing the replay fixture format, `RecordingTransport`, or `arc-llm`'s committed fixtures.
- The PLAN follow-up on `opt_profile` URL-form package specs and the script-test phase budget
  (tooling slices).

## Alternatives considered
n/a (not a one-way door). Noted for the CLI fixtures: (a) keep in-process generation but route
it through `RecordingTransport` (Codex "llm" 5) still pays a guest build per test and regenerates
both sides of the replay, so a request change never fails; (b) committed fixtures (Codex "cross"
3, "cli" 1; triage call) chosen: one refresh step, and a request change fails loudly.

## Spec review
`docs/slices/quality/05-tests.md` at `ffd3f339f0855f20833113014afb51a6a48a468b`, `reviewer-spec`:
0 blocker, 2 major, 6 minor
(https://github.com/ofeksp/reasoning-cache/pull/129#issuecomment-7117127329). Changes: M1 the
generator's home (an ignored arc-cli library test through `arc_cli::build_env`) and a cheap
writer split from it, determinism as a one-off PR proof; M2 generic absolute-path prefixes and a
`gate-linux full` replay; minors: nextest membership by module, not names, plus one cold run;
binding wording for kept-separate fakes and the test-line reduction; host embedders recorded as
intentional; order 2, 5, then 1; paths and line drift; the arc-llm clock shape; distinct
digests in arc-embed. Split into 05a/05b as recommended (section "Split").
