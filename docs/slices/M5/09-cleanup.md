# Slice 09: M5 cleanup (M5)

Due because `docs/PLAN.md`, Follow-ups, is far past six rows (`docs/ORCHESTRATION.md`, Manager).
Two sub-slices in different areas, each its own PR, so each first build fits the context budget:

| Sub-slice | Branch | Area | Size |
|---|---|---|---|
| 09a | `m5/09a-build-cleanup` | `arc-build` (phases, validate, driver) | about 150–250 production lines |
| 09b | `m5/09b-tooling-cleanup` | `scripts/`, `.github/workflows/`, `docs/ORCHESTRATION.md` | about 100–250 script lines |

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
- The primitive-refusal and `SourceAnswer.cost` rows, proptest adoption.

---

## 09a: `arc-build` cleanup

**Classification:** code; paper semantics: no (validation and failure handling around §2.2.1
Phases 3–4 and the save); sandbox, generated code, network, secrets, money or `unsafe`: **secrets
yes** (A2 changes how a secret found in built text is handled)
**Reviewers:** tests, rust, security, codex
**Size:** about 150–250 production lines in `phases.rs`, `validate.rs`, `driver.rs` (and
`store.rs` if A2 needs a store-side hook); well under 400, three files the implementer reads in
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
- [ ] An artifact that a Phase 1–4 call returns as accepted (isolation, decomposition, parameters,
  plan) is never refused by a later phase's input check for size (`InputTooLarge`), whatever form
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
  fail, with an error that names which artifact and never echoes it. It is found before the save
  starts (the save is never where a build first learns of it).
- [ ] The save's whole-manifest scan stays as the backstop: a manifest that still holds a secret
  is refused and nothing is written, as today (D67 b).
- [ ] No secret text reaches an error message, a log line, the summary or a re-ask.

**A3 Phase 3 refuses a slot glued to a word** (row "Phase 3 should refuse a template slot glued to
letters").
- [ ] A Phase 3 template in which a slot `{{k}}` (as `validate::slot_number` reads it) is directly
  preceded or followed by a word character (Unicode alphanumeric or `_`, the characters
  `arc-serve`'s value accounting keeps inside one token), or by another slot (`{{1}}{{2}}`), gets a
  Phase 3 problem naming the slot and is re-asked like D37's other template problems; the
  problem counts toward the template's capped problems (D57 e).
- [ ] Slots next to spaces, punctuation or symbols are accepted as today: `{{1}} kg`,
  `${{1}}`, `{{1}}%`, `({{1}})`, `{{1}}.`, `{{1}},`, a slot at the start or end of the template.
- [ ] Where else Phase 3's template check runs (root validation's input check, the loader's
  re-check of entries) the same rule applies; any existing fixture or replay recording that the
  rule would now refuse is listed in the PR (none expected; if one exists, stop and tell the lead
  before changing it).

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
  check; the end-to-end case through `analyze` → `plan` with a scripted fake.
- `validate::tests`: glued slots refused (`{{1}}kg`, `x{{1}}`, `{{1}}_`, `{{1}}{{2}}`, a non-ASCII
  letter `{{1}}é`), accepted neighbours (the list in A3), and the problem counted in the cap.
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
- [ ] `git-env-isolation.test.sh` keeps its guarantee for every test it could catch today: each
  script test that starts git, cargo or `scripts/gate`, or reads any variable the hostile
  environment sets, is still run (or checked) under the hostile environment, and the two built-in
  leaky controls are still caught. If some tests are no longer rerun, the selection is by a rule a
  test checks (a new script test that starts git is selected without anyone editing a list), not a
  hand-kept list.
- [ ] If 150 s is not reachable without weakening the guarantee, the PR says so with the numbers
  and the row stays with them (a finding, not a failure of the slice).

**B2 `audit.yml` uses the pinned cargo-deny** (row "`audit.yml`'s cargo-deny-action …", first part).
- [ ] The daily advisories check runs the cargo-deny version that `ci.yml` pins
  (`cargo-deny@<version>`), with one source of truth for that version (a check, as
  `deny-pin.test.sh` does for `gate full`, fails when the two drift).

**B3 `clean-targets` lists freed worktrees as stale** (same row, second part).
- [ ] A finished worktree (its PR merged or closed) whose `target/` `clean-targets` frees, or
  already freed earlier, also appears in the stale-worktree list, with the same fields as the
  others; nothing new is removed. A test covers both the freed-this-run and freed-earlier cases.

**B4 `docs.yml` no longer runs on pull requests** (row "`docs.yml` used 618 Actions minutes").
- [ ] `docs.yml` no longer triggers on `pull_request` (and, since `merge-pr` already runs `gate
  docs` before every docs-only merge, not on push to `main` either); it runs only by hand
  (`workflow_dispatch`). The path list stays in sync with `scripts/pr-check` where it is still used.
- [ ] `docs/ORCHESTRATION.md`, Gates, says so where it names `docs.yml` (the `docs` row's
  "Enforced by" and "Docs-only PRs run `docs.yml`"); nothing else in the rules changes.

**B5 `scripts/manager-status` shows live subagent context** (row "tooling/05 follow-ups", its
`manager-status` part only).
- [ ] `scripts/manager-status` prints one line per subagent of this project that was active
  recently (its transcript written within a window the help states, default 30 minutes): agent id,
  type, current and peak context, as `scripts/context-budget` measures them; none when there are
  none or the transcripts can't be found. It prints numbers and ids only, never transcript text,
  and a problem reading a transcript never fails the command.
- [ ] `scripts/tests/manager-status.test.sh` covers it with fake transcripts (active, stale, none,
  unreadable).

### Bounds
- B5 reads transcripts as `scripts/context-budget` does (its tail cap); the number of transcripts
  read is bounded by the recency window, and each read by that cap.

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

## Spec review
<to be filled after the reviewer-spec run>
