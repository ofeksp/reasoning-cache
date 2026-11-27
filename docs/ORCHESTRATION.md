# Agent orchestration

The rules as they stand. Why they are this way and how they changed: `docs/orchestration-review.md`
(reviews, history) and `docs/orchestration-notes.md` (observations). Don't copy rules from here
into other files; point here.

```
user
 ├─ discussion sessions   any number of app sessions: talk ideas through, hand them over as docs/proposals/
 └─ manager      main Claude Code session: owns PLAN.md, approves and merges, reports each milestone
     └─ lead     background subagent (`lead`), one per slice, own worktree
         ├─ implementer   foreground nested subagent, own worktree
         └─ reviewers     foreground nested subagents, in parallel; edit only in a `scripts/review-copy` copy
```

Subagents nest up to three levels below the main session (`CLAUDE_CODE_MAX_SUBAGENT_SPAWN_DEPTH`).
A lead runs as an app session only when the user asks to steer one; it is started on a user turn
and follows the same rules.

A tag after a rule names what enforces it: `[hook]`, `[script]`, `[settings]`, or `[none]` (only
the agents' judgement). A rule that keeps being broken with `[none]` is the next one to script.

## Principles
1. **Files are the memory.** `docs/PLAN.md`, `docs/slices/<m>/`, `docs/handoffs/`,
   `docs/milestones/`, branches and PRs. Any agent can be replaced from these alone.
2. **Scripts decide, models judge.** What a script can check, a script checks (Gates,
   `scripts/mutants`). Reviewers see only diffs that pass `gate test` and never comment on
   formatting, lint or failing tests.
3. **Specs before code, and the spec is reviewed before code.** Reviews check the spec, not taste.
4. **Evidence or drop it.** Every finding states its proof level: *cited* (file:line or paper
   section), *walked* (the failure traced step by step from an input), *ran* (a failing test,
   surviving mutant or PoC, with the command, its output and the revision), or *reproduced* (the
   real CLI or an e2e). Proof and severity are independent. A blocker or major needs *ran*, or the
   reason it can't be run (API design, doc drift, paper semantics, a read-only reviewer such as
   Codex); the lead can have a reviewer confirm it in a `scripts/review-copy`. At most 2 review
   rounds; then the lead decides or escalates. `[none]`
5. **Money is the user's.** No `scripts/gate live` and nothing that calls the paid API unless the
   user asked in that session. Settings deny `ARC_LIVE=1`; the budget guard enforces the cap.
   `[settings]` One exception (D64): the manager may run `scripts/live-lite` without asking, the
   D62 live-lite run at $0.25 per run under a $10 per UTC month cap across live-lite runs; the
   wrapper reads the key from `.env` itself, so the key never reaches the agent's shell, and
   refuses anyone the manager lease check refuses `[script]`. Leads, implementers and reviewers
   never run it: the lease check cannot tell the manager from its own subagents `[none]`.
6. **The user sees every milestone.** A report page at each milestone end (Milestone end).
   Per-PR decisions stay with the manager.

## Gates
`scripts/gate <level>` is the single source of truth for hooks, CI and agents.

| Level | Adds | When | Enforced by |
|---|---|---|---|
| `fast` | fmt, clippy `-D warnings`, machete, Linux cross-clippy on macOS | every commit | pre-commit hook |
| `test` | tests and doctests (fakes/replay, no network); `scripts/tests/*.test.sh` and hook tests against fakes; about 5-7 min | implementer done; every push (Hooks) | `SubagentStop` hook (implementer, checks the pass stamp), pre-push hook |
| `full` | e2e on replayed fixtures, `arc-cli` without the `gemma` feature (D63 h), cargo-deny (at the version `ci.yml` pins), gitleaks full history, release build | every code PR, on its exact head, at merge | `scripts/merge-pr`, which runs it before merging |
| `docs` | **not cumulative:** gitleaks full history only | PRs touching only `docs/**`, `**/*.md`, `.claude/agents/**` | `scripts/merge-pr` (`docs.yml` in CI only by hand) |
| `live` | e2e against the real API, budget-capped (`ARC_BUDGET_USD`, default $5) | only the user, by hand | `ARC_LIVE=1`, denied to agents |
| `live lite` | **not cumulative:** one short call per role on Haiku 5.5, cap `min(ARC_BUDGET_USD, $0.25)`, per-call token and cost report (D62) | the user by hand; the manager only through `scripts/live-lite` (Principle 5) | `ARC_LIVE=1`, denied to agents (the `scripts/gate live` deny covers it) |
| `scripts/live-lite` | the `live lite` run for the manager (D64): key read from `.env` by the wrapper only, allowlisted environment, clean tree on `origin/main`, the Principle 5 caps (from the budget ledger), one run at a time | the manager, when it wants the check | `[script]` caps, lock, lease check, tree and key rules; `[none]` no subagent runs it |
| `scripts/mark-ready` | posts the implementer's marker `ready <full-sha> <token>` on the PR, only when the tree is clean, a `gate test` pass stamp matches it and the PR head is HEAD; never runs the gate or pushes | the implementer's last act on a finished assignment (Slice cycle, step 3) | `[script]` stamp, clean tree, PR head and token checks |
| `scripts/propose-pr` | hands one `docs/proposals/` file to the manager as a docs-only PR from a throwaway worktree, merged through `merge-pr` (`gate docs`) | a discussion session's `/propose` | `[script]` file, branch and merge checks |

