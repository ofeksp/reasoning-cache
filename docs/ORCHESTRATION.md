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
   `[settings]` One exception (user, 2026-11-25; D64): the manager may run `scripts/live-lite`, the
   D62 live-lite run at $0.25 per run under a $10 per UTC month cap across live-lite runs; the
   wrapper reads the key from `.env` itself and refuses anyone the manager lease check refuses
   `[script]`. Leads, implementers and reviewers never run it: the lease check cannot tell the
   manager from its own subagents `[none]`.
6. **The user sees every milestone.** A report page at each milestone end (Milestone end).
   Per-PR decisions stay with the manager.

## Gates
`scripts/gate <level>` is the single source of truth for hooks, CI and agents.

| Level | Adds | When | Enforced by |
|---|---|---|---|
| `fast` | fmt, clippy `-D warnings`, machete | every commit | pre-commit hook |
| `test` | tests and doctests (fakes/replay, no network); `scripts/tests/*.test.sh` and hook tests against fakes, in a bounded parallel pool; about 5-7 min (tooling/03) | implementer done; every push (except `merge-pr --update`'s own push, Hooks) | `SubagentStop` hook (implementer, checks the pass stamp), pre-push hook |
| `full` | e2e on replayed fixtures, `arc-cli` without the `gemma` feature (D63 h), cargo-deny (first refusing a local version other than the `cargo-deny@<x.y.z>` that `ci.yml` pins; tooling/04 A7), gitleaks full history, release build | every code PR, on its exact head, at merge | `scripts/merge-pr`, which runs it before merging |
| `docs` | **not cumulative:** gitleaks full history only | PRs touching only `docs/**`, `**/*.md`, `.claude/agents/**` | `scripts/merge-pr`; `docs.yml` in CI |
| `live` | e2e against the real API, budget-capped (`ARC_BUDGET_USD`, default $5) | only the user, by hand | `ARC_LIVE=1`, denied to agents |
| `live lite` | **not cumulative:** one short call per role on Haiku 5.5, cap `min(ARC_BUDGET_USD, $0.25)`, per-call token and cost report (D62) | only the user, by hand | `ARC_LIVE=1`, denied to agents (the `scripts/gate live` deny covers it) |
| `scripts/live-lite` | the `live lite` run started by the manager (D64): key read from `.env` by the wrapper only, allowlisted environment, clean tree on `origin/main`, cap $0.25 per run and $10 per UTC month across live-lite runs (from the budget ledger), one run at a time | the manager, when it wants the check | `[script]` caps, lock, lease check, tree and key rules; `[none]` leads, implementers and reviewers never run it (they share the manager's session identity) |

**Merging.** `scripts/merge-pr <n> <full-sha>` checks that the PR head is still that SHA, runs
`scripts/gate-pr <n> full` (`docs` for a docs-only PR) on it in a clean worktree (posting the
result as a PR comment, with the gate's per-phase times), and merges with `--match-head-commit` only if
the gate passed. It is the
only way PRs merge (settings deny a direct `gh pr merge`; there is no branch protection), and it
refuses a code PR whose head doesn't contain the latest `main`, before and after the gate run, so
the gated tree is the tree that lands. `[script]` A gate comment posted by anyone else is not
evidence. **The manager merges with `scripts/merge-pr --update <n> <full-sha>`** (tooling/03, owner
decision O1 (d); plain `merge-pr` when the head already contains `main`): it merges the latest
`origin/main` into the approved head in a throwaway worktree as the repository's git user, pushes
that update commit only if the PR branch is still exactly the approved head (a lease; never forced
past another push, no tags), then gates and merges exactly that head. A docs-only PR gets no update
commit (plain `merge-pr`). A conflict stops it with the paths (the lead merges `main` in by hand);
if `main` moves before or during the gate it updates and gates again, at most
`MERGE_PR_UPDATE_TRIES` (3) attempts; a head moved by anyone else stops it. After the merge it also
frees the target/ of worktrees at the approved head. Its own push skips the pre-push `gate test`
(Hooks); the `gate fast` it runs instead builds cold in the throwaway worktree, outside the gate
slots but with a slot's job cap (about 1-2 min of clippy, on every update attempt).
Standing exception to "the manager merges": a PR that only touches `docs/handoffs/` and/or appends
to `docs/orchestration-notes.md` may be merged by its lead through `merge-pr`; it tells the manager.

**CI (Actions minutes are scarce; every local run is on macOS).**
- `ci.yml` runs only when started: `gh workflow run ci.yml --ref <branch>`, once per code PR at
  approval time, on a head that already includes the latest `main`. Docs-only PRs run `docs.yml`.
- Cap 1,500 min/month, warning at 1,200 (`scripts/ci-usage`, checked at each milestone end).
  From 1,200 on, the CI run happens only for slices with platform-specific (Linux) tests.
- **Temporary (user, 2026-11-21): Actions is down** until the monthly minutes reset. Merge on
  `merge-pr`'s local gate alone. A slice with Linux-only code or tests (signals, rlimits,
  `/proc`, the sandbox) also needs `scripts/gate-linux <head-sha>` on the same head (Lima VM,
  aarch64, so an x86_64-only difference waits for CI), its result line in the PR. Its default
  level `linux` builds and tests only the crates with Linux-only code (`linux_crates` in
  `scripts/gate`); use level `test` when the slice changes Linux behaviour elsewhere.
  `scripts/gate-linux --help` has the details. Delete this item when CI works again.
- **Linux cross-check (no VM):** on macOS, `gate fast` also runs clippy for
  `x86_64-unknown-linux-gnu` over the workspace, so Linux-only code at least compiles and lints
  before any VM run. It needs `zig` (`scripts/bootstrap.sh` installs it) as the C cross compiler.
  Code under `cfg(target_os = "linux")` belongs in a `linux_crates` crate, as a thin layer over
  plain functions that the macOS tests cover (e.g. `rss::parse_stat`).

**Hooks** (block with exit 2, so the agent sees the output and keeps working):
- `SubagentStop` (implementer): passes at once when the working tree has a matching pass stamp
  (the pre-push hook's rule, `gate_stamp_matches` in `scripts/lib/gate-lib.sh`); otherwise it
  blocks with "run `scripts/gate test` in the background, wait for it, stop again". It never runs
  the gate itself: a queued 5-7 min gate would hit the hook timeout, and a killed hook lets the
  agent stop unchecked. A second stop after a block is let through (pre-push and `merge-pr` are
  the backstop).
- `PreToolUse` (Bash): `.claude/hooks/no-verify-hook.sh` refuses git commands that skip hooks
  (`--no-verify`, `-n` on commit, `core.hooksPath`, `SKIP=`, `commit-tree`, `.git/hooks`, ...).
  The check is textual: a commit message mentioning them is refused too (use `git commit -F`).
  Edit files that contain these strings with Write/Edit, not inline shell text.
- **Pass stamp:** a passing `gate test` stamps the working tree's hash; the pre-push hook skips
  the gate when the pushed tree matches. Commit what you tested and push; don't re-run by hand.
- **Pre-push** (tooling/04 A2) is git's own hook, installed by `scripts/install-hooks` (run by
  `scripts/bootstrap.sh`; re-run it after any `prek install` with other hook types): it hands
  `scripts/pre-push-gate` every pushed ref (git's stdin), and no file pattern decides whether it
  runs. prek installs only the pre-commit stage (a hook runner hands a hook only the first pushed
  ref). A checkout whose `scripts/pre-push-gate` predates that interface refuses the push. No
  ref lines (everything up to date) means nothing to check. Each pushed branch ref is judged by
  its net change, `git diff --name-only --no-renames <base>...<new>`: a missing local
  `<remote>/main` (a push to a URL included) or a git error means "needs gate test"; else base is
  the remote's old head when it is a local ancestor, else `<remote>/main`. Empty or docs-only
  (`docs/**`, `**/*.md`, `.claude/agents/**`) needs nothing; tags and deletions need nothing. A ref
  that needs `gate test` passes on a matching pass stamp; else, when the working tree (tracked and
  untracked, minus ignored) is that ref's tree, `gate test` runs once, through the slot queue like
  any other run (no time limit unless `GATE_SLOT_WAIT` is set), and the push goes through only if
  the working tree is still that tree afterwards; else the push is refused, naming every such ref:
  push it from a worktree where it is checked out. **Until `scripts/install-hooks` runs on a
  machine the multi-ref dodge stays open there:** its prek-installed pre-push hook runs the same
  script (the transitional `gate-test` entry of `.pre-commit-config.yaml`) for the first pushed
  ref only, with a warning, basing a new branch on `<remote>/main`; `merge-pr`'s `gate full` is the
  backstop. **`merge-pr --update` skip** (tooling/03,
  owner decision O1 (d)): for `merge-pr --update`'s own push of its update commit the hook runs
  `gate fast` instead of `gate test`, says so with the SHA and writes no stamp, only when all hold:
  a one-shot authorisation from that `merge-pr` run (`MERGE_PR_UPDATE_AUTH`, a file in a
  `merge-pr-auth.*` dir, owned, not a symlink) names exactly this SHA, previous remote head and
  branch (read from the push's single ref line; a push of more than one ref is never its push), and the `merge-pr` process it names is alive and an ancestor of the hook (only then is it
  used up, so a leftover variable or file authorises nothing); and the pushed commit has exactly two
  parents, the remote branch head first and the remote's live `main` (`git ls-remote`, not the
  local `origin/main` ref) or an ancestor of it second, with the conflict-free merge of the two as
  its tree. Anything else runs `gate test`. This guards against accidents, not against a same-user
  agent forging it (such an agent can forge a pass stamp too): the guarantee is that the head is
  never merged without `gate full` passing on it. `[hook]`

**Running gates on one machine** (slice tooling/01; mechanism and lock order in
`scripts/lib/gate-lib.sh`). None of this applies when `CI` is set.
- **`gate test` takes about 5-7 minutes** (tooling/03: the Wasm compiler stack is optimised in
  the dev/test profile, script tests run in a bounded pool; each run prints its per-phase times and
  a summary). Agents run it in the background (Bash with
  `run_in_background`) and wait for its completion notification instead of polling or re-running.
- **Slots.** `gate test|full|live` holds one of `GATE_SLOTS` (default 2, 1..64) machine-wide slots
  for the whole run. When all are busy it waits, printing the holders (pid, worktree, level, start
  time; a held slot with no live recorded holder shows as "starting") at once and every 30 s.
  Lock files: `${XDG_CACHE_HOME:-~/.cache}/reasoning-cache/gate-slots/slot-<i>` (a relative
  `XDG_CACHE_HOME` is ignored, as the XDG spec says); each holds the
  record (`pid=… level=… worktree=…`) of the last gate that took it. A `kill -9`'d gate leaves its
  record behind, so a record is current only if that pid is alive; a waiter's listing does that
  check for you. `GATE_SLOT_WAIT=<s>` bounds the wait (exit 75 with "busy, rerun"; `0` = fail at
  once; the wait never overshoots it); unset waits without limit. A slot is freed as
  soon as its gate dies, even by `kill -9`, and processes the gate left behind don't keep it; the
  dead gate's remaining phases don't start (each phase checks that the slot holder lives). A
  gate inside a gate that holds a slot (same physical slot directory, and that gate's pid,
  `GATE_SLOT_OWNER`, still alive) takes no second slot; a process that outlived its gate queues
  normally. `fast`, `docs`, `linux` and `--stamp-key` never take one. Waiters are not served in
  order.
- **Cap.** While holding a slot, cargo build jobs, nextest test threads and doctest threads
  (`CARGO_BUILD_JOBS`, `NEXTEST_TEST_THREADS`, `RUST_TEST_THREADS`) default to
  `max(1, ncpu / GATE_SLOTS)`; values the caller set are kept. `GATE_SLOTS` is read per gate, so
  every gate on the machine should use the same value.
- **Disk floor.** Once the slot is held and before any cargo call (with the slot's descriptor
  already closed, so a hung `df` of a killed gate does not keep the slot), `gate test|full|live` refuses
  (exit 1) when the filesystem of the cargo target dir (`CARGO_TARGET_DIR`, else
  `CARGO_BUILD_TARGET_DIR`, else `target`, or its nearest existing parent) has less than
  `GATE_MIN_FREE_GB` (default 30) free, naming what to delete (finished worktrees' `target/`, the
  gate-pr target). If `df` fails, it warns and builds.
- **gate-pr target lock.** With `GATE_PR_TARGET_DIR` (opt-in; `merge-pr` leaves it unset, so merge gates build cold: owner,
  2026-11-23), `gate-pr` holds
  the lock `<dir>.lock` (`<dir>` resolved to its physical path, which is also where the gate
  builds, cargo's build dir included, so a symlinked or trailing-slash alias is the same lock)
  from before the head is checked out (cargo decides freshness by mtime, so sources checked out
  while another run builds could look older than its artifacts) until its gate and every process
  the gate started
  are gone; a second run on the same target waits without limit and prints the holder (PR, pid,
  start time, whether that pid is alive) at once and every 30 s. The PR comment and the "head
  moved" check run after the lock is released. Lock order: target lock, then slot. Known gap: a
  hand-run gate with `CARGO_TARGET_DIR` set to the shared target takes no target lock.
  `gate-pr` runs write no pass stamp. Without `GATE_PR_TARGET_DIR` the gate builds in the
  throwaway worktree's own `target/` (the caller's `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`
  and `CARGO_BUILD_BUILD_DIR` are ignored). A `[build] target-dir` in a cargo config is not read
  (the repo has none). When the gate finds no free slot within `GATE_SLOT_WAIT` (exit 75),
  `gate-pr` posts nothing and exits 75 ("not run, busy, rerun"), and `merge-pr` passes the 75
  through without merging: that says nothing about the head.
- Malformed `GATE_SLOTS`, `GATE_SLOT_WAIT`, `GATE_MIN_FREE_GB` or `GATE_LINUX_MIN_FREE_GB` exit
  64 (the last two: up to 9 digits). An empty value counts as unset.
- **Build folders (tooling/02).** `merge-pr`, after a successful merge, deletes the `target/` of
  every linked worktree whose HEAD is the merged SHA (any local branch or detached; its own included)
  and the PR's review copies (`clean-targets --after-merge`; a failure there is only reported).
  `scripts/clean-targets [--dry-run] [--days 7] [--gate-pr-cap-gb 20]` deletes the `target/` of
  linked worktrees that are merged (gh: a merged PR whose head commit is exactly the worktree's
  HEAD, which is in `origin/main`, whatever the local branch is called), finished (tooling/04 A1,
  reason `in origin/main`: HEAD contained in `origin/main`, ancestor or equal, and the worktree
  clean: nothing modified, staged or untracked outside ignored files, no rebase, merge,
  cherry-pick, revert or bisect in progress, not `git worktree lock`ed; any branch, PR or none;
  needs the fresh fetch, not gh. Accepted cost: a worktree just created at `origin/main` whose
  `target/` has been quiet for `CLEAN_RECENT_MIN` minutes matches too, and its `target/`, a cache,
  may go before work starts), gone (the branch tracked
  its own name on `origin`, which is now deleted) or idle for `--days`; review copies (made by
  `review-copy`: `.review-head`, no `.git`, not a worktree) of merged or closed PRs or idle ones;
  dead `gate-pr` leftovers (marked by gate-pr's `.alive`); and empties the gate-pr target above
  the cap. It lists stale worktrees and never removes one, nor the main checkout's target, nor a
  target that git tracks files in or that a cargo config (in the worktree or a parent dir) may
  move. Anything in use is skipped with the reason: a cargo build lock held, a live gate's slot
  naming it, the gate-pr target lock or a live `gate-pr`'s `.alive` lock, a process with its cwd
  inside, a file written in the last `CLEAN_RECENT_MIN` (15) minutes. A deletion renames the dir
  aside under its locks first, so a build that starts meanwhile gets a fresh dir. Merged/finished/
  gone/closed need a fresh `fetch --prune` (merged and closed also `gh`); without them those deletions are skipped and it exits 1.
  Never run it while a slice task is running (the in-use rule is a backstop, not a licence).
  `gate-pr` and review copies build without incremental data; dev builds carry line tables only
  (dependencies none). The featureless `cargo test -p arc-host --doc` step (D26) stays, so
  wasmtime/cranelift are still built twice for tests (B8 not achieved without crate changes; about
  25 s of a cold gate, tooling/03 item 6).
- **gate-linux time limit.** The whole guest side of a run (lock wait, checkout, gate) runs under a
  supervisor that stops every process of the run (descendants, their process groups, the session)
  when the host side exits, and the gate under one that does the same after `GATE_LINUX_TIMEOUT`
  seconds (default 5400; a FAIL naming the limit), so `~/.cache/gate-linux.lock` is never held by
  an orphan and a dead host's queued run never touches the checkout.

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
   on the first such slice; keep or drop it in `docs/orchestration-notes.md`.) Commit the spec on
   the slice branch and open the slice PR, so spec comments and markers have a home.
2. **Spec review.** One `reviewer-spec` run on the committed spec alone (no code yet), against
   `docs/ARCHITECTURE.md` and the paper: a prescribed mechanism, an unbounded exclusion, a
   criterion that can't be tested, missing validation rules, scope creep. On one-way-door slices
   also `scripts/codex-review spec <path> <full-sha>` on the same commit. The lead fixes what has
   evidence; no second round. The spec records the path, SHA and both outcomes.
3. **Implement.** Spawn `implementer` in the foreground with worktree isolation, on its own branch,
   with the PR number and an assignment token (`r1`); it pushes `HEAD:<slice-branch>` (the lead's
   worktree holds the slice branch). Tests first; the
   `SubagentStop` hook blocks the first stop that lacks a passing `gate test` stamp for the working
   tree; a second stop is let through, so the hard guarantee is the pre-push hook and `merge-pr`
   `[hook]`. Its last act is the PR comment `ready <full-sha> <token>`.
4. **Review.** When `scripts/wait-pr <n> --ready <token>` prints the head, spawn the slice's
   reviewers at that SHA in parallel, in one message (matrix below): each brief carries the SHA
   wait-pr printed, and reviewers pass it to `scripts/review-copy <n> <agent> <sha>`, which refuses
   a moved head. Run `scripts/codex-review pr <n> --head <sha> --comment` next to them. Don't wait
   for CI.
5. **Triage.** Every confirmed finding gets a disposition. Fix it in this slice if the diff
   introduced it, the spec's criteria cover it, or the diff newly reaches it; on money and sandbox
   slices fix every confirmed blocker and major. Otherwise propose a deferral in the PR (the
   finding, why it is out of scope, the slice or milestone that will touch that code); the
   manager records accepted ones in `docs/PLAN.md`, Follow-ups. `[none]` Send fixes to the
   implementer (resume it with `SendMessage` and a new token, saying whether it must pull first).
   Round 2 is targeted (Reviewers). Round-2 minors go out as one cleanup push the lead checks
   itself. If round-2 majors land where round-1 majors were, stop fixing: write down the
   assumption both fixes shared and check it against the spec, then amend the spec (within the
   lead's authority) or escalate.
6. **Finish.** Commit the slice handoff (`docs/handoffs/TEMPLATE.md`) on the branch, merge `main`
   in only to resolve conflicts (and after a `merge-pr --update` conflict refusal; bringing a branch
   up to date is `merge-pr --update`'s job, and its update commit needs no handoff change), start the approval-time CI run if required (Gates), and end the turn with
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
- Wait for an implementer (spawn or `SendMessage` resume) with `scripts/wait-pr <n> --ready
  <token>` in the foreground: one call ≤ 170 s, exit 8 means call again (`--help` has the rest).
  The marker means its gate passed on that head; still wait for its completion notification
  before ending your turn. A foreground command over 180 s is moved to the background.
- Keep your context small: implementers and reviewers return ~15-line summaries; full reports
  go to the PR description and PR comments. Have a subagent read large diffs or logs.
- If context grows large mid-slice, write an interim handoff and ask to be replaced.
- New decision numbers come from the brief or `scripts/next-decision`. Never resolve an "open"
  decision in ARCHITECTURE.md; escalate it with options.
- Never write production code. Questions for the user go through the manager.
- Add to `docs/orchestration-notes.md` only when something should change (what happened, the
  suggested change), in the slice PR.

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
  `deny.toml`, ARCHITECTURE rows match the claims), and security sign-off where the matrix
  requires it. If the PR adds a decision, it re-runs `scripts/next-decision` to rule out a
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
   `gpt-6.2-astra`; user, 2026-11-22) run at the same commit. Codex findings are candidates: a
   Claude reviewer or the manager confirms each against the code before it counts. Blockers and
   majors become a fix slice before the milestone closes; minors stay in the review triage, and
   the report names only those that change a decision for the user. The review also goes through `docs/PLAN.md`, Follow-ups: security
   or money items, and items the next milestone builds on, become a fix slice before the next
   milestone starts; the rest stay, tagged with the milestone that will touch that code.
2. **Report.** Write `docs/milestones/M<n>.md` from `docs/milestones/TEMPLATE.md` and commit the
   draft. Run `scripts/codex-review attention M<n> docs/milestones/M<n>.md <sha>` on it; the
   manager checks each item and fixes the text for the ones that hold (zero is fine; there is no
   separate Attention section since 2026-11-24). The report is for the owner: decisions, data
   flow, bets, money and the next milestone's spec questions (shape agreed with the user on
   2026-11-24, see the template). Publish it as a private Artifact page (keep the same file path,
   so it updates in place), and put the link in the PLAN row and `manager.md`. The "Try it" part
   shows real command output (tests or the CLI on replayed fixtures), not a description.
3. **Tell the user** in one short message: the link and the alignment questions. Then start the
   next milestone. Wait only if an alignment question is a must-wait item, or the user asked to
   be consulted first. Answers (in chat or as comments on the page) go into the repo.
4. Checkpoint (`manager.md`, `scripts/ci-usage`), and free disk: `scripts/clean-targets --dry-run`,
   then `scripts/clean-targets` when no slice task is running (never during one). Decide on the
   stale worktrees it lists (remove them by hand with `git worktree remove`).

## Reviewers
Fresh context, spec + diff only (not the implementer's reasoning). Each posts its full report as
one PR comment (`gh pr comment <n> --body-file -`) and returns ≤ ~15 lines: counts by severity,
one line per blocker/major (file:line, problem, proof level), the comment URL. Minors stay in the comment. The headline severity equals
the worst finding.

| Reviewer | Looks for | When | Model |
|---|---|---|---|
| `reviewer-spec` | the spec before code (step 2); criteria met and paper semantics preserved | every spec; diffs of slices with paper semantics or money rules | `sonnet` (`inherit` for the integration review) |
| `reviewer-tests` | tests that pass when the code is wrong; starts from `scripts/mutants <n>` survivors | every code slice | inherit |
| `reviewer-rust` | API design, errors, ownership/async, perf traps, docs | every code slice | inherit |
| `reviewer-security` | sandboxing of generated code, secrets, model-output injection, `unsafe` | slices touching the sandbox, generated code, network, secrets, money or `unsafe` | inherit |
| Codex (`scripts/codex-review`) | a second vendor's read: bugs, paper drift, sandbox/money holes, with the paper text in spec, draft and milestone modes | round 1 of every code slice (`pr <n> --head <sha> --comment`, by the lead); spec review and a draft on one-way-door slices; every milestone end (code, then Attention) | `gpt-6.2-astra` (ChatGPT plan quota, not the API budget) |

- The lead records the classification (and so the reviewers) in the spec; the manager can add
  reviewers.
- **Codex is evidence, not a reviewer of record.** It runs read-only in a fresh worktree without
  `.env` and posts nothing itself; the script secret-scans its report and posts only if the head
  did not move. Its findings are *cited* or *walked*: the lead triages them like a mutant
  survivor, confirming with code or a test, or dismissing with a reason in the PR. It never runs
  in tests or gates, and it is not a round-2 reviewer. Exit 75 means the plan quota ran out: say
  so in the PR and go on without it. If that keeps happening, the manager limits it to money,
  sandbox, generated-code and secrets slices plus slices over ~300 production lines, and records
  that in `manager.md`.
- **Round 2** runs only the types that raised a blocker or major, plus `reviewer-tests` when tests
  changed (`MUTANTS_ONLY` = the files changed since round 1). Money and security slices keep the
  full round 2 of the types they ran. Resume round-1 reviewers with `SendMessage`.
- **Edits only in a copy.** A reviewer that edits (PoCs, scratch tests) uses
  `scripts/review-copy <n> <agent> <sha>` (the SHA from the lead's brief), never the lead's
  worktree, with scratch files in a subdirectory named after itself.

## Cost hygiene
Agents run on the user's subscription, but limits apply. Leads and reviewers get the spec and the
diff, not the whole repo. Reviewer models are set in the agent files' frontmatter. Three
parallel leads is a ceiling, not a target.
