# Agent orchestration ("code factory")

Three tiers, built on Claude Code's native primitives:

```
you
 └─ manager      = the main Claude Code session (owns PLAN.md)
     └─ lead     = a background subagent (agent type `lead`), one per slice, own worktree
         ├─ implementer        = nested subagent, one per slice, in its own git worktree
         └─ reviewer-{spec,rust,tests[,security]} = nested subagents, parallel, read-only
```

Why this shape: subagents can spawn subagents (three levels below the main conversation by
default, `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH`; verified in this app on 2026-11-21), so the
manager spawns leads and leads spawn implementers and reviewers, all from one session. A lost
lead costs one respawn, not lost work, because all state lives in files (below).

History: leads were first agent-team teammates (not available in the desktop app), then
separate **app sessions** (M1–M3/03). Sessions had to be started on a turn the user started:
while the user was on Remote Control, the app refused to start, clear or archive sessions on
turns triggered by another session's message, so every rotation stalled until the user wrote
(no setting changes this; checked in the docs 2026-11-21). Subagents have no such limit. An app
session is still fine for a lead the user wants to open and steer, started on a user turn.

**Running a lead as a subagent:**
- The manager spawns it with the Agent tool: `subagent_type: "lead"`, `isolation: "worktree"`,
  in the background. The brief is the slice, the latest handoff and the slice's binding criteria.
- A lead talks to the manager by **ending its turn** with a short report: an approval request,
  a question, or "ready to rotate". The manager answers with `SendMessage` to that agent, which
  resumes it with its context. Leads never wait idle for an answer they don't need.
- Leads run their implementers and reviewers as **foreground** nested subagents (reviewers in
  parallel, in one message) and wait for CI with one blocking `gh pr checks <n> --watch`.
  Spawn implementers with worktree isolation so the `SubagentStop` gate hook runs in their tree.
- Implementers and reviewers spawn nothing.
- If the manager is compacted or cleared and loses a lead's agent id, it starts a fresh lead
  from the latest handoff and the open PR.

## Principles
1. **Files are the memory.** `docs/PLAN.md` (milestones), `docs/slices/<milestone>/<nn>-*.md`
   (specs), `docs/handoffs/` (handoffs), branches/PRs and CI. Any agent must be replaceable
   from these alone.
2. **Deterministic gates decide; models judge.** Anything a script can check, a script checks
   (see Gates). Reviewers only see diffs that already pass `gate test`. They never comment
   on formatting, lint or failing tests.
3. **Specs before code.** The lead writes acceptance criteria and the tests to add before an
   implementer starts. Reviewers review against the spec, not against taste.
4. **Hand off at boundaries.** Leads write a short handoff after every slice as a matter of
   routine. The manager decides whether to continue or respawn. Never wait for a full context.
5. **Few, distinct, evidenced reviews.** Each reviewer gets the spec + diff (not the
   implementer's reasoning). Every finding needs evidence (a failing test, file:line plus a
   concrete failure scenario, a paper section). Findings without evidence are dropped.
   Max 2 review rounds; then the lead decides or escalates.
6. **Money is a gate too.** Agents never run the `live` gate or any code that hits the paid
   API unless you asked in that session. The settings deny `ARC_LIVE=1` commands, and the
   budget guard (M2) enforces the cap in code.

## Gates

`scripts/gate <level>` is the single source of truth. Hooks, CI and agents all call it.

| Level | Adds | Who runs it, when | Enforced by |
|---|---|---|---|
| `fast` | fmt, clippy `-D warnings`, machete | every commit | pre-commit hook |
| `test` | unit + integration tests, doctests (fakes/replay, no network) | implementer before finishing; every push | `SubagentStop` hook (implementer); pre-push hook (`scripts/pre-push-gate`, skipped only on an exact pass stamp, below) |
| `full` | e2e on replayed fixtures, cargo-deny, gitleaks full history, release build | every code PR, on its exact head: the lead runs `scripts/gate-pr <n> full` locally; plus **one** CI run (`ci.yml`) at approval time | `scripts/gate-pr` comment + the approval-time CI run, both required before the manager approves (no branch protection on this private free-plan repo) |
| `docs` | **not cumulative:** gitleaks full history only | PRs and `main` pushes that touch only `docs/**`, `**/*.md` or `.claude/agents/**` (`docs.yml`, on every push; user, 2026-11-21) | CI; the docs-only counterpart of `full` for merge approval |
| `live` | e2e against the real API, budget-capped (`ARC_BUDGET_USD`, default $5) | **only you**, by hand, e.g. after recording new fixtures | requires `ARC_LIVE=1`; denied to agents in settings |

**Orchestration review applied (user, 2026-11-21).** The user approved the proposals in
`docs/orchestration-review.md` ("Merge it and apply with your amendments") with the manager's
amendments: B1 without a nightly or `main` run (one approval-time CI run per code PR instead,
cap 1,500 min/month, warning at 1,200); A7 puts only `reviewer-spec` on Sonnet; A8 (reserved
decision ranges) is dropped. Status per proposal: `docs/orchestration-review.md`.

