# Slice 05: test infrastructure (quality)

**Branch:** `quality/05-tests` **Depends on:** quality/01-04, 06-08 (merged; base `92c1af6`)
**Classification:** code (tests, test fixtures, `.config/nextest.toml`); paper semantics or
money: no (no production behaviour changes); sandbox, generated code, network, secrets, money
or `unsafe`: no. The committed replay fixtures are written by `RecordingTransport`, whose secret
refusal stays in force (a test sentinel secret), and the gate's secret scan covers them.
**Reviewers:** tests, rust, codex (round 1). Spec review: `reviewer-spec` on this file.
**Size:** about 0 production lines (no production code is expected to change; if one must, it is
a net reduction and adds no test-only switch). Test code: roughly 600-900 lines moved, a net
reduction of roughly 250-400 test lines, plus one committed fixture directory (data). If the
diff grows well past that, the implementer stops and tells the lead, who splits into 05a
(items 1, 2, 5) and 05b (items 3, 4, 6).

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

Lead confirmation against the code at `92c1af6` (all hold unless noted):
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

## Acceptance criteria
1. **CLI replay fixtures are committed and written by the recorder.** The `arc build` replay
   tests read one committed fixture directory under `crates/arc-cli/tests/` instead of
   generating fixtures per test; no test in the e2e binary runs `build_cache` in process or
   constructs `Fixture`/`Recorded` or a fixture path by hand. The committed files are produced
   by a generator that sends the scripted one-function build's requests through
   `arc_llm::replay::RecordingTransport` (inner transport offline, a non-empty test sentinel
   secret) and fails if `take_record_errors()` is non-empty. The generator:
   - reuses one scripted build (the script in `crates/arc-cli/src/build/tests.rs` or a single
     shared copy), so the one-function reply script exists once in arc-cli;
   - is run by hand (documented command in its doc comment), never by `scripts/gate test`,
     `full` or `live`: so it is **not** an ignored test inside an `e2e*` binary (`gate live`
     runs every ignored test there);
   - replaces the whole directory, so a refresh leaves no stale key, and running it twice on
     an unchanged tree yields byte-identical files;
   - refuses to write fixtures containing a machine-specific value (the workspace path, the
     temp dir, `HOME`), so the committed set replays on any machine.
   A request change (prompt, role default, guest source in a request) then makes the replay
   tests fail with a replay miss until the fixtures are refreshed; the PR shows this once by
   hand (a one-character prompt edit, the failing output, reverted).
2. **arc-build has one crate-private test support module.** A `#[cfg(test)]` module (e.g.
   `test_support`) holds the fixtures more than one suite uses (guest sources and
   descriptions, the memoised build, seed analysis, builder/judge/env constructors, priced
   replies and cost helpers, one failing embedder that covers `FailOn` and, if it fits,
   `FailOnce`). No suite imports from another suite's `tests` module. The memo lock and its
   boundary assertions keep their behaviour.
3. **Only tests that build or load a candidate are serialised.** In `.config/nextest.toml`,
   the arc-build `function-build` override matches the tests that build a guest component
   (directly, through the memo, or through `build_cache`) and no pure test (feedback caps,
   escaped prefixes, reply bounds, cost arithmetic). Every exact-name filter in the file
   (`test(=…)`) still names an existing test. The PR lists, from `cargo nextest list`, the
   arc-build tests in the group before and after, and names each test that left it.
4. **Host tests reuse compiled guests.** In the arc-host dispatch and primitives fixtures,
   running a package the fixture registered uses the registered module; `script_registered`
   is gone. The footprint tests compile each package once per test and vary limits on fresh
   stores. Tests that deliberately compile (hand-written WAT, build tests) are unchanged. The
   PR gives `cargo nextest run -p arc-host -E 'test(/^tests::(dispatch|primitives)::/)'` wall
   time before and after on the same machine.
5. **gsm8k guests use `?` on SDK errors.** `guests/gsm8k/*.rs` and
   `crates/arc-cli/tests/data/root*.rs` have no `err` helper and propagate SDK errors with `?`
   (`From<Error> for String`); the arc-build tests that patch or mirror those sources are
   updated in the same change and still exercise what they did (each string they replace
   still occurs exactly once in its source; a test asserts or `expect`s that). The sources
   still pass the source gate and narration check (the existing e2e/gsm8k and arc-build tests
   that build them stay green). This lands **before** the item 1 fixtures are generated, since
   `root.rs` is part of the recorded requests.
6. **One copy of each shared fake and reader per crate.**
   - arc-core: one crate-private counting embedder (call and text counts, a settable number of
     successful calls left) and one `outputs` helper serve the context, layer and registry
     tests; malformed-batch / lying-dimension fakes stay local to the tests that use them.
   - arc-host: the counting/switchable embedders in `dispatch.rs`, `budgets.rs` and
     `invoke.rs` become one in `tests/` where their behaviour overlaps (the implementer says in
     the PR which stayed separate and why).
   - arc-llm: the JSONL `lines`/`kinds` readers and the fixed clock live once in `test_util`
     (the client's path-qualified run ids and the budget tests' absent ledger directory stay
     explicit); the four gateway-response cases become one table-driven test whose rows are
     named `(status, body)` cases with the shared assertions (one send, zero sleeps, a
     reserve-only ledger, reservation left open), and a failing row names its case.
   - arc-build: covered by item 2.
   - arc-embed: the checksum-acceptance test calls `read_model_dir` directly and asserts that
     the model, tokenizer and external-data bytes (distinct per file) come back in the right
     fields; one focused test keeps the tokenizer-error propagation.
7. **No assertion is lost.** Every test that is removed, merged or moved is listed in the PR
   with where its cases went; table rows keep each original case. `scripts/gate test` passes
   on the final head, and the PR states the gate's per-phase times before and after (same
   machine; note the load average).
8. **Line counts.** The PR states before/after line counts for every touched file, split into
   production (expected: no change) and test code (expected: net reduction excluding the
   committed fixture data). No compaction to hit a number (one statement per line, no merged
   helpers that obscure a case).

## Bounds
none (no budget, limit or cap changes).

## Validation rules for model output
n/a (no model output is parsed; the recorded replies are the existing scripted ones).

## Tests to add first
This slice is a test refactor: most criteria are structural and are checked by review and by the
moved tests still passing. The tests that are new or newly binding:
- arc-cli generator (item 1): running it into a temp dir twice gives identical bytes; it errors
  on a record error and on a machine-specific value (a hand-made mutant: drop the check, a
  fixture with the temp path must then be written, and the test must fail).
- arc-cli e2e (item 1): the four former `write_fixtures` callers pass against the committed
  directory; the PR shows the replay-miss failure after a one-character prompt edit.
- arc-llm gateway table (item 6): mutation-confirmed: break one shared assertion's subject
  (e.g. let the client retry a gateway error once) and the table fails naming the row.
- arc-embed `read_model_dir` (item 6): mutation-confirmed: swap two returned fields or accept a
  wrong digest, and the test fails.
- arc-build patch-target check (item 5): each exact string a test replaces in a gsm8k source is
  present exactly once (fails if a source edit makes the patch a silent no-op).

## Platform-specific tests
none new. The moved signal tests (`c1_a_second_signal_exits_at_once`,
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
<to fill: path, SHA, reviewer-spec outcome and changes>