**Merging.** PRs merge only through `scripts/merge-pr`; settings deny a direct `gh pr merge`
`[script]`. `scripts/merge-pr <n> <full-sha>` checks that the head is still that SHA, runs
`scripts/gate-pr <n> full` (`docs` for a docs-only PR) on it in a clean worktree, posts the result
on the PR and merges exactly that head only if the gate passed; it refuses a code PR whose head
doesn't contain the latest `main`. A gate comment posted by anyone else is not evidence.
**The manager merges with `scripts/merge-pr --update <n> <full-sha>`** (plain `merge-pr` when the
head already contains `main`): it merges the latest `main` into the approved head, pushes that
update commit (never over anyone else's push), then gates and merges it, updating again if `main`
moves meanwhile. A conflict stops it with the paths (the lead merges `main` in by hand); a head
moved by anyone else stops it. After a merge it frees the `target/` of worktrees at the merged
head. Details: the header of `scripts/merge-pr`.
Standing exception to "the manager merges": a PR that only touches `docs/handoffs/` and/or appends
to `docs/orchestration-notes.md` may be merged by its lead through `merge-pr`; it tells the manager.

**CI (Actions minutes are scarce; every local run is on macOS).**
- `ci.yml` runs only when started: `gh workflow run ci.yml --ref <branch>`, once per code PR at
  approval time, on a head that already includes the latest `main`. Docs-only PRs run no CI:
  `merge-pr` runs `gate docs` on their head; `docs.yml` runs only by hand (`workflow_dispatch`).
- Cap 1,500 min/month, warning at 1,200 (`scripts/ci-usage`, checked at each milestone end).
  From 1,200 on, the CI run happens only for slices with platform-specific (Linux) tests.
- **Linux.** On macOS, `gate fast` also runs clippy for `x86_64-unknown-linux-gnu` over the
  workspace (needs `zig`, which `scripts/bootstrap.sh` installs), so Linux-only code at least
  compiles and lints. Code under `cfg(target_os = "linux")` belongs in a `linux_crates` crate
  (`scripts/gate`), as a thin layer over plain functions that the macOS tests cover (e.g.
  `rss::parse_stat`). `scripts/gate-linux <head-sha>` runs the Linux gate in a local VM
  (aarch64, so an x86_64-only difference waits for CI): useful before the CI run on a slice with
  Linux-only code or tests (signals, rlimits, `/proc`, the sandbox), and the Linux evidence in
  place of CI when Actions is unavailable, with its result line in the PR. Its `--help` has the
  levels.

**Hooks** (block with exit 2, so the agent sees the output and keeps working):
- `SubagentStop` (implementer): blocks the first stop unless a passing `gate test` stamp matches
  the working tree, saying "run `scripts/gate test` in the background, wait for it, stop again".
  A second stop is let through; pre-push and `merge-pr` are the backstop. `[hook]`
- `PreToolUse` (Bash): `.claude/hooks/no-verify-hook.sh` refuses git commands that skip hooks
  (`--no-verify`, `-n` on commit, `core.hooksPath`, `SKIP=`, `commit-tree`, `.git/hooks`, ...).
  The check is textual: a commit message mentioning them is refused too (use `git commit -F`).
  Edit files that contain these strings with Write/Edit, not inline shell text. `[hook]`
- `PostToolUse` (every tool): `scripts/context-budget --hook` tells a subagent its context size
  at the Context budget levels; it never blocks. `[hook]`
- **Pass stamp and pre-push.** A passing `gate test` stamps the working tree; commit what you
  tested and push, don't re-run it by hand. The pre-push hook (git's own, installed by
  `scripts/install-hooks`, which `scripts/bootstrap.sh` runs; re-run it after any `prek install`)
  judges each pushed branch by its net change: docs-only (`docs/**`, `**/*.md`,
  `.claude/agents/**`), tags and deletions need nothing. Otherwise a matching stamp passes; else
  `gate test` runs if the working tree is that branch's tree; else the push is refused: push from
  the worktree where the branch is checked out. `merge-pr --update`'s own push of its update
  commit runs `gate fast` instead (`gate full` runs on that head before the merge). Rules: the
  header of `scripts/pre-push-gate`. `[hook]`

