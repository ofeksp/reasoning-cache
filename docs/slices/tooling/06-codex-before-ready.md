# Slice 06: Codex before `ready` and in round 2 (tooling)

**Branch:** `tooling/06-codex-before-ready` **Depends on:** tooling/05 (merged, #204; shares the
rules files). Input: accepted proposal `docs/proposals/2026-11-26-codex-before-ready.md`
(`docs/PLAN.md` M5 row).
**Classification:** tooling (rules docs, agent files, two additions to `scripts/codex-review` and
its script test); paper semantics or money: no; sandbox, generated code, network, secrets, money
or `unsafe`: no. `scripts/codex-review` keeps its safety (read-only Codex, no `.env`, secret scan,
ChatGPT-login only); the new `--since` option only narrows the prompt's focus, and the new time
cap stops only the Codex process the script itself started. Codex runs on the user's ChatGPT plan
quota, not the API budget: more runs, no API spend.
**Reviewers:** spec (the rules text against the proposal and the rest of ORCHESTRATION.md), tests
(`scripts/codex-review` and its test change), codex (round 1, as every code slice). No Rust, so no
`reviewer-rust`.
**Size:** about 50 lines of shell in `scripts/codex-review` plus its test, and about 50 lines of
rules text. Far inside the context budget.

**One-way door:** no (rules and additive script options; all reversible)

## Goal
Find Codex's findings before the `ready` marker instead of after a review round, and keep Codex's
read on the fixes in round 2, so a slice needs fewer rounds (target: median 2 `ready` markers per
code PR instead of 3) and fewer round-2 majors.

## Paper reference
n/a (orchestration tooling).

## Decisions taken by this spec (the proposal's open questions)
- **Who runs Codex when** (quota): every implementer assignment runs Codex once before its `ready`
  marker (round 1 on the full diff; a fix round focused on its fixes with `--since`); the lead runs
  it on the round-1 `ready` head (full diff, as today) and on the round-2 head (focused). A head
  that did not change between the implementer's run and the lead's reuses the saved report
  (reports are keyed on every input), costing no quota. Cost: every code slice now has **two
  full-diff runs** in round 1 whenever the implementer's own run led to a fix (today: one), plus
  one or two small focused runs per fix round, so 2 to 4 runs per slice instead of 1. The quota
  guard (exit 75, the manager's limit) is unchanged and applies to the pre-`ready` runs first;
  round 1 is where it will bite first.
- **`--comment` for the implementer's run**: yes. The report goes on the PR, where the lead's
  triage and the reviewers see it; the PR description carries only the dispositions.
- **Round 2 on the full diff or the fixes**: the fixes. `scripts/codex-review pr` gains a
  `--since <sha>` option (S1–S6) that points Codex at this PR's own changes since the earlier
  reviewed head, with the full PR diff still available for context.
- **A time cap** on a Codex run (S7), so an implementer or lead waiting for it is never stalled by
  a run that hangs.

## Acceptance criteria
State the intended **behaviour**, not a mechanism. Every new rule carries its enforcement tag
(`[script]`, `[hook]`, `[none]`). Rules live in `docs/ORCHESTRATION.md`; the agent files point
there and copy no rule text (beyond a one-line pointer).

### Rules (docs)
- [ ] R1 Slice cycle step 3: every implementer assignment, once its `gate test` passed and its head
      is pushed, and before `scripts/mark-ready`, runs `scripts/codex-review pr <n> --head
      <pushed-sha> --comment` once. In a fix round (and any later assignment) it adds `--since
      <reviewed-head>`: the head the latest review round reviewed, which the lead names in every
      fix brief. It runs in the background and the implementer waits for its completion (the S7 cap
      bounds the wait). It fixes the findings it agrees with (each fix passes `gate test` and is
      pushed, as any change) and does not run Codex again on that assignment. `[none]`
- [ ] R2 The PR description gets a "Codex before ready" section, one entry per assignment (token):
      the reviewed SHA and the posted comment's link, or "not posted" with the reason and the local
      report path; then every finding with a disposition: *fixed* (with the commit) or *rejected*
      with a concrete reason (code or test evidence, or why it is out of scope). No findings is a
      valid entry. `[none]`
- [ ] R3 Codex never blocks `ready`: exit 75 (plan quota out) is written in that entry as "Codex
      quota exhausted (exit 75)"; a time-out (S7) or any other failure (exit 1, 2, a refused
      report) is written there with the exit code; then the implementer goes on to `mark-ready`.
      No retries, with one exception: if `--since` is refused (S1, e.g. the reviewed head is no
      longer an ancestor after a rebase), it runs once without `--since`. `[none]`
