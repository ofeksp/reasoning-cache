# Slice 10: showcase (M5)

**Branch:** `m5/10-showcase` (10a; 10b and 10c get their own branches and PRs)
**Depends on:** 10a: none (08c's manifest v3 is on `main`). 10b: 08g (`arc serve`) merged.
10c: 10b merged and the user's go with the figure below.
**Classification:** code; paper semantics or money: 10a no, 10b no (observes serve), 10c money
(a paid run, recorded); prints model-written text from a signed store: yes (output escaping).
**Reviewers:** 10a: tests, rust, codex, security. 10b: tests, rust, codex, security. 10c: spec,
tests, codex, security.
**Size:** 10a about 300 production lines (a store read path of about 80 lines, a narration
call-site listing of about 50, the `show` module about 150, a small `args.rs` addition), so a first build fits the ~300k context budget;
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
| 10a | `arc show --store DIR` | ~300 | `crates/arc-cli/src/{show,args,lib}.rs`, `crates/arc-cli/tests/*show*`, a call-site listing in `crates/arc-build/src/narration.rs`, a read path in `crates/arc-build/src/store.rs` (manager's OK needed, see A2), D69 (a) in `docs/ARCHITECTURE.md` | now |
| 10b | `arc serve --trace LEVEL`, seed choice, demo script, report generation | ~350 | `crates/arc-cli/src/{serve,trace}.rs` (after 08g), serve spans in `crates/arc-serve`, `scripts/showcase`, `demo/showcase/*` | after 08g |
| 10c | the recorded live run; `e2e_mvp` on its fixtures | ~150 + fixtures | `crates/arc-cli/tests/e2e_mvp.rs`, `crates/arc-cli/tests/fixtures/mvp/*` | after 10b and the user's go |

## 10a: `arc show`

### Acceptance criteria
- [ ] **A1** `arc show --store DIR` (and `arc show --help`) prints the cache in `DIR`: for each
  function, in registration order: its description, its signature (inputs and outputs, in
  order), its component digest as the manifest records it (labelled so: `show` does not read
  the component), its full source, and its narration call sites (the line number
  and text of each source line holding a call site D38 c counts: reachable from `run`, not
  `narrate("")`, `narrate` bound as D38 c requires). The listing comes from the narration
  check's own parser (a new read-only function in `narration.rs` returning the counted sites
  with their 1-based lines; `check`'s pass/fail rule unchanged), never from a textual match, so
  the listed sites are exactly the ones the check counted.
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
  by `show` too, with the same `StoreError` text, escaped (where `load` refuses the same bytes
  earlier for a check `show` skips, such as the embedder identity, `show` gives the shared
  check's error). The checks use the configuration
  `arc build` and `arc serve` use (`BuilderConfig::default()` and the default `SourceGate`, as
  the CLI builds them; the CLI has no config override, so every CLI-built store was built
  under it). The read path shares `load`'s check functions rather than copying them, and a test
  shows that a manifest `load` refuses for its contents is refused by the read path with the
  same error, and one it accepts is shown. `show` never compiles, instantiates
  or embeds anything and needs no embedder, toolchain, container or client; it does not read
  the component files. It does not require the caller's embedder identity: it prints the one
  recorded. The key is `StoreKey::user()`, which creates the user's key if none exists (as every
  store user does, D45 c); a store then fails the MAC. `ARC_*`/`ANTHROPIC_*` environment checks
  apply as for `arc build` (`Env::check`).
  **Mechanism (manager, 2026-11-26: approved):** a read-only `CacheStore` method in
  `store.rs`, additive, that shares `load`'s checks up to (not including) the component reads
  and compile and returns a read-only view. **Skipped, and why that is safe for printing:**
  reading the component files, their size cap and SHA-256 digest check, compiling them, the
  embedder-identity match and re-embedding. Those checks protect *running* a component and
  *matching* against the keys; `show` does neither. Everything it prints comes from the
  manifest body, whose integrity the MAC already proves (D45 c) and whose contents pass the same
  schema, provenance, source and entry checks as at load. A component missing or tampered with
  on disk is therefore not reported by `show` (it labels the digest as the recorded one, A1);
  `load` still refuses it before any serve.
- [ ] **A3** Every string that came from the store (descriptions, sources, keys, parameter
  texts, `valid_range`, format examples, tested values, model ids, the profile) is printed with
  D46 g's character rule (`arc_llm::escape`, as `display_safe` applies it): control and format
  characters and the backslash escaped. Multi-line text (a source) keeps its line breaks: it is split
  on `\n` only (so line numbers match A1's sites; a `\r` stays and is escaped), each
  line is escaped separately and printed on its own output line, with a fixed indent, so no
  model-written byte can start an output line that looks like a label. Fields are **not** cut at
  `display_safe`'s 256 bytes (the user wants to see everything); the bound is A6's. A JSON value
  (a tested tuple, a bound) is printed as compact JSON and escaped the same way.
- [ ] **A4** Errors: a missing or unreadable store, a bad MAC, an unsupported version, a
  malformed manifest each exit 1 with one `arc show: …` line on stderr naming the problem
  (paths and any echoed text escaped), and print nothing on stdout: every check (including the
  narration site listing) runs before the first output line, so no failure can occur midway
  through the output. Usage errors exit 2 like the
  other subcommands (`--store` missing, given twice, an unknown flag). A closed stdout is
  ignored as for `arc build`.
- [ ] **A5** The `show` subcommand is added to the clap command and the top-level usage with a
  change in `args.rs` and `lib.rs` small enough to merge with 08g's `arc serve` addition (one
  new `Command` variant, one subcommand builder, no reshuffling of the existing ones).
- [ ] **A6** The output format is documented in `arc show --help` and in D69 (a): the label of
  each line, the indent rule, the order. It is stable enough for 10b's demo script and report
  generator to read.

### Bounds
- Output size: no field is cut; the total is linear in the manifest cap (D45 h, 16 MiB by
  default): the escape expansion (at most 6 bytes per input byte) plus the fixed line prefixes
  (line numbers, indent) and the second printing of narration site lines; D69 (a) states the
  exact bound (under about 52 times the cap; corrected in round-1 review, Codex), and each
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
  only each entry's tested tuples. Manager's decision (2026-11-26, option 3 of three; manifest
  v4 stays out): 10a shows the entry-level tested tuples only and `arc show --help` says so;
  `arc build` emitting each accepted function's test cases is 10b (B5).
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
  The seed writes every number in shortest form (`2.5`, not `2.50`; `1000`, not `1,000`) and has
  scalar values only: Phase 3 refuses a template whose rendering with the seed values does not
  give back the query exactly (D68 d, M5/09c).
- **B3** `scripts/showcase [--replay DIR]`: build (replay by default; never live from the
  script unless the user runs it with the 10c command), `arc show`, then `arc serve` on six
  committed variants: the same question, new numbers, reworded, both, a near miss and an
  unrelated question, with `--trace info`. It writes a transcript of every command and its
  output.
- **B5** `arc build` emits each accepted function's test cases (inputs and the outputs J
  accepted), escaped (manager, 2026-11-26, option 3). D66 keeps model content out of tracing
  fields, so 10b's spec decides the channel: labelled stdout lines behind a flag or level, or a
  D66 amendment escalated with options; the demo script captures them into the report.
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
`reviewer-spec` on `docs/slices/M5/10-showcase.md` at `f8f4e3e4f182fc416ec1c0a700cccb1f5466d60e`:
0 blockers, 2 major, 7 minor
(https://github.com/ofeksp/reasoning-cache/pull/222#issuecomment-7203356161). Changed: narration
sites come from the check's parser via a new `narration.rs` function (M1; Files and Size
updated); the re-check configuration is the CLI's defaults and the read path shares `load`'s
checks with a parity test (M2, minor 2); key creation by `StoreKey::user()` documented and
accepted (minor 1); escape bound 6 (minor 3); all checks before the first output line (minor 4);
split on `\n` only (minor 5); digest labelled as recorded (minor 6); D69/ARCHITECTURE in Files,
`Env::check` applies (minor 7). No second round (Slice cycle step 2).
