# Agent orchestration ("code factory")

Three tiers, built on Claude Code's native primitives:

```
you
 └─ manager      = the main Claude Code session (owns PLAN.md)
     └─ lead     = a background subagent (agent type `lead`), one per slice, own worktree
         ├─ implementer        = nested subagent, one per slice, in its own git worktree
         └─ reviewer-{tests,rust[,security][,spec]} = nested subagents, parallel, by slice type;
                                  they edit only in their own `scripts/review-copy` copy
```

Why this shape: subagents can spawn subagents (three levels below the main conversation by
default, `CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH`; verified in this app on 2026-11-21), so the
manager spawns leads and leads spawn implementers and reviewers, all from one session. A lost
lead costs one respawn, not lost work, because all state lives in files (below).

**Subagent leads are the only default (A6).** Leads were first agent-team teammates, then app
sessions (M1–M3/03), whose rotations stalled whenever the app refused to start or archive a
session on a turn the user didn't start. An app-session lead is used only when the user asks to
open and steer one; it is started on a user turn and otherwise follows the same rules.

**Running a lead as a subagent:**
- The manager spawns it with the Agent tool: `subagent_type: "lead"`, `isolation: "worktree"`,
  in the background. The brief is the slice, the latest handoff and the slice's binding criteria.
- A lead talks to the manager by **ending its turn** with a short report: an approval request,
  a question, or "ready to rotate". The manager answers with `SendMessage` to that agent, which
  resumes it with its context. Leads never wait idle for an answer they don't need. The manager
  doesn't answer a lead notification that asks for nothing.