**Running gates on one machine** (none of it applies when `CI` is set; mechanism and every knob:
the headers of `scripts/gate` and `scripts/lib/gate-lib.sh`).
- **`gate test` takes about 5-7 minutes.** Run it in the background (Bash with
  `run_in_background`) and wait for its completion notification instead of polling or
  re-running. `[none]`
- **Slots.** `gate test|full|live` holds one of `GATE_SLOTS` (default 2) machine-wide slots for
  the whole run, and build and test threads are capped to its share of the CPUs. When all slots
  are busy it waits, printing the holders (pid, worktree, level, start time) at once and every
  30 s. `GATE_SLOT_WAIT=<s>` bounds the wait: exit 75, "busy, rerun", which says nothing about the
  code (`gate-pr` then posts nothing and `merge-pr` merges nothing). `fast`, `docs` and `linux`
  take no slot. `[script]`
- **Disk floor.** `gate test|full|live` refuses (exit 1) when the cargo target dir's filesystem
  has less than `GATE_MIN_FREE_GB` (default 30) free, naming what to delete: finished worktrees'
  `target/`, old review copies, the gate-pr target (`scripts/clean-targets` does all three).
  `[script]`
- **Build folders.** After a merge `merge-pr` deletes the `target/` of worktrees at the merged
  head and the PR's review copies. `scripts/clean-targets` (`--dry-run` first) frees the rest and
  skips anything in use, but never run it while a slice task is running: the in-use check is a
  backstop, not a licence (the manager runs it at milestone end). `[none]`

## Slice cycle (the lead)
1. **Spec.** First lead of a milestone: split it into slices in `docs/slices/<m>/README.md`.
   Every slice: `docs/slices/<m>/<nn>-<name>.md` from `docs/slices/TEMPLATE.md` (classification,
   reviewers, about 400 production lines, behaviour not mechanism, bounds, platform tests, and
   every validation rule for parsing model output listed up front). Hardening known up front
   is its own slice. **One-way doors** (a trust boundary, WIT or on-disk formats, an "open"
   decision, or a slice the lead calls hard): before writing the spec, commit a short brief and get
   two independent drafts from it, `scripts/codex-review draft <brief> <sha>` and one Claude agent;
   pick a base, fold in the rest, and record the alternatives in the spec. Drafts are input: the
   lead owns the landed text, and an "open" decision still goes to the owner with options. (Trial
   on the first such slice; keep or drop it in `docs/orchestration-notes.md`.) **Size for the
   context budget:** a slice whose first build would not fit in ~300k context (Context budget) is
   split before review, as M5 was into a/b/c. A first build reached a median 295k after ~300
   turns at about 400 production lines (2026-11-26), so a slice well over ~400 production lines,
   or one touching many large files, is split; the spec's Size line says why it fits. Commit the spec on
   the slice branch and open the slice PR, so spec comments and markers have a home.
2. **Spec review.** One `reviewer-spec` run on the committed spec alone (no code yet), against
   `docs/ARCHITECTURE.md` and the paper: a prescribed mechanism, an unbounded exclusion, a
   criterion that can't be tested, missing validation rules, scope creep. On one-way-door slices
   also `scripts/codex-review spec <path> <full-sha>` on the same commit. The lead fixes what has
   evidence; no second round. The spec records the path, SHA and both outcomes.