- [ ] R4 A hand-off at the context threshold (Context budget) never leaves a Codex run behind: an
      implementer whose run is in flight waits for it (S7 bounds that) and records it in the R2
      entry before its hand-off report. A successor in the same round reads the PR's R2 section
      (not the hand-off report) and runs Codex only if no entry records a run for that round.
      `[none]`
- [ ] R5 Slice cycle step 4 keeps the lead's round-1 run on the `ready` head, full diff, unchanged.
      When that head is the one the implementer already ran Codex on, the run reuses the saved
      report: then the independent read of the `ready` head is the Claude reviewers' and the lead's
      triage of the rejected findings (R6), which is accepted. Step 5 / Reviewers: whenever a
      round 2 runs, the lead runs `scripts/codex-review pr <n> --head <sha> --since <round-1 ready
      head> --comment` on the round-2 head next to the targeted reviewers; if `--since` is
      refused (S1), it runs once without it. The round-2 minors' cleanup push the lead checks
      itself gets no lead Codex run. `[none]`
- [ ] R6 Triage (step 5) covers the implementer's pre-`ready` findings: the lead checks every
      *rejected* one like any other finding (confirm and fix, or dismiss with its reason in the
      PR), and lists them in its triage table with the source "Codex (pre-ready)". *Fixed* ones
      need no action beyond the review of the head they are in. `[none]`
- [ ] R7 The Reviewers table's Codex row and the "Codex is evidence" bullet say: Codex runs before
      `ready` (every implementer assignment), in round 1 and in round 2 (the lead); the sentence
      "it is not a round-2 reviewer" is gone, and Codex stays evidence, not a reviewer of record.
      The exit-75 rule stays, and the manager's existing limit (money, sandbox, generated-code and
      secrets slices plus slices over ~300 production lines) applies to the pre-`ready` runs first.
      Checked by `grep -rin codex docs/ORCHESTRATION.md CLAUDE.md .claude/agents .claude/skills
      docs/slices/TEMPLATE.md`: no hit still says Codex runs only once per slice, only after
      `ready`, or never in round 2. `[none]`
- [ ] R8 `.claude/agents/implementer.md` points to step 3 for the pre-`ready` Codex run (one line
      next to "Your last action" or the PR-description bullet, naming the R2 section and that exit
      75 does not block `ready`). `.claude/agents/lead.md`'s "easy to get wrong" list gains one
      line: Codex runs before `ready` (implementer), in round 1 and round 2 (lead); fix briefs name
      the reviewed head for `--since`; triage includes the implementer's rejected findings;
      pointing at ORCHESTRATION.md. `[none]`
