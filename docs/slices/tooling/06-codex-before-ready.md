# Slice 06: Codex before `ready` and in round 2 (tooling)

**Branch:** `tooling/06-codex-before-ready` **Depends on:** tooling/05 (merged, #204; shares the
rules files). Input: accepted proposal `docs/proposals/2026-11-26-codex-before-ready.md`
(`docs/PLAN.md` M5 row).
**Classification:** tooling (rules docs, agent files, one option in `scripts/codex-review` and its
script test); paper semantics or money: no; sandbox, generated code, network, secrets, money or
`unsafe`: no. `scripts/codex-review` keeps its safety (read-only Codex, no `.env`, secret scan,
ChatGPT-login only); the new option only narrows the prompt's focus. Codex runs on the user's
ChatGPT plan quota, not the API budget: more runs, no API spend.
**Reviewers:** spec (the rules text against the proposal and the rest of ORCHESTRATION.md), tests
(`scripts/codex-review` and its test change), codex (round 1, as every code slice). No Rust, so no
`reviewer-rust`.
**Size:** about 30 lines of shell in `scripts/codex-review` plus its test, and about 40 lines of
rules text. Far inside the context budget.

**One-way door:** no (rules and an additive script option; all reversible)

## Goal
Find Codex's findings before the `ready` marker instead of after a review round, and keep Codex's
read on the fixes in round 2, so a slice needs fewer rounds (target: median 2 `ready` markers per
code PR instead of 3) and fewer round-2 majors.

## Paper reference
n/a (orchestration tooling).

## Decisions taken by this spec (the proposal's open questions)
- **Who runs Codex when** (quota): one pre-`ready` run per implementer assignment (round 1 and each
  fix round), one lead run on the round-1 `ready` head (as today), one lead run on the round-2
  head. A fix round's runs are focused on the fixes (`--since`, below), so they are small, and a
  head that did not change between the implementer's run and the lead's reuses the saved report
  (reports are keyed on every input), costing no quota. Expected: 2 to 4 runs per slice instead
  of 1, most of them small. The quota guard (exit 75, the manager's limit) is unchanged and
  applies to the pre-`ready` runs first.
- **`--comment` for the implementer's run**: yes. The report goes on the PR, where the lead's
  triage and the reviewers see it; the PR description carries only the dispositions.
- **Round 2 on the full diff or the fixes**: the fixes. `scripts/codex-review pr` gains a
  `--since <sha>` option (S1–S5) that points Codex at the changes since the earlier reviewed head,
  with the full PR diff still available for context.

## Acceptance criteria
State the intended **behaviour**, not a mechanism. Every new rule carries its enforcement tag
(`[script]`, `[hook]`, `[none]`). Rules live in `docs/ORCHESTRATION.md`; the agent files point
there and copy no rule text (beyond a one-line pointer).

### Rules (docs)
- [ ] R1 Slice cycle step 3: once the implementer's `gate test` passed and its head is pushed, and
      before `scripts/mark-ready`, it runs `scripts/codex-review pr <n> --head <pushed-sha>
      --comment` once per assignment (a fix round adds `--since <the head the lead triaged>`, the
      SHA from its brief), in the background, waiting for its completion. It fixes the findings
      it agrees with (each fix passes `gate test` and is pushed, as any change) and does not run
      Codex again on that assignment. `[none]`
- [ ] R2 The PR description gets a "Codex before ready" section, updated per assignment: the
      reviewed SHA and the report's comment link, then every finding with a disposition: *fixed*
      (with the commit) or *rejected* with a concrete reason (code or test evidence, or why it is
      out of scope). No findings is a valid entry. `[none]`
- [ ] R3 Codex never blocks `ready`: exit 75 (plan quota out) is written in that section as
      "Codex quota exhausted (exit 75)" and the implementer goes on to `mark-ready`; any other
      failure (exit 1, 2, a refused report) is written there with the exit code and the
      implementer goes on, with no retry loop. `[none]`
- [ ] R4 A hand-off at the context threshold (Context budget) says in its report whether the
      pre-`ready` run happened; the successor runs it only if it did not. `[none]`
- [ ] R5 Slice cycle step 4 keeps the lead's round-1 run on the `ready` head (an independent read
      of the implementer's own fixes), full diff, unchanged. Step 5 / Reviewers: in round 2 the
      lead runs `scripts/codex-review pr <n> --head <sha> --since <round-1 ready head> --comment`
      on the round-2 head next to the targeted reviewers, whenever a round 2 runs. The round-2
      minors' cleanup push the lead checks itself gets no Codex run. `[none]`
- [ ] R6 Triage (step 5) covers the implementer's pre-`ready` findings: the lead checks every
      *rejected* one like any other finding (confirm and fix, or dismiss with its reason in the
      PR), and lists them in its triage table with the source "Codex (pre-ready)". *Fixed* ones
      need no action beyond the review of the head they are in. `[none]`
- [ ] R7 The Reviewers table's Codex row and the "Codex is evidence" bullet say: Codex runs
      before `ready` (the implementer), in round 1 and in round 2 (the lead); the sentence "it is
      not a round-2 reviewer" is gone, and Codex stays evidence, not a reviewer of record. The
      exit-75 rule stays, and the manager's existing limit (money, sandbox, generated-code and
      secrets slices plus slices over ~300 production lines) applies to the pre-`ready` runs
      first. No other rule in ORCHESTRATION.md, CLAUDE.md or `.claude/agents/*.md` still says
      Codex runs only once per slice or only after `ready`.