3. **Implement.** Spawn `implementer` in the foreground with worktree isolation, on its own branch,
   with the PR number and an assignment token (`r1`); it pushes `HEAD:<slice-branch>` (the lead's
   worktree holds the slice branch). A token is `r<round>` with an optional letter for a further
   assignment in the same round (a hand-off successor: `r1a`); `scripts/mark-ready` and
   `scripts/wait-pr --ready` accept exactly `^r[0-9]+[a-z]?$` `[script]`. Tests first; the
   `SubagentStop` hook blocks the first stop that lacks a passing `gate test` stamp for the working
   tree; a second stop is let through, so the hard guarantee is the pre-push hook and `merge-pr`
   `[hook]`. Its last act on a finished assignment is `scripts/mark-ready <n> <token>`, which
   posts the marker `ready <full-sha> <token>` only after checking the pass stamp, the clean tree
   and the PR head. The one other way an assignment ends is a hand-off report at the context
   threshold (Context budget), with no marker. Every later assignment (fix rounds, a hand-off)
   goes to a fresh implementer the same way, save the one resume step 5 allows.
   **Codex before `ready`.** Once its `gate test` passed and its head is pushed, every
   assignment runs `scripts/codex-review pr <n> --head <pushed-sha> --comment` once before
   `mark-ready`, in the background, and waits for it (`CODEX_REVIEW_TIMEOUT` caps it, default
   30 min), capturing its stdout and stderr in its own worktree's `/.scratch/` (Lead mechanics,
   scratch files). Rounds: round 1 is every assignment before the first review; fix round *k* is every
   assignment after review round *k*. A fix-round assignment adds `--since <reviewed-head>`, the
   head review round *k* reviewed, which every fix brief names; a round-1 assignment (a round-1
   hand-off successor included) runs the full-diff form, and its brief names no `--since`. It
   fixes the findings it agrees with (each fix passes `gate test` and is pushed) and does not run
   Codex again on that assignment. The PR description's **"Codex before ready"** section gets one
   entry per token, naming the token and the round: the reviewed SHA and the comment's link (or
   "not posted", why, and the local report path), then every finding as *fixed* (the commit) or
   *rejected* (a concrete reason: code or test evidence, or why it is out of scope); no findings
   is a valid entry. Codex never blocks `ready`: exit 75 is written there as "Codex quota
   exhausted (exit 75)", a time-out (exit 124) or any other failure with its exit code, and the
   implementer goes on to `mark-ready`. No retries, save one run without `--since` when `--since`
   is refused (e.g. the reviewed head is no longer an ancestor after a rebase, or `main`'s later
   changes conflict with it). `[none]`
4. **Review.** When `scripts/wait-pr <n> --ready <token>` prints the head, spawn the slice's
   reviewers at that SHA in parallel, in one message (matrix below): each brief carries the SHA
   wait-pr printed, and reviewers pass it to `scripts/review-copy <n> <agent> <sha>`, which refuses
   a moved head. Run `scripts/codex-review pr <n> --head <sha> --comment` (full diff) next to
   them. When the implementer already ran Codex on that head with the same focus (here and in
   round 2, Reviewers), the saved report is reused: the independent read of that head is then
   the Claude reviewers' and the triage of the rejected pre-`ready` findings (step 5). Exit 75,
   124 or any other failure of the lead's run: say so in the PR with the exit code and go on
   without it. `[none]` Don't wait for CI.