**CI policy: local gates are the norm, CI is the backstop (B1).** Actions minutes are scarce
on this private repo, and every local run is on macOS.
- **Evidence for approval:** the lead runs `scripts/gate-pr <n> full` (`docs` for a docs-only
  PR). It checks out the exact PR head in a clean throwaway worktree, runs the gate and posts
  the result with the full head SHA as a PR comment. A new head needs a new run.
- **One CI run per code PR, at approval time.** First merge the latest `main` into the branch;
  then start `gh workflow run ci.yml --ref <branch>` on that head. That exact head is the one
  approved and merged (`scripts/merge-pr <n> <full-sha>`, which uses `--match-head-commit`).
  `ci.yml` runs only by `workflow_dispatch`: it checks out exactly the branch head (a
  `pull_request` run tests a synthetic merge ref) and re-runs need no label juggling. Nothing
  runs on PR pushes, on `main` pushes or on a schedule. Docs-only PRs keep `docs.yml`.
- **Cap: 1,500 Actions minutes a month, warning at 1,200.** `scripts/ci-usage` is the meter;
  the manager runs it at each checkpoint and records the number in `docs/handoffs/manager.md`.
  From 1,200 minutes on, the approval-time CI run happens only for slices with Linux-only
  tests (the sandbox tests); other code PRs merge on the `gate-pr` evidence alone.
- **Tools:** `scripts/pr-check <n>` prints the approval evidence (head SHA, mergeable, whether
  the head includes `main`, gate comments and CI runs for that exact head, `unwrap`/`unsafe`/
  `#[allow` added outside tests, dependencies, ARCHITECTURE and D-number changes, docs-only or
  not). It is evidence, never an approval; `gate-pr` comments are claims, and the manager
  re-runs `scripts/gate-pr` itself before approving (manager, 2026-11-21). `scripts/next-decision` prints the next free
  D-number. `scripts/review-copy <n> <agent>` makes a throwaway copy of a PR head for a
  reviewer that edits files.

**Temporary: CI unavailable (user, 2026-11-21).** GitHub Actions cannot start jobs until the
monthly minutes reset or a budget is set. Until CI runs again, the PR's required gate
(`full`, or `docs` for a docs-only PR) runs **locally on the exact PR head** with
`scripts/gate-pr`, and the local evidence alone suffices: no approval-time CI run. The PR
merges with `--match-head-commit`. Leads run it and report it in the approval request; the
manager re-runs it or checks the evidence before approving. Approvals and reviews are
unchanged. Remove this paragraph when CI works again.

**Hooks.** The Claude Code hooks block with exit 2, so the agent keeps working and sees the
output.
- `SubagentStop` (implementer): `scripts/gate test`. An agent that is blocked once and stops
  again is let through, to avoid loops.
- `PreToolUse` (Bash): `.claude/hooks/no-verify-hook.sh` refuses git commands that skip the
  git hooks: `--no-verify` and its abbreviations, `-n` on `git commit`, `core.hooksPath` or
  `GIT_CONFIG_*` overrides, `SKIP=`, `commit-tree`, touching `.git/hooks`, uninstalling prek
  (B4, widened past `--no-verify`/`-n` after review; tested by
  `.claude/hooks/no-verify-hook.test.sh`). The check is textual, so a commit message that
  mentions these is refused too; reword it or use `git commit -F <file>`. It guards against
  accidents, not deliberate evasion; `scripts/gate-pr` and CI are the backstop.
- **Pass stamp (B8).** A passing `scripts/gate test` (or higher) writes
  `target/gate-stamp/test` keyed by the working tree's `git write-tree` hash plus `rustc -V`,
  `cargo -V` and `RUSTFLAGS`,
  if the tree did not change during the run. The pre-push hook skips `gate test` only when
  the pushed commit's tree, the working tree and the stamp all match exactly, and never in CI.
  So implementers don't re-run the gate by hand right before pushing. The stamp is a local
  convenience and can be forged by hand: `scripts/gate-pr` and CI are the backstop.

## Roles

### Manager (you talk to it; one long-lived session in the main checkout)
- Owns `docs/PLAN.md`. Never writes production code.
- Is responsible for the code and the PRs (delegated by the user): a PR the manager approves may
  be merged without asking the user. Approves only with a passing `scripts/gate-pr <n> full`
  comment on the exact head plus the single approval-time CI run for code PRs (`gate docs` for a
  docs-only PR; see Gates for the cap and the CI outage), evidenced findings resolved, and every
  acceptance criterion mapped to code + test; reads the diff when needed. `scripts/pr-check <n>`
  gathers the evidence, and `scripts/merge-pr <n> <full-sha>` merges that exact head.
- Spawns one `lead` teammate per ready milestone with: milestone row, relevant
  ARCHITECTURE sections, latest handoff. Parallel leads only for independent milestones
  (e.g. M1 ∥ M2) that touch different crates.