- [ ] R8 `.claude/agents/implementer.md` points to step 3 for the pre-`ready` Codex run (one
      line in the "Your last action" area or next to the PR-description bullet, naming the
      section R2 asks for and that exit 75 does not block `ready`). `.claude/agents/lead.md`'s
      "easy to get wrong" list gains one line: Codex runs pre-`ready` (implementer), round 1 and
      round 2 (lead), triage includes the implementer's rejected findings, pointing at
      ORCHESTRATION.md.
- [ ] R9 A manager re-measure rule (next to Context budget's "Re-measure", or in Reviewers):
      after the next 5 code slices under this rule, the manager compares `ready` markers per code
      PR and round-2 majors with the 2026-11-26 baseline (median 3 markers; the proposal's
      numbers) and notes the result in `docs/orchestration-notes.md`. `[none]`
### Script (`scripts/codex-review`, PR mode)
- [ ] S1 `pr <n> --since <sha>` takes a full 40-hex SHA (else usage, exit 64). It refuses (exit 1,
      Codex not started) unless that commit exists after fetching the PR head, is an ancestor of
      the reviewed head, and differs from it.
- [ ] S2 With `--since`, the prompt names the focus range `<since>..<head>` (the command to see
      it) as the changes to review, says they are fixes made after an earlier review, keeps the
      full PR diff (`merge-base..head`) and the slice spec available for context, and asks for
      findings in the focus range or in code it newly reaches, not for findings already present
      at `<since>`. Without `--since` the prompt is byte-for-byte what it is today.
- [ ] S3 The saved-report key includes the `--since` value, so a run with and without it, or with
      two different values, never reuses one another's report; the same inputs still reuse.
- [ ] S4 The report's header line names the focus range when `--since` is given.
- [ ] S5 The script's usage header documents `--since`; every existing behaviour (`--head`,
      `--comment`, posting only on an unmoved head, already-posted check, exit codes, secret scan,
      login check) is unchanged.

## Bounds
none (no new limit; Codex quota is bounded by the plan and the exit-75 rule).

## Validation rules for model output
n/a (the report is free text a human triages; the existing secret scan is unchanged).

## Tests to add first
In `scripts/tests/codex-review.test.sh` (fake `gh`, `codex`, `curl`; no network, no model):
- `--since` with a malformed SHA: exit 64, Codex not called (S1);
- `--since` naming a commit that is not an ancestor of the head, and one equal to the head:
  refused, exit 1, Codex not called (S1);
- a valid `--since`: the prompt Codex receives contains the focus range and the full-diff range
  (S2), the report header names the range (S4);
- without `--since`: the prompt is unchanged from the script at `origin/main` for the same inputs
  (S2; compare against a fixed expected prompt or the base script's output);
- reuse: same inputs reuse the saved report (Codex called once); with vs without `--since` and two
  different `--since` values each call Codex (S3).
Mutation-confirmed: the PR shows the S1 ancestor test and the S3 key test failing against a
hand-made mutant (ancestor check removed; `--since` left out of the key).

## Platform-specific tests
none (the script test runs in the `gate test` script pool; bash and git only, as today).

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
run is small); a local-only report summarised in the PR (loses the record the lead triages from).

## Spec review
<filled in after the reviewer-spec run>