5. **Triage.** Every confirmed finding gets a disposition. Fix it in this slice if the diff
   introduced it, the spec's criteria cover it, or the diff newly reaches it; on money and sandbox
   slices fix every confirmed blocker and major. Otherwise propose a deferral in the PR (the
   finding, why it is out of scope, the slice or milestone that will touch that code); the
   manager records accepted ones in `docs/PLAN.md`, Follow-ups. `[none]` Triage covers the
   implementer's pre-`ready` Codex findings (step 3): every *rejected* one is checked like any
   other finding (confirm and fix, or dismiss with its reason in the PR) and listed, with the
   source "Codex (pre-ready)", in the lead's triage comment on the PR (its table of findings and
   dispositions); *fixed* ones need only the review of their head. `[none]` The triage comment
   starts with `## Lead triage` and its table has exactly the header row
   `| # | Source | Finding | Disposition |`; each Source cell names the sources as
   `<type> <id>`, comma-separated (`rust m1, Codex B4, Codex (pre-ready) #2`), and each
   Disposition cell starts with `fix`, `dismiss` or `defer` (`scripts/agent-stats` counts
   findings by source from these tables; other rows are skipped). `[none]` Send fixes to a
   **fresh** implementer (step 3: new worktree, new token; Context budget), briefed with the
   spec, the PR number and the reviewed head SHA (its `--since`), the triaged findings with
   dispositions, and the PR's "Notes for the next implementer". Resume the previous implementer with `SendMessage` only if it stopped before
   its own `gate test` pass or `mark-ready` marker on that assignment and not because of the context
   budget (it was below ~250k, checked with `scripts/context-budget <id>`); one that handed off at
   the threshold is never resumed. `[none]` Round 2 is targeted (Reviewers). Round-2 minors go out as one cleanup push the lead checks
   itself. If round-2 majors land where round-1 majors were, stop fixing: write down the
   assumption both fixes shared and check it against the spec, then amend the spec (within the
   lead's authority) or escalate.
6. **Finish.** Commit the slice handoff (`docs/handoffs/TEMPLATE.md`) on the branch. Merge `main`
   in only to resolve conflicts (including after a `merge-pr --update` conflict refusal), or to
   bring the branch up to date right before an approval-time CI run that Gates requires;
   otherwise bringing a branch up to date is `merge-pr --update`'s job, and its update commit
   needs no handoff change. Start that CI run if required (Gates), and end the turn with
   the approval request: PR link, full head SHA, criteria → code + test mapping, review outcome,
   CI run if any. The lead is then done: the manager merges, and resumes the lead only if the
   merge gate fails or changes are needed. If the head changes after that, the lead updates the
   committed handoff in the same push.

**Lead mechanics.**
- Talk to the manager only by ending the turn with a short report (≤ ~15 lines): approval
  request, question, or interim handoff. Never end a turn while one of your subagents still runs.
  (An app-session lead replies to the `from` attribute of the manager's latest message instead.)
- Don't wait idle for an answer if other slice work can proceed. Implementers and reviewers
  spawn nothing.
- Wait for an implementer (a fresh spawn, or a resume where step 5 allows one) with `scripts/wait-pr <n> --ready
  <token>` in the foreground: one call ≤ 170 s, exit 8 means call again (`--help` has the rest).
  The marker means its gate passed on that head; still wait for its completion notification
  before ending your turn. An implementer that hands off at the context threshold posts no
  marker: when its completion notification arrives without one, read its report (Context budget,
  Hand-off at the threshold) instead of calling `wait-pr` again. A foreground command over 180 s is moved to the background.
- Keep your context small: implementers and reviewers return ~15-line summaries; full reports
  go to the PR description and PR comments. Have a subagent read large diffs or logs.
- **Scratch files.** PR body files, an agent's own captures of command output (e.g. a background
  `scripts/codex-review` run's stdout and stderr) and any other file an agent writes to post or
  reread later live in its own worktree's `/.scratch/` directory (gitignored, so `mark-ready`'s
  clean-tree check ignores it, and removed with the worktree), under a name carrying the PR number
  and the token or SHA: `.scratch/pr-231-body-r2.md`, `.scratch/codex-231-r2-<sha12>.out`. Never
  in the session scratchpad, which other agents share (PR #217's body was overwritten there).
  `scripts/codex-review`'s own reports and private failure logs stay where it keeps them (its
  cache dir, mode 600): read them at the printed path, and do not copy failure logs. `[none]`
- At ~300k context (Context budget), once your running subagents finished, write an interim
  handoff and ask to be replaced.
- New decision numbers come from the brief or `scripts/next-decision`. Never resolve an "open"
  decision in ARCHITECTURE.md; escalate it with options.
- Never write production code. Questions for the user go through the manager.
- Add to `docs/orchestration-notes.md` only when something should change (what happened, the
  suggested change), in the slice PR.

## Context budget
Every subagent (implementer, lead, reviewer) stays at about **300k context or below**: it
prepares at ~250k and hands off at ~300k. *Context* is the last API turn's `input_tokens +
cache_read_input_tokens + cache_creation_input_tokens` in the agent's transcript. The manager is
out of scope: it compacts, and its ~40% rule (Manager, Checkpoints) stays.
- **How an agent learns its size.** A `PostToolUse` hook, `scripts/context-budget --hook`, adds
  one line to the agent's context at 250,000 ("finish the current step, write notes, prepare to
  hand off"), at 300,000 ("hand off now") and again every further 50,000, once per level per
  agent. It never blocks, and it is silent in the main session. The levels can be changed with
  `ARC_CTX_WARN`, `ARC_CTX_HANDOFF` and `ARC_CTX_STEP` (`--help`); the settings entry sets
  none. `[hook]`
- **How a parent learns a child's size.** `scripts/context-budget <agent-id>` (the id is in the
  Agent result) prints `current`, `peak` and `turns`; `--transcript <path>` reads one file, and
  with no argument it reads the subagent whose worktree is the current directory (a lead's own
  peak). The handoff records each implementer assignment's peak and the lead's own
  (`docs/handoffs/TEMPLATE.md`). `[script]`
- **Hand-off at the threshold.** An implementer finishes its current small step, updates the PR's
  "Notes for the next implementer", then either pushes (only a tree that passed `gate test`) or
  makes a local commit on its worktree branch (the pre-commit `gate fast` passes; never
  `--no-verify`, never a push of a failing tree). It ends with a handoff report: PR, pushed head
  or local commit SHA, its worktree path, what is left. That report, not `scripts/mark-ready`,
  ends the assignment: no marker for unfinished work. A Codex run in flight (Slice cycle, step 3)
  is never left behind: the implementer waits for it and records it in the PR's "Codex before
  ready" section before its report; a successor in the same round (round 1 or fix round *k*, as
  step 3 defines them) reads that section (not the report) and runs Codex only if no entry
  names a run for that round. `[none]`
  When the `SubagentStop` hook blocks that first stop (no pass stamp), it stops again at once
  without running the gate; the second stop is let through (Hooks). Worktrees share one object
  store, so the lead checks the SHA resolves (`git cat-file -e <sha>`) and spawns a fresh
  implementer (Slice cycle, step 5) from the handoff report and the notes. A lead, after its
  running subagents finished, writes an interim handoff and asks the manager to be replaced
  (Lead mechanics). A reviewer posts its report with what it has, says what it did not cover,
  and stops. `[none]`
- **A fresh worktree per implementer.** A fix-round implementer gets its own worktree, like
  round 1: the round-1 worktree may be gone (removed when its agent ended, or its `target/`
  freed by `scripts/clean-targets` once `origin/main` contains it and it is idle), and two
  worktrees sharing one target dir is outside the gate's target lock (one target dir per worktree,
  `scripts/gate-pr` header). Accepted costs: a cold first build (minutes) and one more `target/`
  on disk until `clean-targets` frees it; the disk floor (`GATE_MIN_FREE_GB`) still guards the
  gate.
- **If the hook line never reaches agents** (to be confirmed once after this rule's merge), the
  lead runs `scripts/context-budget <id>` on its implementer when it waits on it, the manager on
  its leads, and the manager opens a follow-up.
- **Re-measure.** After two code slices under these rules, the manager re-measures subagent peaks
  from their transcripts with `scripts/agent-stats` (`--pr` for those slices, or `--compare`
  around the rule's merge date, Milestone end step 4) and notes the result in `docs/orchestration-notes.md`. `[none]`

## Manager
- **One manager per track; one track today (`main`).** A session becomes the manager with
  `/manager` (`.claude/skills/manager/SKILL.md`): it takes the track's lease
  (`scripts/manager-lease acquire`), reads the files below and runs `scripts/manager-status`. A
  second session asking for a held lease is refused (exit 3) and asks the user; `--take-over` only
  on the user's say-so. Before spawning, approving, merging or editing `PLAN.md`/`manager.md`, the
  manager runs `scripts/manager-lease check`: it stops if another session holds the lease (exit 4)
  and acquires it again if nobody does (exit 5). `[script]` for the
  lease, `[none]` for honouring it. More tracks would also need a machine-wide lead budget and a
  merge lock (the 2 gate slots are the bottleneck, not manager attention), so don't open one
  without changing these rules first.
- Owns `docs/PLAN.md`; never writes production code. Responsible for the code and the PRs.
- **Spawns one lead per slice** (`subagent_type: "lead"`, `isolation: "worktree"`, background).
  Brief: the slice or milestone row, the relevant ARCHITECTURE sections, the latest handoff, the
  binding criteria, the next free D-number (`scripts/next-decision`; parallel leads get different
  numbers). Parallel leads only for work in different crates; 3 at most. A lost lead is
  replaced from the latest handoff and the open PR.
- **Watches leads.** After spawning a lead, (re)start one background `scripts/watch-leads` with
  every active assignment (`<label>=pr:<n>@<start>` or `branch:<b>`; the list lives in
  `manager.md`, and `scripts/manager-status` prints it with the PRs it no longer matches). It is silent while leads show activity. Exit 10 lists overdue leads: inspect each
  (PR, branch, task output) before replacing it; after inspecting an overdue lead that is fine,
  restart with `--ack <label>`. Exit 11 is a monitoring failure, not a stuck lead. Restart it
  after every exit. `[script]`
- **Approves by merging.** `scripts/pr-check <n>` gathers the facts. The manager checks the
  criteria mapping, that every confirmed finding has a disposition (fixed, or a deferral it
  accepts and records in `docs/PLAN.md`, Follow-ups), the diff (production
  `unwrap`/`expect`/`panic!`/`unsafe`/`#[allow`, deps via `[workspace.dependencies]`,
  `deny.toml`, ARCHITECTURE rows match the claims), the approval-time CI run where Gates requires
  one, and security sign-off where the matrix requires it. If the PR adds a decision, it re-runs `scripts/next-decision` to rule out a
  collision. Then it runs `scripts/merge-pr --update <n> <full-sha>` in the background and updates
  `PLAN.md`. A failed gate goes back to the lead. Don't answer a lead notification that asks for nothing.
  When a sixth follow-up opens mid-milestone, schedule a cleanup slice right away.
