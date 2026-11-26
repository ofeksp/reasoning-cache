# Slice 10: showcase (M5)

**Branch:** `m5/10-showcase` (10a; 10b and 10c get their own branches and PRs)
**Depends on:** 10a: none (08c's manifest v3 is on `main`). 10b: 08g (`arc serve`) merged.
10c: 10b merged and the user's go with the figure below.
**Classification:** code; paper semantics or money: 10a no, 10b no (observes serve), 10c money
(a paid run, recorded); prints model-written text from a signed store: yes (output escaping).
**Reviewers:** 10a: tests, rust, codex, security. 10b: tests, rust, codex, security. 10c: spec,
tests, codex, security.
**Size:** 10a about 250 production lines (a store read path of about 80 lines, the `show`
module about 150, a small `args.rs` addition), so a first build fits the ~300k context budget;
10b about 350; 10c about 150 plus fixtures.

**One-way door:** 10a no (a read-only view; no format change). 10b no. 10c no (fixtures only),
unless the per-function tests question below is answered with a manifest change, which is then
its own one-way-door slice.

## Goal
The user's words (2026-11-26): a live-lite-style run where they "see everything": the
generated code, all the steps executing, what happens when a similar but not identical question
is served from the cache (different parameters, different wording), the actual narration, and a
test case whose cache has multiple functions. Decision row: **D69** (one row, parts a–c, each
added by the sub-slice that implements it).

## Paper reference
Observes, without changing: §2.2.1 registration (the function registry and the entry points
`q(•1…•n)`, `q(o)` with their parameter descriptions), §2.2.1 Phase 5 (narration), §2.2.2
IS1–IS4 (10b's trace). The paper describes no inspection tool or demo; all of it is ours.

## Sub-slices
| | What | Size | Files | When |
|---|---|---|---|---|
| 10a | `arc show --store DIR` | ~250 | `crates/arc-cli/src/{show,args,lib}.rs`, `crates/arc-cli/tests/*show*`, a read path in `crates/arc-build/src/store.rs` (manager's OK needed, see A2) | now |
| 10b | `arc serve --trace LEVEL`, seed choice, demo script, report generation | ~350 | `crates/arc-cli/src/{serve,trace}.rs` (after 08g), serve spans in `crates/arc-serve`, `scripts/showcase`, `demo/showcase/*` | after 08g |
| 10c | the recorded live run; `e2e_mvp` on its fixtures | ~150 + fixtures | `crates/arc-cli/tests/e2e_mvp.rs`, `crates/arc-cli/tests/fixtures/mvp/*` | after 10b and the user's go |

## 10a: `arc show`

### Acceptance criteria
- [ ] **A1** `arc show --store DIR` (and `arc show --help`) prints the cache in `DIR`: for each
  function, in registration order: its description, its signature (inputs and outputs, in
  order), its component digest, its full source, and its narration call sites (the line number
  and text of each source line that calls `narrate` as D38 c counts it; the implementer may use
  the narration check's own parser or a documented textual rule, but a commented-out or
  string-literal `narrate(` must not be listed as a call site if D38 c would not count it).
  For each entry point, in registration order: its template and query keys, its root
  function, each parameter (slot, description, format example, valid range, and the contract:
  kind, shape, min, max), the conditions, `other_conditions`, the answer contract,
  `answer_output`, and the tested value tuples (labelled "tests" for the entry). Then the
  provenance: each role's model and fallbacks, the embedder profile and dimension, and whether
  primitives were used. Exit 0.
- [ ] **A2** The store is read through the trust rules of D45 unchanged: the directory checks
  (owner, mode, no symlink), the manifest cap, the MAC verified with the user's store key
  **before** anything is parsed, format and version (v3 only; another version is refused with
  "rebuild the cache"), the strict schema and the provenance checks. A manifest that
  `CacheStore::load` would refuse for its contents (duplicates, component names, digests, a
  source the gate or narration check refuses, an entry that fails the entry checks) is refused
  by `show` too, with the same `StoreError` text, escaped. `show` never compiles, instantiates
  or embeds anything and needs no embedder, toolchain, container or client; it does not read
  the component files. It does not require the caller's embedder identity: it prints the one
  recorded. **Mechanism needs the manager's OK** (`store.rs` is 09a's file): the preferred form
  is a read-only `CacheStore` method that shares `load`'s checks up to (not including) the
  component reads and compile, returning a read-only view; the fallback, if the manager refuses
  a store change, is `CacheStore::load` with the CLI's embedder setup (`--embedder`,
  `--replay` as in `arc build`), which compiles every component and needs the matching
  embedder.
- [ ] **A3** Every string that came from the store (descriptions, sources, keys, parameter
  texts, `valid_range`, format examples, tested values, model ids, the profile) is printed with
  D46 g's character rule (`arc_llm::escape`, as `display_safe` applies it): control and format
  characters and the backslash escaped. Multi-line text (a source) keeps its line breaks: each
  line is escaped separately and printed on its own output line, with a fixed indent, so no
  model-written byte can start an output line that looks like a label. Fields are **not** cut at
  `display_safe`'s 256 bytes (the user wants to see everything); the bound is A6's. A JSON value
  (a tested tuple, a bound) is printed as compact JSON and escaped the same way.
- [ ] **A4** Errors: a missing or unreadable store, a bad MAC, an unsupported version, a
  malformed manifest each exit 1 with one `arc show: …` line on stderr naming the problem
  (paths and any echoed text escaped), and print nothing on stdout. Usage errors exit 2 like the
  other subcommands (`--store` missing, given twice, an unknown flag). A closed stdout is
  ignored as for `arc build`.
- [ ] **A5** The `show` subcommand is added to the clap command and the top-level usage with a
  change in `args.rs` and `lib.rs` small enough to merge with 08g's `arc serve` addition (one
  new `Command` variant, one subcommand builder, no reshuffling of the existing ones).