- Leads run their implementers and reviewers as **foreground** nested subagents (reviewers in
  parallel, in one message). They wait for CI or a background resume in short foreground loops
  (`for i in $(seq 17); do gh pr checks <n> … && break; sleep 10; done`): a foreground command
  longer than 180 s is moved to the background.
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
- **Linux evidence without CI (M4/09):** `scripts/gate-linux <head-sha> test` runs
  `scripts/gate test` on that exact SHA in the Lima VM `ebpf` (Ubuntu 24.04; `LIMA_INSTANCE`
  overrides) and ends with `gate-linux: PASS|FAIL <level> <full sha> linux/<arch>`; paste that
  line into the PR. It bundles the commit, checks it out detached in a checkout on the guest's
  own disk (`~/src/reasoning-cache`), runs under `umask 022` (`GATE_LINUX_UMASK=002` for
  Ubuntu's default), starts the VM only if it was stopped and then stops it again, and
  refuses `live`. The VM is **aarch64** while CI is x86_64: an arch-specific difference can
  still slip through. It reuses only a checkout it created (marked in `.git/`; an existing one
  is taken over once with `GATE_LINUX_ADOPT=1`) and refuses other non-empty directories and
  the guest home or its ancestors. **Concurrency:** runs are serialised by `flock` on
  `~/.cache/gate-linux.lock` in the guest, held across checkout, gate and a post-gate check of
  HEAD and a clean tree (a mismatch is a FAIL), so a second run waits instead of switching the
  tree mid-gate (it waits up to 30 min, `GATE_LINUX_LOCK_WAIT`, then FAILs); a run that started
  the VM does not stop it while another run holds the lock. Git hooks of the guest checkout
  never run. `scripts/gate-linux --help` has the details; `scripts/test-gate-linux` tests the
  script without a VM (fake `limactl` and guest; run it after changing `gate-linux`).

**Temporary: CI unavailable (user, 2026-11-21).** GitHub Actions cannot start jobs until the
monthly minutes reset or a budget is set. Until CI runs again, the PR's required gate
(`full`, or `docs` for a docs-only PR) runs **locally on the exact PR head** with
`scripts/gate-pr`, and the local evidence alone suffices: no approval-time CI run. The PR
merges with `--match-head-commit`. Leads run it and report it in the approval request; the
manager re-runs it or checks the evidence before approving. A slice with Linux-only code or
tests (signals, rlimits, `/proc`, the sandbox) also needs `scripts/gate-linux <head-sha> test`
on the same head, its result line in the PR (M4/09; aarch64 only, so an x86_64-specific
difference waits for CI). Approvals and reviews are unchanged. Remove this paragraph when CI
works again.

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
- Spawns one `lead` subagent per slice with: the slice (or milestone row), relevant
  ARCHITECTURE sections, the latest handoff, the binding criteria and the next free D-number
  (`scripts/next-decision`; parallel leads get different numbers, and the manager re-runs it
  before approving a PR that adds a decision). Parallel leads only for independent work that touches different
  crates.
- On a handoff (or a lead that died): updates `PLAN.md`, spawns a fresh lead from the
  handoff.
- Escalates to you: any "open" decision in ARCHITECTURE.md, cross-milestone design changes,
  anything that would spend API money.
- **Keeps working without asking** (user, 2026-11-20): routine steps inside these rules (starting
  the next slice or milestone, rotating leads, approving and merging, checkpoint
  PRs) need no go-ahead from the user. Only the must-wait items in `docs/owner-questions.md`
  wait for the user.
- **Owner questions** go to `docs/owner-questions.md`, not only to chat, because the user is not
  always available. Reversible decisions inside the rules are made provisionally and logged
  there; hard ones get research from a lead or subagent first. The file lists what must always
  wait for the user (spend, credentials, terms, big downloads, weakening safety rules).
- **Checkpoints, so the manager can be compacted or cleared.** The manager updates
  `docs/handoffs/manager.md` once per milestone and at compaction checkpoints, not after every
  merge (A4). At a checkpoint it makes sure everything that exists only in its conversation is
  in the repo: `docs/handoffs/manager.md`, `docs/owner-questions.md`, `PLAN.md`,
  `ARCHITECTURE.md`. Once those are merged to `main` (handoff-only PRs merge on green CI), the
  manager ends its message with "Safe to compact." The user aims to keep the
  manager's context under ~40%; the manager cannot see that percentage, so it checkpoints often
  rather than waiting to be asked. After a compact or clear, the manager rereads
  `docs/handoffs/manager.md` and `docs/owner-questions.md` first.
- **Orchestration notes:** anything that worked badly or well about this setup goes to
  `docs/orchestration-notes.md` for a later review with the user. Notes ride in the next PR
  that touches docs (often the slice's own PR), not in a PR of their own.

### Lead (subagent, one per slice, replaceable)
- Splits the milestone into slices (one PR each, independently testable) and writes specs
  from `docs/slices/TEMPLATE.md`. **Size target (A9):** about 400 production lines, excluding
  tests and docs. Plan hardening (limits, DoS bounds, review-driven fixes that are known up
  front) as its own slice from the start, as M3/05a and 05b did.
- Classifies each slice in its spec (code or docs; paper semantics or money; sandbox, generated
  code, network, secrets, money or `unsafe`), which picks the reviewers (see Reviewers).
- Per slice: create worktree + branch → spawn `implementer` → (hook guarantees `gate test`
  passed) → push, open PR → spawn the slice's reviewers in parallel right away (they start
  after the implementer's local `gate test`, not after CI) → triage → send evidenced findings
  back → when findings are resolved: commit the slice handoff on the branch, merge the latest `main` in, run `scripts/gate-pr <n> full`
  on that head and start the approval-time CI run (Gates) → ask the manager to approve (PR link,
  full head SHA, gate comment and CI run, acceptance-criteria mapping, review outcome) → the
  exact head merges only after approval (`scripts/merge-pr <n> <full-sha>`).
- Writes a handoff after every slice and **commits it on the feature branch before the
  approval request**, so it merges with the slice (A4). If the head changes in the approval
  round, the lead updates the handoff in the same push.
- **Context budget.** A lead lives for **one slice** (two at most for tiny ones). After
  the slice merges (its handoff with it), the lead reports "ready to rotate" and stops;
  the manager spawns a fresh lead from the milestone's latest handoff. A lead whose context is
  still large mid-slice says so, writes an interim handoff and asks to rotate. Rotation is cheap
  because the handoff, the spec and the PR hold the state.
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
- **Matrix by slice type (A1).** The lead records the slice's classification in the spec; the
  manager can add reviewers.

| Reviewer | Looks for | When | Model |
|---|---|---|---|
| `reviewer-tests` | Tests that would still pass if the code were wrong; writes a breaking test | every code slice | inherit |
| `reviewer-rust` | API design, errors, ownership/async, perf traps, docs | every code slice | inherit |
| `reviewer-security` | Generated-code sandboxing, secrets, model-output injection, `unsafe` | slices that touch the sandbox, generated code, network, secrets, money or `unsafe` | inherit |
| `reviewer-spec` | Acceptance criteria met; paper semantics preserved (cite section) | slices that implement paper semantics or money rules; otherwise the lead's criteria mapping is enough. Docs and process PRs: as the lead or manager decides | `sonnet` (A7) |

- **Round 2 is targeted.** It runs only the reviewer types that raised a blocker or major in
  round 1, plus `reviewer-tests` when tests changed. Money and security slices keep the full
  round 2 of the types they ran (in M2, round 2 found money bugs). Resume the round-1 reviewers
  with `SendMessage`. Round-2 minors go out as one cleanup push that the lead checks itself.
- **Edits only in a throwaway copy (A2).** A reviewer that edits files (mutants, PoCs) works in
  its own copy of the PR head from `scripts/review-copy <n> <agent>` and never edits, checks out
  or commits in the lead's worktree. In round 2 it mutates only code changed since round 1. Each
  agent keeps its scratch files in a subdirectory named after itself.

Prior art agrees that a single reviewer tends to anchor on one kind of issue. Independent
lenses with fixed checklists get better coverage than more free-form "perspectives".
`reviewer-spec` runs on Sonnet, a different model than the implementer, which keeps it
independent on the highest-stakes slices (M3 sandbox, M4 builder loop). `reviewer-tests` and
`reviewer-security` stay on the inherited model because they find most majors and build PoCs;
`reviewer-rust` stays there too (it found the M3/06 blocker).

## Cost hygiene (agents are on a subscription, but limits still apply)
- Leads and reviewers get the spec + diff, not whole-repo dumps.
- Reviewer models are set in the agent files' frontmatter (table above): only `reviewer-spec`
  is on Sonnet. A mid-tier model is fine for mechanical slices.
- 3 parallel leads is a ceiling, not a target.