- **Keeps working without asking**: next slice, next milestone, merges, checkpoints. Only the
  must-wait items in `docs/owner-questions.md` wait for the user. Reversible decisions inside the
  rules are made and logged there as `decided-provisionally`.
- **Escalates**: "open" decisions, cross-milestone design changes, anything that spends money.
- **Checkpoints**: updates `docs/handoffs/manager.md` at each milestone end and before a
  compaction (the user keeps the manager under ~40% context, which the manager can't see, so it
  checkpoints often rather than waiting to be asked), makes sure nothing lives only in its conversation, and once that is on `main`
  ends its message with "Safe to compact." After a compact it runs `/manager` again first.

## Discussion sessions
Every session that holds no manager lease and was not spawned as a lead, implementer or reviewer.
Any number may run; they only read, so they cost little machine time. Their rules are in
`CLAUDE.md` (Sessions that aren't the manager).
- **Handoff is a file.** An idea the user wants built becomes `docs/proposals/<date>-<slug>.md`
  (`docs/proposals/README.md`: format, statuses), written with `/propose`
  (`.claude/skills/propose/`), merged by the writing session through `merge-pr` (gate `docs`,
  standing approval), then announced to the manager in one short message (the lease record names
  the manager's app session). `[none]`
- **The user's decisions are quoted, not summarised.** The proposal lists them with dates. A
  proposal is not the user's approval for anything reserved to the user: the manager confirms
  those with the user directly.
- **The manager triages** proposals at its start and at each checkpoint (`scripts/manager-status`
  lists `proposed` ones; `[script]`): accept (a `PLAN.md` row or slice, and the status line names
  it), `needs-user` (parked in `docs/owner-questions.md` with what is needed), or decline with the
  reason. It sets the status in its `PLAN.md` PR. An accepted proposal is input to the lead's
  spec, not the spec.
- A discussion session changes code or rules only when the user asks it to in that session; the
  change then goes through a PR the manager approves like any other.

## Milestone end (the manager)
After the milestone's last slice merges:
1. **Integration review.** Fresh-context reviewers read the whole milestone's code at `main` (not
   a diff) against the paper sections and the PLAN row it implements: `reviewer-spec` with the
   inherited model (Agent `model` override), plus `reviewer-security` if the milestone touched a
   security area, plus the cross-vendor `scripts/codex-review milestone M<n>` (Codex CLI,
   `gpt-6.2-astra`) run at the same commit. Codex findings are candidates: a
   Claude reviewer or the manager confirms each against the code before it counts. Blockers and
   majors become a fix slice before the milestone closes; minors stay in the review triage, and
   the report names only those that change a decision for the user. The review also goes through `docs/PLAN.md`, Follow-ups: security
   or money items, and items the next milestone builds on, become a fix slice before the next
   milestone starts; the rest stay, tagged with the milestone that will touch that code.
2. **Report.** Write `docs/milestones/M<n>.md` from `docs/milestones/TEMPLATE.md` and commit the
   draft. Run `scripts/codex-review attention M<n> docs/milestones/M<n>.md <sha>` on it; the
   manager checks each item and fixes the text for the ones that hold (zero is fine; there is no
   separate Attention section). The report is for the owner: decisions, data
   flow, bets, money and the next milestone's spec questions (shape agreed with the user,
   see the template). Publish it as a private Artifact page (keep the same file path,
   so it updates in place), and put the link in the PLAN row and `manager.md`. The "Try it" part
   shows real command output (tests or the CLI on replayed fixtures), not a description.