- [ ] **A6** The output format is documented in `arc show --help` and in D69 (a): the label of
  each line, the indent rule, the order. It is stable enough for 10b's demo script and report
  generator to read.

### Bounds
- Output size: no field is cut; the total is bounded by the manifest cap (D45 h, 16 MiB by
  default) times the escape expansion (at most 10 bytes per input byte, `\u{10ffff}`), and each
  source by the narration check's `max_narration_source_bytes` (a longer one is refused as at
  load). Output is written as it is produced (streamed or per function), not built as one string
  for the whole store; tested by a source at `max_narration_source_bytes` printing in full and
  one byte over being refused (A2).
- Reading: one manifest read capped as `load` caps it; no component is read.

### Validation rules for model output
The store's contents are model-written but already accepted by the build and signed; `show`
re-applies `load`'s content checks (A2) and adds none. Its only rule is A3's escaping.

### Tests to add first
All on stores written by the test itself (`CacheStore::save` with a temp key, or `arc build
--replay` on the committed fixtures into a temp dir); no network, no model weights.
- `show` on a store with at least two functions and one entry point prints every A1 item, in
  order, with the exact lines (a golden-output test on a fixed store).
- A3: a description, source line, parameter text and tested text value holding a newline, a
  C1 control, a bidi override, a zero-width character and a backslash each come out escaped,
  and a source line that reads like a label (`entry template: …`) stays indented under its
  function.
- A1 narration: a source with `narrate` in a comment, in a string literal and as a real call
  lists only the real call (or the D38 c sites).
- A2: a store with a flipped manifest byte (MAC), a v2 header, a store owned by another mode
  (group-writable) and a symlinked store dir each exit 1 with nothing on stdout; a store whose
  component file is missing still shows (no component read) if the preferred mechanism lands.