- On a handoff (or a teammate that died): updates `PLAN.md`, respawns a lead from the
  handoff.
- Escalates to you: any "open" decision in ARCHITECTURE.md, cross-milestone design changes,
  anything that would spend API money.
- **Keeps working without asking** (user, 2026-11-20): routine steps inside these rules (starting
  the next slice or milestone, rotating and archiving leads, approving and merging, checkpoint
  PRs) need no go-ahead from the user. Only the must-wait items in `docs/owner-questions.md`
  wait for the user.
- **Owner questions** go to `docs/owner-questions.md`, not only to chat, because the user is not
  always available. Reversible decisions inside the rules are made provisionally and logged
  there; hard ones get research from a lead or subagent first. The file lists what must always
  wait for the user (spend, credentials, terms, big downloads, weakening safety rules).
- **Checkpoints, so the manager can be compacted or cleared.** At every natural pause (a merge,
  a decision, a lead report that changes state) the manager makes sure everything that exists
  only in its conversation is in the repo: `docs/handoffs/manager.md`, `docs/owner-questions.md`,
  `PLAN.md`, `ARCHITECTURE.md`. Once those are merged to `main` (handoff-only PRs merge on green
  CI), the manager ends its message with "Safe to compact." The user aims to keep the
  manager's context under ~40%; the manager cannot see that percentage, so it checkpoints often
  rather than waiting to be asked. After a compact or clear, the manager rereads
  `docs/handoffs/manager.md` and `docs/owner-questions.md` first.
- **Orchestration notes:** anything that worked badly or well about this setup goes to
  `docs/orchestration-notes.md` for a later review with the user.

### Lead (teammate, one per milestone, replaceable)
- Splits the milestone into slices (one PR each, ~≤400 changed lines, independently
  testable) and writes specs from `docs/slices/TEMPLATE.md`.
- Per slice: create worktree + branch → spawn `implementer` → (hook guarantees `gate test`
  passed) → push, open PR → spawn reviewers in parallel → triage → send evidenced findings
  back → when findings are resolved: merge the latest `main` in, run `scripts/gate-pr <n> full`
  on that head and start the approval-time CI run (Gates) → ask the manager to approve (PR link,
  full head SHA, gate comment and CI run, acceptance-criteria mapping, review outcome) → the
  exact head merges only after approval (`scripts/merge-pr <n> <full-sha>`).
- Writes a handoff after every slice.
- **Context budget.** A lead lives for **one slice** (two at most for tiny ones). After
  the slice merges and its handoff is on `main`, the lead reports "ready to rotate" and stops;
  the manager spawns a fresh lead from the milestone's latest handoff (and archives the session,
  if the lead was an app session). A lead whose context is still large mid-slice says so, writes an interim handoff and
  asks to rotate. Rotation is cheap because the handoff, the spec and the PR hold the state.
- **App-session leads only, when the user is away:** if a session lead's rotation is refused
  (Remote Control, see above), clear the idle session and send it the next brief, or let it
  continue for one more slice; switch to a subagent lead at the next rotation.
- **Keep reports out of the lead's context.** Reviewers post their full report as a PR comment
  and return only a short summary (see below). Implementers put details in the PR description
  and return a short summary. Leads don't paste diffs, CI logs or whole files into their own
  context; when verification needs a large read, a subagent does it and returns the verdict.

### Implementer (subagent, one per slice)
- Only its worktree, only its spec. Tests first. Runs `scripts/gate test` itself before
  finishing (the `SubagentStop` hook will block it otherwise).
- PR description maps every acceptance criterion to code + test. Out-of-scope ideas go in as
  follow-ups.

### Reviewers (subagents, parallel, read-only, fresh context)
- **Output:** post the full report as one PR comment (`gh pr comment <n> --body-file -`), then
  return at most ~15 lines to the lead: counts by severity, one line per blocker/major
  (file:line + problem), and the comment URL. Minors are only in the comment. The headline
  severity must equal the worst finding.
| Reviewer | Looks for | When |
|---|---|---|
| `reviewer-spec` | Acceptance criteria met; paper semantics preserved (cite section) | every slice |
| `reviewer-rust` | API design, errors, ownership/async, perf traps, docs | every slice |
| `reviewer-tests` | Tests that would still pass if the code were wrong; writes a breaking test | every slice |
| `reviewer-security` | Generated-code sandboxing, secrets, model-output injection, `unsafe` | slices touching those; mandatory in M3 |

Prior art agrees that a single reviewer tends to anchor on one kind of issue. Independent
lenses with fixed checklists get better coverage than more free-form "perspectives". For
the highest-stakes slices (M3 sandbox, M4 builder loop), run `reviewer-spec` on a
different model than the implementer for independence.

## Cost hygiene (agents are on a subscription, but limits still apply)
- Leads and reviewers get the spec + diff, not whole-repo dumps.
- Use a mid-tier model for `reviewer-rust`/`reviewer-tests` and for mechanical slices.
- 3 parallel leads is a ceiling, not a target.