- [ ] R9 A manager re-measure rule (next to Context budget's "Re-measure", or in Reviewers):
      after the next 5 code slices under this rule, the manager compares `ready` markers per code
      PR and round-2 majors with the 2026-11-26 baseline (median 3 markers; the proposal's
      numbers) and notes the result in `docs/orchestration-notes.md`. `[none]`

### Script (`scripts/codex-review`; all `[script]`, tested in `scripts/tests/codex-review.test.sh`)
- [ ] S1 `pr <n> --since <sha>` takes a full 40-hex SHA (else usage, exit 64). It refuses (exit 1,
      Codex not started) unless that commit exists after fetching the PR head, is an ancestor of
      the reviewed head, and differs from it.
- [ ] S2 With `--since`, the focus is **this PR's own changes after `<since>`**: changes that
      reached the branch by merging `main` (or any commit already on `origin/main`) after
      `<since>` are not in the focus, even though `<since>` is still an ancestor. The prompt names
      how to see the focus, says these are fixes made after an earlier review, keeps the full PR
      diff (`merge-base..head`) and the slice spec available for context, and asks for findings in
      the focus or in code it newly reaches, not for findings already present at `<since>`.
- [ ] S3 Without `--since` the prompt is byte-for-byte what it is today.
- [ ] S4 The saved-report key includes the `--since` value only when it is given, so keys (and
      saved reports) of runs without `--since` are unchanged, a run with and without it, or with
      two different values, never reuses another's report, and the same inputs still reuse.
- [ ] S5 The report's header line names the focus (`<since>..<head>`) when `--since` is given, and
      "already posted" means a posted Codex comment for the same head **and** the same focus (or,
      without `--since`, a comment for that head with no focus), so a reused report for one focus
      is not suppressed by a comment for another.
- [ ] S6 The usage header documents `--since` and the S7 cap; every other existing behaviour
      (`--head`, `--comment`, posting only on an unmoved head, exit codes 0/1/2/75/64, secret
      scan, login check, the model fallback) is unchanged.
- [ ] S7 A Codex run is capped in wall-clock time: `CODEX_REVIEW_TIMEOUT` seconds (documented;
      default 1800 in every mode, malformed values rejected as usage). Past the cap the script
      stops the Codex process it started (and its children) by its own PID or process group,
      never by name or pattern, saves and posts nothing, keeps the log private as for a failure,
      prints a line saying it timed out, and exits with a new distinct code (documented next to
      the others; the rules text in R3 names it). The model-fallback retry counts against the same
      cap or gets its own; the script states which.

## Bounds
- A Codex run: bounded by S7's wall-clock cap (default 30 min), tested with a fake Codex that
  sleeps past a 1-2 s cap.
- Codex plan quota: bounded by the plan itself and the exit-75 rule (R3, R7).

## Validation rules for model output
n/a (the report is free text a human triages; the existing secret scan is unchanged).

## Tests to add first
In `scripts/tests/codex-review.test.sh` (fake `gh`, `codex`, `curl`; no network, no model):
- `--since` with a malformed SHA: exit 64, Codex not called (S1);
- `--since` naming a commit that is not an ancestor of the head (e.g. after a rebase), and one
  equal to the head: refused, exit 1, Codex not called (S1);
- a valid `--since`: the prompt Codex receives names the focus and the full-diff range (S2), and
  the report header names the focus (S5);
- `--since`, then a merge of an `origin/main` commit into the branch, then a fix commit: the focus
  shows the fix and not the file the `main` commit changed (S2);
- without `--since`: the prompt equals a fixed expected prompt in the test (S3), and the saved
  report's key/path equals the one today's script computes for the same inputs (S4);
- reuse: same inputs reuse the saved report (Codex called once); with vs without `--since` and two
  different `--since` values each call Codex (S4);
- already posted: a posted comment for head H with focus X does not stop posting a report for H
  with focus Y; a comment for H with focus X does stop a second post for H with focus X (S5);
- cap: a fake Codex that sleeps past `CODEX_REVIEW_TIMEOUT=1`: the timeout exit code, nothing
  saved or posted, the fake's process gone afterwards; a malformed value: usage (S7).
Mutation-confirmed: the PR shows the S1 ancestor test, the S2 merge test, the S4 key test and the
S7 cap test failing against hand-made mutants (ancestor check removed; focus from a plain
`<since>..<head>` diff; `--since` left out of the key; no cap).

## Platform-specific tests
none (the script test runs in the `gate test` script pool; bash, git and POSIX tools only, as
today; the cap must work on macOS, which has no `timeout(1)` by default, and on CI's Linux).

## Out of scope
- Making `scripts/mark-ready` or a hook check for the "Codex before ready" section (a possible
  `[script]` follow-up if R1–R2 are skipped in practice).
- The measurement itself (R9 writes the rule; tooling/07 `scripts/agent-stats` may automate it).
- The tooling/05 follow-ups in `docs/PLAN.md` (settings hook quoting, `context-budget --hook`
  start cost, `manager-status` context): `.claude/settings.json` is not touched here.
- Any Rust crate (M5/08e runs in parallel in `crates/arc-serve`, `crates/arc-build`).
- Telling the user about the extra quota use: the manager's job (proposal header), named in the
  handoff.
- The proposal's status line (`done`): only the manager changes it (`docs/proposals/README.md`).

## Alternatives considered
n/a (not a one-way door). Rejected inside the spec: fix-round implementers skipping the
pre-`ready` run (cheaper, but round-2 majors are what forces a third push, and a focused `--since`
run is small); a local-only report summarised in the PR (loses the record the lead triages from);
round 2 on the full diff (re-reports round-1 findings already triaged and costs a full run).

## Spec review
`reviewer-spec` on `docs/slices/tooling/06-codex-before-ready.md` at
`5c2aa885401b67692f5c490496180e964dc8cd2a`: 0 blocker, 3 major, 6 minor
(https://github.com/ofeksp/reasoning-cache/pull/214#issuecomment-7195927140). All fixed in the
next commit:
- Major 1 (`--since` focus includes `main`'s changes after a merge): S2 states the focus as this
  PR's own changes, with a merge test (behaviour, mechanism left open).
- Major 2 (nothing bounds the wait): S7 time cap with a distinct exit code; R1/R3/R4 refer to it;
  Bounds lists it.
- Major 3 (hand-off and fix-round ambiguity): R1 defines `--since` as the head the latest review
  round reviewed, named in every fix brief; R4 keys on the PR's R2 section and forbids handing off
  with a run in flight; R5 says plainly that a reused report means the independent read is the
  Claude reviewers' and the lead's triage.
- Minors: rebase fallback (R3, R5); already-posted per focus (S5, test); key unchanged without
  `--since` (S4, test); "not posted" allowed in R2; quota text corrected (Decisions); tags on
  R7/R8 and the S-rules, R7's grep named, S3 compared against a fixed expected prompt.