- A4/A5: usage errors exit 2; `arc show --help` exits 0.
- Mutation-confirmed per the template: the escaping, the order and the MAC-before-parse path.

### Platform-specific tests
None (directory and mode checks are `load`'s, already tested on both platforms).

### Out of scope (10a)
- Per-function tests: the manifest (v3) does not store Phase 5's `test_inputs` or J's cases,
  only each entry's tested tuples. Showing per-function tests needs a manifest change
  (a one-way door, `store.rs`), escalated to the manager as an open question with options:
  (1) entry-level tests only for the showcase; (2) a manifest v4 slice that stores each
  accepted function's test inputs and outputs (rebuild every cache); (3) `arc build` prints the
  accepted test cases to stdout at build time (no format change; visible only in the build's
  output, which 10b's demo script captures into the report).
- Running anything (that is `arc serve`, 08g/10b).

## 10b: `arc serve --trace`, seed, demo script, report

Spec details are written when 08g's `arc serve` is on `main` (its output lines, G2, are the
base). Intended scope, to be refined then:
- **B1** `arc serve --trace LEVEL` (and `ARC_TRACE`) with D66's subscriber: spans for IS1
  match (top scores, count), T extraction, the D3/D4 checks, the cache run or the equivalence
  call, and the S fallback, each with its outcome and duration. Fields follow D66's rule (ids,
  counts, durations, fixed names; never question text, values or replies); content the user wants
  to see (values, answer, narration) is in `arc serve`'s stdout lines (08g G2), escaped.
- **B2** A seed with several sub-steps: a GSM8K-style problem whose plan has at least three
  functions, with its transcript and golden answer committed under `demo/showcase/`. The
  criterion "the build summary shows ≥ 3 functions" can only be checked on a real build (10c);
  if the recorded build has fewer, 10c reports it and the seed is changed (another paid run, so
  again the user's go).
- **B3** `scripts/showcase [--replay DIR]`: build (replay by default; never live from the
  script unless the user runs it with the 10c command), `arc show`, then `arc serve` on six
  committed variants: the same question, new numbers, reworded, both, a near miss and an
  unrelated question, with `--trace info`. It writes a transcript of every command and its
  output.
- **B4** A report generator (in the script) that turns that transcript into one self-contained
  HTML page (code blocks, every model-written string HTML-escaped as well as A3-escaped). The
  manager publishes it.

## 10c: the recorded live run

- **C1** One command for the user, in the style of `docs/handoffs/M5-06-q6-spike.md`: clean
  checkout at `origin/main`, build before the key is set, key from `.env` only, `ARC_LIVE=1`
  and a hard cap; it runs B3's script live once, recording replay fixtures (LLM replies and
  embeddings) for the build and the six serves.
- **C2** The fixtures are committed and `e2e_mvp` replays them: the build's summary (≥ 3
  functions), `arc show`'s output, and each variant's outcome (hits for same, new numbers,
  reworded, both; fallbacks for the near miss and the unrelated question, or whatever the run
  recorded, with the difference explained in the PR).
- **C3** The **worst-case cost** is computed before the user is asked, as the Q6 spike handoff
  did: every reply at full `max_tokens`, every carried artifact at its cap, the guard's own
  `max_cost`, summed over the most calls the configured caps allow (S once; B Phases 1–4; Phase
  5 up to `max_functions` × `max_function_iterations` B calls and J committees, within
  `max_builder_calls`/`max_judge_calls`; root validation's T rounds; six serves each within the
  per-serve cap), printed by a test, and capped by D43's `max_build_cost` and the guard. The
  manager asks the user with that figure and the expected cost; **neither the lead nor any
  subagent runs it** (D64 covers `scripts/live-lite` only).

## Alternatives considered
n/a (not a one-way door). 10a A2's two mechanisms are recorded above; the choice is the
manager's because the preferred one touches `store.rs`.

## Spec review
(to be filled after the `reviewer-spec` run)