3. **Tell the user** in one short message: the link and the alignment questions. Then start the
   next milestone. Wait only if an alignment question is a must-wait item, or the user asked to
   be consulted first. Answers (in chat or as comments on the page) go into the repo.
4. Checkpoint (`manager.md`, `scripts/ci-usage`), and free disk: `scripts/clean-targets --dry-run`,
   then `scripts/clean-targets` when no slice task is running (never during one). Decide on the
   stale worktrees it lists (remove them by hand with `git worktree remove`). **Stats:** run
   `scripts/agent-stats --since <the milestone's first day>` and put a short summary (peaks per
   role, `ready` markers per PR, last-marker-to-merge minutes, findings per source; its PR totals
   cover code PRs only, the docs and handoff PRs are counted as `other_prs`) into
   `docs/orchestration-notes.md`. The manager also runs it after an orchestration change lands,
   as `scripts/agent-stats --compare <before> <after>` with disjoint ranges (both ends inclusive):
   `<before>` ends the day before the change's merge date and `<after>` starts on it, and notes
   the comparison there. `[none]`

## Reviewers
Fresh context, spec + diff only (not the implementer's reasoning). How a reviewer works, reports
and returns (one PR comment, ≤ ~15 lines back, edits only in a `scripts/review-copy`) is in its
agent file, `.claude/agents/reviewer-*.md`.

| Reviewer | Looks for | When | Model |
|---|---|---|---|
| `reviewer-spec` | the spec before code (step 2); criteria met and paper semantics preserved | every spec; diffs of slices with paper semantics or money rules | `sonnet` (`inherit` for the integration review) |
| `reviewer-tests` | tests that pass when the code is wrong; starts from `scripts/mutants <n>` survivors | every code slice | inherit |
| `reviewer-rust` | API design, errors, ownership/async, perf traps, docs | every code slice | inherit |
| `reviewer-security` | sandboxing of generated code, secrets, model-output injection, `unsafe` | slices touching the sandbox, generated code, network, secrets, money or `unsafe` | inherit |
| Codex (`scripts/codex-review`) | a second vendor's read: bugs, paper drift, sandbox/money holes, with the paper text in spec, draft and milestone modes | before `ready` on every implementer assignment (step 3); every code slice's round 1 (`pr <n> --head <sha> --comment`, full diff) and round 2 (`--since`), by the lead; spec review and a draft on one-way-door slices; every milestone end (code, then Attention) | `gpt-6.2-astra` (ChatGPT plan quota, not the API budget) |

- The lead records the classification (and so the reviewers) in the spec; the manager can add
  reviewers.
- **Codex is evidence, not a reviewer of record.** It runs read-only in a fresh worktree without
  `.env` and posts nothing itself; the script secret-scans its report and posts only if the head
  did not move. Its findings are *cited* or *walked*: the lead triages them like a mutant
  survivor, confirming with code or a test, or dismissing with a reason in the PR. It never runs
  in tests or gates. It runs before `ready` (every implementer assignment, Slice cycle step 3)
  and in rounds 1 and 2 (the lead). Exit 75 means the plan quota ran out: say so in the PR and go
  on without it; a time-out (exit 124) or any other failure likewise, with its exit code. If quota
  exhaustion keeps happening, the manager limits it to money, sandbox, generated-code
  and secrets slices plus slices over ~300 production lines, the pre-`ready` runs first, and
  records that in `manager.md`. `[none]`
- **Re-measure Codex before `ready`.** After the next 5 code slices under step 3's pre-`ready`
  run, the manager compares `ready` markers per code PR and round-2 majors with the 2026-11-26
  baseline (median 3 markers; `docs/proposals/2026-11-26-codex-before-ready.md`), the markers
  measured with `scripts/agent-stats` (`--pr` for those slices; it does not see severities or
  rounds, so round-2 majors are counted from the review comments), and notes the result in
  `docs/orchestration-notes.md`. `[none]`
- **Round 2** runs only the types that raised a blocker or major, plus `reviewer-tests` when tests
  changed (`MUTANTS_ONLY` = the files changed since round 1). Money and security slices keep the
  full round 2 of the types they ran. Resume round-1 reviewers with `SendMessage`, unless one is
  past ~250k context (`scripts/context-budget <id>`, Context budget): spawn a fresh one instead.
  Next to them the lead runs `scripts/codex-review pr <n> --head <sha> --since <round-1 ready
  head> --comment` on the round-2 head (once without `--since` if that is refused). If the fix
  implementer already ran that focus on that head, the saved report is reused and the
  independent read is the reviewers' and the triage, as in step 4. The round-2 minors' cleanup
  push gets no lead Codex run. `[none]`

## Cost hygiene
Agents run on the user's subscription, but limits apply. Leads and reviewers get the spec and the
diff, not the whole repo. Reviewer models are set in the agent files' frontmatter. Three
parallel leads is a ceiling, not a target.
