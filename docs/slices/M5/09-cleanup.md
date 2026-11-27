# Slice 09: M5 cleanup (M5)

Due because `docs/PLAN.md`, Follow-ups, is far past six rows (`docs/ORCHESTRATION.md`, Manager).
Three sub-slices, each its own PR, so each first build fits the context budget (09c was added
after 09a, from #223's Codex spec review B1/B2, manager 2026-11-26):

| Sub-slice | Branch | Area | Size |
|---|---|---|---|
| 09a | `m5/09a-build-cleanup` | `arc-build` (phases, validate, driver) | about 150–250 production lines |
| 09b | `m5/09b-tooling-cleanup` | `scripts/`, `.github/workflows/`, `docs/ORCHESTRATION.md` | about 100–250 script lines |
| 09c | `m5/09c-seed-render` | `arc-build` (`validate`, a moved renderer), `arc-serve` (`render`, `check`) | about 200–300 production lines |

**Depends on:** none (09a and 09b are independent; 08e2 runs in parallel in other files)
**Decision:** D68 (09a, criterion A2), a new row rather than an edit of D67's row, which 08e2 edits

Each PR deletes from `docs/PLAN.md`, Follow-ups, exactly the rows it closes (named per criterion
below) and no other rows; 09b also deletes the row "Switch `arc`'s argument parser from lexopt to
clap" (done by 08a, #198).

## Out of scope (other work owns these files)
- `crates/arc-serve/**`, `crates/arc-build/src/{test_support,cost,implement,error}.rs` (08e2,
  PR #217), and `arc-host` (all of it). A fix that needs one of them is deferred with a reason.
- **Deferred, not done here:** "Size cuts skipped in 02b" (`build_function*` test-only, merge
  `run_group`/`run_group_with`): both live in `arc-host` (`crates/arc-host/src/lib.rs`,
  `function_build.rs`, `guest_build.rs`; the row's `arc-build/src/lib.rs` and `toolchain.rs` are
  stale names), which this slice may not touch. The row stays unchanged; the lead proposes to the
  manager to retarget it to the next `arc-host` slice.
- The `.claude/settings.json` part of the "tooling/05 follow-ups" row (unquoted hook commands, the
  `context-budget --hook` python start in the main session): the user's file. 09b reduces that
  row's text to those two items (it closes only the `manager-status` part).
- The primitive-refusal and `SourceAnswer.cost` rows (they stay as they are; their target is the
  manager's call), proptest adoption.

---

## 09a: `arc-build` cleanup

**Classification:** code; paper semantics: no (validation and failure handling around §2.2.1
Phases 3–4 and the save); sandbox, generated code, network, secrets, money or `unsafe`: **secrets
yes** (A2 changes how a secret found in built text is handled)
**Reviewers:** tests, rust, security, codex
**Size:** about 150–250 production lines in `phases.rs`, `validate.rs`, `driver.rs` (and
`store.rs` or `library.rs` if A2 needs a hook there; never `error.rs`, see A2); well under 400, three files the implementer reads in
parts, so a first build fits ~300k.
**One-way door:** no (no on-disk format change: the manifest v3 schema is unchanged)

### Goal
Close three `arc-build` follow-ups: a Phase 3 reply accepted at the byte cap that Phase 4 then
refuses; a secret in built text that loses the whole paid build at the save; and a Phase 3
template whose slot is glued to a word.

### Paper reference
§2.2.1 Phase 3 (parameter recognition: the template and its slots) and Phase 4 (planning);
registration of the root's entry points. The size cap, the secret scan and the glued-slot rule are
this project's policy (D37, D57, D67 a/b), not the paper's.

### Acceptance criteria
**A1 An artifact a phase accepts passes every later phase's input checks** (row "Phase 3 reply
accepted at the byte cap can be refused by Phase 4").
- [ ] An artifact that a Phase 1–4 call returns as accepted (isolation, decomposition, parameters;
  the plan feeds Phase 5, whose input checks count too) is never refused by a later phase's input check for size (`InputTooLarge`), whatever form
  B wrote its numbers in. In particular a Phase 3 parameters reply that is at most
  `max_reply_bytes` as B sent it but longer once the host serialises it (`1e3` becomes `1000.0`,
  `1E2` becomes `100.0`) either is re-asked in Phase 3 (a problem naming the size as the host sends
  it on, so B can shorten it) or is accepted and then also passes Phase 4's check: the implementer
  picks which, and the PR says which.
- [ ] A reply that is within the cap in both forms behaves exactly as today (no new re-ask, same
  request bytes downstream).

**A2 A secret in built text fails only what holds it, not the whole build at the save** (row "A
secret found by the manifest scan at save time fails the whole build"). Recorded as **D68**.
- [ ] A Stage 2 tested tuple (T's values) that the save's secret check (`arc_llm::has_secret_marker`
  or either build client's `may_contain_secret`) would flag is dropped from the entry's `tested`
  list before the save; the rest of the cache (the entry, Stage 1's seed tuple and the other
  tuples) is saved and the build succeeds. The drop is visible in the build outcome or summary
  (a count, never the text) and logged at `warn` without the value.
- [ ] A secret in any text B wrote that the manifest would carry (a function's source or
  description, the template, parameter descriptions, `valid_range`, `format_example`, Phase 3's
  contracts, the seed tuple) fails **that attempt**, like a failed root validation: the next
  attempt starts while `build_attempts` remain (D52 h), and only when none remain does the build
  fail, with an error that names which artifact and never echoes it. That error is a variant of
  `driver.rs`'s `BuildError` or an existing error reused (`crates/arc-build/src/error.rs` is owned
  by 08e2 and stays untouched; if the implementer finds it unavoidable, it stops and tells the
  lead). It is found before the save
  starts (the save is never where a build first learns of it).
- [ ] The save's whole-manifest scan stays as the backstop: a manifest that still holds a secret
  is refused and nothing is written, as today (D67 b).
- [ ] No secret text reaches an error message, a log line, the summary or a re-ask.

**A3 Phase 3 refuses a slot glued to a word** (row "Phase 3 should refuse a template slot glued to
letters").
- [ ] A Phase 3 template in which a slot `{{k}}` (as `validate::slot_number` reads it) is directly
  preceded or followed by a word character (Unicode alphanumeric or `_`, the characters
  `arc-serve`'s value accounting keeps inside one token), or by another slot, directly or joined by a single `.` or `,` (`{{1}}{{2}}`, `{{1}}.{{2}}`, `{{1}},{{2}}`: one numeral once rendered), or joined to a digit by a single `.` or `,` (`{{1}}.5`, `0.{{1}}`, `3,{{1}}`), gets a
  Phase 3 problem naming the slot and is re-asked like D37's other template problems; the
  problem counts toward the template's capped problems (D57 e).
- [ ] Slots next to spaces, punctuation or symbols are accepted as today: `{{1}} kg`,
  `${{1}}`, `{{1}}%`, `({{1}})`, `{{1}}.`, `{{1}},`, a slot at the start or end of the template.
- [ ] Root validation's input check (which re-runs Phase 3's rules) applies the same rule. The
  loader's re-check of saved entries does **not** gain it: a saved cache with such a template
  still loads (it never serves; `arc-serve` pins that safe miss), so no existing cache is
  invalidated. Any fixture or replay recording the rule would now refuse at build time is listed
  in the PR (none expected; if one exists, stop and tell the lead before changing it).

### Bounds
- A2's per-tuple scan: bounded by the tested-tuple cap (`1 + MAX_EXTRACTION_ROUND_TRIPS`) and the
  existing value caps; the per-attempt scan of B-written text by the existing artifact and source
  caps. No new limit; no new unbounded loop.

### Validation rules for model output
- A3: the glued-slot rule on Phase 3's `template` (above): a re-ask problem naming the slot
  number, capped with the template's other problems.
- A1: a parameters reply whose host serialisation exceeds `max_reply_bytes` (if the implementer
  takes the re-ask option): a re-ask problem naming both sizes, never the text.
- A2: a secret in B-written text: an attempt failure naming the artifact kind (and the function
  description or slot number where one applies), never the text; a secret in a Stage 2 tuple:
  dropped, counted.

### Tests to add first
Mutation-confirmed (each fails with the guarded code reverted or broken; the PR shows how).
- `phases::tests` (or `validate::tests`): a Phase 3 reply exactly at `max_reply_bytes` whose numbers
  are written `1e3` is either re-asked in Phase 3 or accepted and then passes `plan`'s input
  check, end to end with a scripted fake; the same for every other Phase 1–4 artifact that can
  carry B-written JSON numbers (the PR lists which artifacts can and which cannot, and why).
- `validate::tests`: glued slots refused (`{{1}}kg`, `x{{1}}`, `{{1}}_`, `{{1}}{{2}}`, `{{1}}.{{2}}`, `{{1}},{{2}}`,
  `{{1}}.5`, `0.{{1}}`, a non-ASCII letter `{{1}}é`), accepted neighbours (the list in A3, plus
  `{{1}}-{{2}}`), and the problem counted in the cap.
- `driver::tests`: a scripted build whose Stage 2 T reply carries a marker (`sk-ant-…`) saves the
  cache without that tuple and reports one drop; a build whose function source carries a marker
  fails that attempt and succeeds on the next (scripted second attempt), and with
  `build_attempts = 1` fails before the save with no manifest written; neither error nor log holds
  the marker.
- A regression test that a secret reaching the save (by a test-only path) is still refused with
  nothing written.

### Platform-specific tests
none

### Alternatives considered
n/a

---

## 09b: tooling cleanup

**Classification:** code (scripts, workflows, rules doc); paper semantics: no; sandbox, generated
code, network, secrets, money or `unsafe`: no
**Reviewers:** tests, rust (as the script-quality reviewer), codex
**Size:** about 100–250 script lines, mostly in `scripts/tests/git-env-isolation.test.sh`,
`scripts/clean-targets`, `scripts/manager-status`, two workflows; fits ~300k.
**One-way door:** no

### Goal
Bring the gate's script-test phase within its budget, make the security audit use the pinned
cargo-deny, list freed worktrees as stale, stop `docs.yml` from spending Actions minutes on PRs,
and show live subagent context in `scripts/manager-status`.

### Acceptance criteria
**B1 Script-test phase within 150 s** (row "Script-test phase runs 190–244 s").
- [ ] The script-test phase of `scripts/gate test` takes at most 150 s on this machine. The PR
  states before and after per-phase times (the median of two runs each, on an otherwise idle
  machine or with the other gate slot's holder named), and what made the difference.
- [ ] `git-env-isolation.test.sh` keeps its guarantee, and the two built-in leaky controls are
  still caught. Preferred: every script test is still rerun under the hostile environment, made
  cheaper (for example a lighter mode of the heavy tests, or less repeated setup). If a test is no
  longer rerun, the default stays "rerun": a test is skipped only when it is named in an exemption
  list kept in the isolation test, each entry with a one-line reason, and a check (run by the
  isolation test itself) fails when an exempted test's text mentions `git`, `cargo`, `gate`, a
  path under `scripts/` other than its own fixtures, or any variable the hostile environment sets.
  A new script test is therefore rerun unless someone exempts it and it passes that check.
- [ ] If 150 s is not reachable without weakening the guarantee, the PR says so with the numbers
  and the row stays with them (a finding, not a failure of the slice).

**B2 `audit.yml` uses the pinned cargo-deny** (row "`audit.yml`'s cargo-deny-action …", first part).
- [ ] The daily advisories check runs the cargo-deny version that `ci.yml` pins
  (`cargo-deny@<version>`), and a script test fails when `audit.yml`'s version and `ci.yml`'s pin
  differ (as `deny-pin.test.sh` does for `gate full`).

**B3 `clean-targets` lists freed worktrees as stale** (same row, second part).
- [ ] A worktree that is *finished* by `clean-targets`' existing rule (its HEAD is contained in
  `origin/main` and its tree is clean; the rule that frees its `target/`) also appears in the
  stale-worktree list, with the same fields as the other entries and a reason saying it is
  finished (contained in `origin/main`), whether its `target/` is freed in this run or has no
  `target/` left from an earlier run. Nothing new is removed, and a worktree listed for another
  reason is listed once. A test covers the freed-this-run, freed-earlier and not-finished cases.

**B4 `docs.yml` no longer runs on pull requests** (row "`docs.yml` used 618 Actions minutes").
- [ ] `docs.yml` no longer triggers on `pull_request` (and, since `merge-pr` already runs `gate
  docs` before every docs-only merge, not on push to `main` either); it runs only by hand
  (`workflow_dispatch`); its header comment says why.
- [ ] `docs/ORCHESTRATION.md`, Gates, says so where it names `docs.yml` (the `docs` row's
  "Enforced by" and "Docs-only PRs run `docs.yml`"); nothing else in the rules changes.

**B5 `scripts/manager-status` shows live subagent context** (row "tooling/05 follow-ups", its
`manager-status` part only).
- [ ] `scripts/manager-status` prints one line per subagent of this repository that was active
  recently: a subagent transcript (`<session>/subagents/agent-<id>.jsonl`) under the Claude Code
  projects directory of this repository's checkout (worktrees included), written within a window
  the help states (default 30 minutes); a test knob points it at a fake directory. Each line: agent
  id, type and current context (peak too if it is read within the same bound), measured as
  `scripts/context-budget` measures them. None when there are none or the directory can't be
  found. It prints numbers and ids only, never transcript text, and a problem reading a
  transcript (unreadable, malformed, too large) skips that line and never fails the command
  (`manager-status` runs under `set -euo pipefail`).
- [ ] `scripts/tests/manager-status.test.sh` covers it with fake transcripts (active, stale, none,
  unreadable).

### Bounds
- B5: each transcript read is bounded in bytes (a tail read, like `context-budget`'s hook mode, not
  its whole-file CLI read), and at most a stated number of transcripts (newest first) is read per
  run; both bounds are in the help and tested.

### Validation rules for model output
n/a

### Tests to add first
- B1: the isolation test's own controls still fail on the leaky fakes; if a selection rule is
  added, a test that a new fake script test starting git is selected.
- B2: a drift check (fails when `audit.yml`'s cargo-deny version differs from `ci.yml`'s pin).
- B3: `clean-targets` fixture cases for freed-now and freed-earlier worktrees in the stale list.
- B4: a check that `docs.yml` has no `pull_request` or `push` trigger (in an existing workflow or
  pr-check test).
- B5: the `manager-status` cases above.

### Platform-specific tests
none (scripts run on macOS here; `context-budget` already runs on Linux; B2's workflow runs only
in Actions, so its check is static).

### Alternatives considered
n/a


---

## 09c: Phase 3 seed render (and the fast accept's whitespace)

**Branch:** `m5/09c-seed-render` · **Depends on:** 09a (#218, merged: D68, `validate::parameters_for`)
**Classification:** code; paper semantics: **yes** (§2.2.1 Phase 3: the template is the input with
each parameter value replaced by its slot); sandbox, generated code, network, secrets, money or
`unsafe`: no secrets or money, but a wrong-answer path (a cache hit with the wrong answer), so a
security read
**Reviewers:** spec, tests, rust, security, codex
**Size:** about 200–300 production lines (less after the amendment: the tolerance code goes): the renderer and `same_words` move from
`crates/arc-serve/src/render.rs` (about 140 lines, mostly moved, not new) into `arc-build`; the
seed match (C1, about 100–150 new lines: a per-slot render entry point, the walk, a value
comparison shared with `value_problems` rather than copied, the failure points and excerpts) in `validate.rs` or next to the moved renderer; the raw
query threaded into Phase 3's check (`phases.rs`) and root validation's (`root.rs`); and
`arc-serve` switched to the moved code (`render.rs`, `check.rs`, `account.rs`). Few files, read in parts; a first build fits ~300k. Test fakes whose templates do
not render back to their inputs need edits too (test code, not counted).
**One-way door:** no (no on-disk, WIT or manifest change; the manifest v3 schema is unchanged)
**Decision:** D68 d (seed render) and D68 e (fast-accept whitespace), new parts of 09's row

### Goal
Close Codex finding #223 B1 (major, confirmed): Phase 3 never checks that its template, filled
with its own seed values, gives back the seed question. A template that says "difference" for a
"sum" seed passes Phase 3, root validation (which runs on the seed values) and the save, and serve
then fast-accepts the "difference" question with a witnessed tuple and returns the sum. Also close
#223 B2 (minor): the fast accept's comparison folds whitespace runs inside the question, so a
question whose meaning depends on its whitespace (`"A  B"` vs `"A B"`) is fast-accepted.

The PR deletes from `docs/PLAN.md`, Follow-ups, the row "`same_words` ignores internal whitespace
runs" (closed by C2) and no other row; it adds the C1 residual's row (C1).

### Paper reference
§2.2.1 Phase 3 (parameter recognition: the template `q(•1…•n)` is the input with the values
replaced by slots) and registration (the template and the original input both resolve to the
entry). The fast accept and its comparison are this project's (D67 c), not the paper's.

### Out of scope (other work owns these files)
This list replaces the slice-wide one above for 09c (08e2 has merged; `arc-serve` is in scope
except for these files).
- `crates/arc-serve/src/log.rs`, `crates/arc-serve/src/log/**`, `crates/arc-serve/tests/log_alloc.rs`
  (08f1, PR #223). Prefer leaving `crates/arc-serve/src/lib.rs` and `crates/arc-serve/Cargo.toml`
  untouched too (#223 edits both); if one must change, the PR says why.
- The loader's re-check of saved entries does **not** gain the seed-render rule (as D68 c's glued
  rule): a cache saved before this PR still loads. No cache outside tests exists before M6; the
  PR's handoff says a cache built before 09c should be rebuilt.
- Serve's fast accept stays an exact comparison (C2); it does **not** gain C1's numeral
  tolerance (a question written `$2.50` is not fast-accepted against a rendering `$2.5`; it goes
  to the E4 call as today).
- Phase 3's request (prompt and data) is unchanged: replay fixtures are keyed by request bytes,
  so adding the raw query to it would need a paid re-recording. The raw query reaches B only in
  C1's re-ask problem.

### Acceptance criteria
**C1 Phase 3 refuses a template that does not give back the seed query** (#223 B1). D68 d.

*The seed match.* The template **matches** the seed query (the raw query as the caller gave it,
which the entry is registered under, §2.2.1 registration; not Phase 1's `input`, which B writes
and nothing compares with the query) when, walking the template from the start:
1. each literal piece (the text between slots) equals the query text at that point exactly,
   whitespace included, apart from whitespace at the very start and end of both texts (removed as
   `str::trim` does; the same whitespace rule as C2);
2. every slot (number, text, boolean, list, table, record) stands for exactly the text the
   serve renderer writes for its value (a number in shortest JSON form, text raw, a list as
   compact JSON, ...).
So the template matches exactly when its rendering with the seed values equals the query under
C2's comparison; the walk exists to report failure points. A template whose literal words, slot
order, slot positions or values differ from the query never matches.

*Amended after round-1 Codex (#2, blocker, walked), 2026-11-27:* the numeral tolerance of the
second draft (a number slot could sit on any numeral of equal value, `2.50` for 2.5) is dropped,
and the glued-sign rule that existed only for it goes too. A number's spelling can carry meaning
its value loses: with a seed "How many decimal places does 2.50 have?" (answer 2) and the value
2.5, the question "How many decimal places does 2.5 have?" renders exactly, is witnessed by the
seed tuple, and is fast-accepted with 2 where the answer is 1. The manager's condition for the
tolerance (2026-11-27: keep the residual if it reopens B1) applies.

- [ ] Phase 3 refuses a template that does not match the seed query: a template problem,
  re-asked like D37's other template problems and counted toward the template's capped problems
  (D57 e). The raw query reaches Phase 3's check through the code path the implementer chooses
  (`Phases::analyze` has it; `recognize_parameters` or `parameters_for` may gain a parameter;
  a public signature change is fine and the PR lists it).
- [ ] Root validation's input check (which re-runs Phase 3's rules on what reaches it, and
  already holds the query) refuses it too, failing that attempt like its other input problems.
  Phases 4 and 5 need not apply it (they run only after Phase 3 accepted the template).
  `validate::parameters` (the loader's re-check) does not apply it.
- [ ] The problem says that the template filled with its values does not give back the query,
  and where: up to 3 failure points (after a failure the walk resumes at the first occurrence of
  the template's next literal piece later in the query, and the problem says when there are
  more), each with its byte offset in the query, the slot number when it fails at a slot, and an
  excerpt of the query from that point and of the
  template's text from that point, each at most 64 bytes (cut on a char boundary) and written as
  a JSON string so whitespace differences show (`"A  B"` vs `"A B"`). It never quotes more than
  that of either text (a text of 64 bytes or less may appear whole; *amended in round-1 triage*:
  the bound is the rule), and the whole problem stays within the smallest supported
  `max_reply_bytes` as sent on (the excerpts are budgeted by their escaped size). A template that
  B's client scan flags has its excerpt withheld; such a template is re-asked in Phase 3, not
  failed as an attempt (D68 b's attempt path is for text that reaches the save). This is how B learns of a difference between Phase 1's `input` and the query, which its
  Phase 3 request does not show.
- [ ] A template that matches is accepted as today: no new re-ask, the same request bytes
  downstream. Every recorded replay fixture (`crates/*/tests/fixtures/**`) still replays
  unchanged; the implementer walks every recorded Phase 3 reply's template against its query
  **before** coding the rule and lists them in the PR (the `arc-cli` Maya fixtures, values 24 and
  0.5, are known to match); if one would now be refused, the implementer stops and tells the lead
  (a re-recording costs money and is the user's call). Hand-written scripted fakes whose template
  does not match their query are fixed in the test code, and the PR lists them.
- [ ] Residual, documented in D68 d and the PR, and proposed as a Follow-up row: a seed whose
  value is written differently from the renderer's form cannot match. That covers a number not
  in shortest JSON form (`$2.50`, `1,000`, `5.0`, `1e3`), a list written as prose (`3, 4 and 5`
  for `[3,4,5]`), a number written as a word (`three`), and a text value B normalised.
  Such a seed is re-asked, and its build can fail. So can a Phase 1 `input` that B rewrote in many
  places (more failure points than Phase 3's re-asks can show). This PR adds one line to the M5/10 spec
  (`docs/slices/M5/10-showcase.md`): the showcase seed writes its numbers in shortest form
  (`2.5`, not `2.50`; `1000`, not `1,000`) and has scalar values only.

- [ ] *Added in round-1 triage (lead Codex #3, security M1):* a Stage 2 tuple joins the entry's
  `tested` list (the fast accept's witnesses) only when the template rendered with it also gives
  back the seed query under C2's comparison. A tuple that passed its round but does not is still
  a passed round, but never a witness. So a text value T extracted wrongly (`difference` from a
  `sum` seed), with a root that ignores it, can never witness the `difference` question. Test:
  `stage2_operator_cannot_witness_a_different_question`, from build to serve.

**C2 The fast accept no longer folds internal whitespace** (#223 B2). D68 e, amending D67 c.
- [ ] Serve's fast accept holds only when the rendering equals the question exactly, after
  removing leading and trailing whitespace from both (`str::trim`). A question that differs from
  the rendering only inside it (a whitespace run of another length or kind, a line break for a
  space) is not fast-accepted. It takes the path any non-matching rendering takes today, so its
  cost is one E4 equivalence call instead of none (D67 c/d); it never gets a hit from the fast
  accept.
- [ ] A question equal to the rendering, or equal apart from leading/trailing whitespace, is
  fast-accepted as today.
- [ ] D67 c's text about the comparison points to D68 e (one short phrase; if #223 has changed
  that row meanwhile, the lead resolves the conflict).

**C3 One renderer.** `arc-serve` uses the renderer and the fast-accept comparison moved into
`arc-build`; its own copies are gone (a thin `pub(crate) use` or adapter in
`crates/arc-serve/src/render.rs` is fine). The moved renderer reports an over-cap rendering with
its own error type, and `arc-serve` maps it to its unchanged `RenderTooLarge` refusal. Serve's
rendering is byte-for-byte what it is today for every input `arc-serve`'s existing render tests
cover (they keep passing, moved or kept). C1's seed match uses the same renderer for every slot.

### Bounds
- C1's walk is one pass over the template and the query (linear in both); any rendering it builds
  is capped at `max_query_bytes` (the cap serve renders under) and, since a match can never be
  longer than the query, may stop as soon as it passes the query's length. The problem's
  excerpts are capped (C1). No new limit and no new loop over model output.

### Validation rules for model output
- C1, on Phase 3's `template` with its `parameters[*].value`: the template must match the raw
  seed query (the seed match above). If not, a re-ask problem gives up to 3 failure points (offset, slot, capped JSON-escaped
  excerpts), capped with the template's other problems. Phase 3 applies it,
  and root validation's input check fails the attempt.

### Tests to add first
Mutation-confirmed (each fails with the guarded code reverted or broken; the PR shows how).
- `validate::tests` (or a Phase 3 test with a scripted fake): seed "What is the sum of 5 and 3?",
  template "What is the difference between {{1}} and {{2}}?" with values `[5, 3]` is re-asked
  with the C1 problem; the correct template is accepted; swapped values (`[3, 5]` for
  "{{1}} minus {{2}}" over "5 minus 3") are refused; a whitespace-only difference in a literal is
  refused; "-5" with `{{1}}` and -5, and with `-{{1}}` and 5, match; "costs $2.50" with `${{1}}`
  and 2.5, "1,000 people" with 1000 and "5.0" with 5 do not (the residual; Codex #2's
  decimal-places case is a test); a text value, a repeated slot and a list written as compact
  JSON match; a list written as prose does not (the residual); an over-cap or longer-than-query
  rendering is a problem, not a panic; the problem never holds the whole query (a long query),
  its excerpts respect the cap on a multi-byte character, and they show a whitespace
  difference.
- Root validation: a template that reaches the input check without Phase 3 (built directly into
  an `Analysis` given to root validation, as `root.rs`'s and `driver`'s tests already do for
  other input problems) fails the attempt there.
- The comparison target is the raw query: an isolation whose `input` B rewrote ("sum" →
  "difference"), with a template matching that rewritten input, is refused.
- `changed_operator_in_registered_template_cannot_authorize_witnessed_hit` (#223's name): built
  through the scripted build fakes, the wrong template never reaches the saved cache, so the
  "difference" question never gets the sum as a witnessed fast-accepted hit.
- `quoted_whitespace_change_cannot_fast_accept` in `arc-serve`'s tests (#223's name): a template
  holding `"A  B"`, a witnessed tuple, the question with one space: `fast_accept` is false; the
  exact question and one with extra leading/trailing whitespace are fast-accepted.
- The recorded fixtures (the Q6 spike and `arc-cli` build fixtures) still pass unchanged (these
  tests run already).

### Platform-specific tests
none

### Alternatives considered
- **A numeral tolerance** (the second draft, at the manager's request 2026-11-27: a number slot
  may sit on any numeral of equal value): accepts prices and populations written `$2.50` or
  `1,000`, but reopens B1 where the spelling carries meaning (round-1 Codex #2, above). Dropped.
  A safe variant would record that the seed tuple needed a spelling change and refuse it as a
  fast-accept witness. That variant needs the entry record (an on-disk change), and the E4 call
  would still accept the case, so it is not done here.
- **Tolerance for lists and number words too:** would remove most of the residual, but needs a
  matcher for prose lists ("3, 4 and 5") and the number-word table at build time. Not now; the
  residual's Follow-up row keeps it open.
- **Passing the raw query in Phase 3's request:** B would see it from the first ask, but every
  recorded Phase 3 request would change (a paid re-recording). The re-ask problem carries the
  difference instead.
- **Re-checking saved caches at load** (or disabling the fast accept for an entry whose seed does
  not match): would protect caches built before 09c, but the record does not keep the raw query
  next to the template, and no such cache exists outside tests. Not done.

---

## Spec review
`reviewer-spec` on this file at 4c53c4f46cf1a6e7ba9d5c11b7a7dd48cf1144a9:
https://github.com/ofeksp/reasoning-cache/pull/218#issuecomment-7199807597 (0 blockers, 3 major,
6 minor, all *cited*). Changed: B5 bounds a tail read and a transcript count (the CLI read is
whole-file) and defines "this repository" and the `set -e` rule; B3 uses `clean-targets`' own
"finished" rule and names the reason text; B1 keeps "rerun" as the default with a checked
exemption list instead of an undecidable "starts git" rule; A2's error stays out of `error.rs`
(`library.rs` allowed); A1's tests cover every artifact that can carry numbers; A3 stays out of the
loader (saved caches still load); B2 is a drift check; B4's vacuous sync line dropped; the
deferred rows' targets are left to the manager. Not one-way-door: no Codex spec run.

### Spec review (09c)
`reviewer-spec` on the 09c section at cf3a21fde9d237264ef4d8441b296fe92b667608:
https://github.com/ofeksp/reasoning-cache/pull/225#issuecomment-7206585936 (0 blockers, 3 major,
4 minor). Changed: the raw query's path into Phase 3 and root validation is stated (M1); Phase 3's
request stays as it is (replay fixtures), and the re-ask problem carries JSON-escaped excerpts of
the query instead (M2); the residual covers lists, number words and B-normalised text, and the
alternatives were weighed again (M3); minors: `str::trim`, the E4 cost, bounds, walking the
fixtures first, the root-validation test path. Then the manager asked for a numeral tolerance
(2026-11-27). A targeted follow-up by the same reviewer at
994d04da9e263cb8e18466893c96eeadab75b58f
(https://github.com/ofeksp/reasoning-cache/pull/225#issuecomment-7206627048: 0 blockers, 1 major,
2 minor) found that it keeps B1 closed except for an unstated sign rule. Fixed with the glued-sign
rule and the slot's span starting at the sign; the size is raised; up to 3 failure points per
re-ask. Not a one-way door: no Codex spec run.
