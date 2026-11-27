# Orchestration notes

Observations about how the agent setup works in practice, for a later review with the user
(see "Planned review" below). Anyone (manager, leads) may append. One bullet per observation:
what happened, why it matters, and a suggested change if there is one. Keep it factual.

## Planned review
The user wants to review the whole history of decisions and conversations later to improve
the orchestration. Sources for that review:
- this file and `docs/owner-questions.md`;
- decisions in `docs/ARCHITECTURE.md`, handoffs in `docs/handoffs/`, PR descriptions and
  review threads on GitHub;
- raw session transcripts (local only, not in git) under
  `~/.claude/projects/-Users-ofeks-dev-reasoning-cache/` (`*.jsonl`), including the lead
  sessions. They are large; a lead or subagent should mine them, not the manager directly.

## Observations (2026-11-20)
- **Agent teams are unavailable in the desktop app.** Leads run as separate app sessions with
  their own worktrees, talking to the manager by session message. Works, but messages can be
  queued while a session is mid-turn, and there is no shared task list.
- **Decision-number collisions.** Two PRs nearly claimed the same `D` number. Fix in use:
  check `main` and open PRs before claiming. Possible improvement: a tiny "claimed numbers"
  list in `docs/handoffs/manager.md` (done) or a script that lists them.
- **Per-user memory vs repo.** The user wants all knowledge in the repo, so every session
  sees it. Rule added to `CLAUDE.md`.
- **Mutation-testing reviewers edit the worktree.** The M2 lead had to hold fixes until the
  tests reviewer finished, because it mutates files in the same worktree the implementer
  uses. Suggestion: reviewers that mutate code run in their own worktree (`isolation:
  worktree`) or on a copy.
- **Reviewer severity calibration.** A spec reviewer's headline said "one blocker-level gap"
  while all its findings were minor. Suggestion: reviewer prompts require the headline
  severity to equal the worst finding.
- **Tool-version drift between local and CI.** cargo-deny 0.22.0 locally vs 0.21.0 in CI gave
  different verdicts on the same tree. Suggestion: pin every gate tool's version in one place
  used by both `scripts/gate` and CI.
- **Env-var escape hatches around safety limits.** Round-2 security review found that
  `ARC_PRICES_PATH` and `ARC_LEDGER_PATH` let an agent bypass the budget cap without editing
  code. Lesson for specs: safety limits get no env-var overrides; test injection goes through
  crate-private constructors.
- **Manager context growth.** The manager's context fills with lead reports. Fix in use: the
  checkpoint rule in `docs/ORCHESTRATION.md` (manager section) and `docs/handoffs/manager.md`.
- **(M2 lead) Reviewers in the implementer's worktree race with fixes.** `reviewer-tests` mutates code
  in the same worktree the implementer edits; a security reviewer running in parallel saw a live
  mutant and flagged it as an uncommitted change. Worked around by sending fixes only after the
  mutation reviewer finished. Suggestion: give mutation reviewers their own throwaway worktree.
- **(M2 lead) Round 2 kept finding real money bugs.** In slices 02 and 03 the second review round
  (adversarial upper-bound / env-bypass / mutation passes) found issues round 1 missed: cap bypasses
  via `ARC_LEDGER_PATH`/`ARC_PRICES_PATH`, an opaque-block undercount. For money/security slices, a
  targeted adversarial round 2 is worth its cost.
- **(M2 lead) The ~400-line target didn't hold for security-heavy slices** (02 ≈ 490, 03 ≈ 860,
  06 ≈ 830 production lines), almost all from review-required hardening. Splitting after review costs
  more than it saves; better to plan hardening as its own slice up front.
- **(M2 lead) Decision numbers collided twice** (D23, D25) across parallel leads. Checking open PRs as
  well as `main` before claiming helped; a reserved range per milestone would avoid it.
- **Lead context growth (user, 2026-11-20).** The M2 lead passed 500K tokens of context after
  several slices of full reviewer reports and diffs. Changes: one lead session per slice with
  rotation from the handoff, reviewers post full reports as PR comments and return short
  summaries, implementers return short summaries (`docs/ORCHESTRATION.md`, agent files).
- **(M3 lead, 01b) Platform-specific tests can only run on CI.** The Linux-only memory-limit and
  SIGXCPU tests had never run when the PR first went up (all local runs are macOS). The first CI run
  failed: Linux sends SIGKILL when the soft and hard CPU limits are equal. A cancelled run also hid
  whether the memory test passed, so approval required a CI run in which that test was shown to run.
  For security slices, the brief should name platform-specific tests and require CI evidence of each.
- **(M3 lead, 01b) A security round 2 that re-runs its own reproductions is worth it.** It confirmed
  both round-1 mediums were fixed. It also found a public extension API (`with_attribute`) that
  would accept `cfg_attr`; that was fixed after the security round with a refusal and a test, and the
  manager accepted it without a third look because it only tightens the API. Mutation-based test
  review found two more gaps that no reviewer had flagged.
- **(M3 lead, 01b) Short reviewer summaries kept the lead small.** Reviewers posted full reports as PR
  comments and returned summaries of about 15 lines. The whole slice (2 rounds, 4 reviewers, 3 CI
  fixes) stayed well within one lead session.
- **Finished leads keep waking up (2026-11-20).** Late notifications from reviewer subagents that
  finished long ago wake lead sessions after their slice merged (M1, M2 and M3/01b leads all did).
  Each wake-up is a turn, so the app refuses to archive the session while it runs, and the lead
  reports "waiting on the user" with stale state (the M1 lead still said M3 waited on D5). Ideas
  for the review: leads end with no reviewer still running, archive right after "ready to
  rotate", or the user turns on auto-archive when a session's PR closes.
- **(M3 lead, 02) The security reviewer found a DoS class the spec missed.** Excluding host-import time
  from the guest-time budget (D29) made cheap `load`/`store` loops unbounded. Reproducing it (6.77 GB,
  11 min CPU) made the fix uncontroversial. Specs that exclude something from a budget should name
  what bounds it instead.
- **(M3 lead, 02) Mutation-based test review keeps paying off.** Round 1 found 3 untested limits;
  round 2 killed 49 of 52 mutants and pointed at the 2 survivors with ready-made tests, which were
  added without a third review round.
- **(M3 lead, 02) The lead should not keep the slice branch checked out.** The implementer's isolated
  worktree couldn't check out the branch the lead had pushed the spec to, so it used a differently
  named local branch. That worked, but it was confusing.
- **(M3 lead, 02) A local `--no-verify` commit slipped through.** The implementer made one by mistake
  and reset it before pushing. CLAUDE.md forbids `--no-verify` even locally, but nothing enforces it
  until push or CI. Candidate guard: a `PreToolUse` Bash hook, or a settings `deny` rule on
  `git commit*--no-verify*` / `git push*--no-verify*` (and `-n` for commit). Needs the owner's OK,
  since it changes settings.
- **(M3 lead, 02) Bad manager id in the lead brief.** The brief named a manager session id that no
  longer existed, and the approval request bounced ("session not found"). It reached the manager via
  the parent session. Leads should reply to the `from` attribute of the manager's latest message, or
  to `parent`, rather than an id copied into a brief.
- **Rotation stalls over Remote Control (2026-11-21).** A lead's "ready to rotate" arrives as a
  session message, and on such a turn the app refuses to start the next lead while the user is
  on Remote Control (it refused at both the 01b→02 and 02→03 rotations). The next lead waits for
  the user's next message. Ideas for the review: start the next slice's lead at the manager's
  approval turn when that is a user turn, or let a lead run two consecutive slices when the
  user is away.
- **Leads moved to subagents (2026-11-21).** The app's docs have no setting that allows starting
  sessions on turns another session triggered; nested subagents are documented (three levels by
  default) and a two-level test worked here. From M3/04, leads are background subagents and talk
  to the manager by ending their turn. To watch in the review: whether the manager's context
  grows from lead reports, and whether the user misses steering leads directly.
- **(M3 lead, 03) Resuming the same reviewers for round 2 was cheap and focused.** Sending the
  round-1 reviewers the delta via SendMessage, so they kept their context, made round 2 fast
  (spec in 45 s, rust in about 1 min). The tests and security reviewers re-ran their own mutants
  and repro against the fix.
- **(M3 lead, 03) The manager added conditions mid-review, and that worked.** Conditions arrived
  while round 1 was running: the cross-instance memory test plus a mutation proof, and the D26
  amendment terms. Forwarding them to the implementer at once kept it to two rounds. Pre-agreeing
  "mutation-confirmed" as the bar for binding tests would remove the back-and-forth.
- **(M3 lead, 04) The lead ended its turn while its implementer still ran in the background, so the
  implementer's report went to the manager instead.** Lesson: run the implementer in the
  foreground, and don't end the turn while any subagent runs. A `SendMessage` resume also runs in
  the background: keep the turn alive by polling the branch head or PR checks in short foreground
  loops until the implementer's report arrives.
- **(M3 lead, 05a) Starting reviewers while CI ran worked well.** The implementer's local `gate test` had already passed, and CI's `gate full` takes 13–24 min. All four reviewers finished before or around CI. Reviewing a diff that CI later fails costs a re-review, but that risk is small once `gate test` passes. The mutation-based tests reviewer was the only one that found majors, both in slice 04 and in this one.
- **(M3 lead, 05b) Mutation and exploit evidence again carried the review.** The tests reviewer found all 4 round-1 majors by applying mutations that survived. The security reviewer turned the rust reviewer's "uncharged refusal" finding into a measured PoC, which made triage obvious. Sending round-2 minors as a docs/tests-only cleanup, checked by the lead from a diff stat plus one read of the changed test, avoided a third review round.
- **(M3 lead, 06) A lead-written spec check was the round-1 blocker.** The spec prescribed `Handle::try_current()` to detect misuse, which also rejected the documented `spawn_blocking` usage; all four reviewers caught it independently. Specs should state the intended behaviour and leave the mechanism to the implementer. Running reviewers while CI ran and batching each round into one push (Actions minutes) both worked.
- **(Orchestration review lead) A transcript condenser made the history review cheap.** A small throwaway script turned each `.jsonl` into one line per event (time, kind, 160 characters, idle gaps marked), so nine parallel read-only readers covered about 130 MB of transcripts in 2–3 min each, at 90–170k tokens per reader, and returned 25-line findings. Worth keeping a copy in `scripts/` if this review repeats.
- **(Orchestration review apply lead) The hook-skip guard also guards its own edits.** Once
  #73 merged, the `PreToolUse` hook refused a Bash heredoc that edited the hook's own test
  cases, because the text mentioned the flag. Edit such files with the Write/Edit tools or a
  script file, not inline shell text. Also: editing `scripts/gate` while a gate run is in
  progress breaks that run (bash reads the script lazily), so don't edit a script that is
  running.
- **(M4 lead, 01) Validation-heavy slices overshoot the size target.** M4/01 (B's phases 1–4)
  came out at ~1,160 production lines against ~400: doc comments, prompt text and validation
  rules, a third of them added in review (id pattern, Cf characters, objects-only, problem cap).
  Specs that parse model output should list such rules up front and size for them. Polling the
  PR head with `gh pr view --json headRefOid` worked where a shell loop over remote refs was
  refused by the isolated-worktree check.
- M4/02 (lead): a manager message arrived mid-slice with an owner answer (Q5) to record in the
  slice PR; committing it from the lead's detached worktree and pushing `HEAD:<branch>` while
  the implementer held the branch worked, but the implementer then had to `git pull` before its
  fixes. Telling it explicitly in the resume message avoided a rejected push. `gh pr view
  --json headRefOid` prints a long `gh event listen` hint on stderr each poll; add `2>/dev/null`.
- M4/03a (lead): splitting slice 03 up front (03a/03b) kept the PR reviewable, but 03a still
  came out at ~670 code-only lines against ~450 (+120 in review: fail-fast checks, caps measured
  on escaped text, 03b-readiness API changes). Reviewer-tests' mutation-survivor lists with
  ready-made killing tests were the most efficient findings to hand back. The implementer cannot
  check out a branch the lead's worktree holds; working on its own branch and pushing
  `HEAD:<branch>` worked. A comment-count poll keyed on `createdAt` silently never matched
  (timestamp format); polling `.comments|length` worked.
- M4/08 (lead, subagent): a worktree-isolated lead cannot poll the branch with `git` in a
  loop or `git -C` (refused as "too complex"); `gh api repos/<o>/<r>/branches/<b> --jq
  .commit.sha` works. Implementer resumes twice ended "waiting on background work" (a
  `Monitor`) before pushing; saying "don't end your turn while waiting" in the resume fixed it.
  The planted-environment criterion ("before or after the config") was stronger than option C
  needs and cost a review round; specs for security slices should state the trust boundary.
- M4/03b (lead): a spec that names one allowed API addition ("only `search` in arc-host") made
  three reviewers flag the review-driven `derive(Clone)`; specs should say "additive registry
  API only" instead. Merging main mid-review surfaced new error variants (slice 08) that only
  the catch-all classified; all four round-2 reviewers caught it independently. Polling the PR
  head SHA is a poor signal for a resumed implementer that pushes before its gate finishes; its
  completion notification is the reliable one.
- M4/09 (implementer): the Lima VM `ebpf` made the first Linux evidence possible during the
  Actions outage. Its first run of `main` found three test failures (isolation tests: gcc's
  `collect2` could not find `ld` on the fixed `PATH`; the memory-limit test: aarch64 rustc
  aborts with "LLVM ERROR: out of memory" instead of E0080) and a umask problem (Ubuntu's
  `umask 002` makes tempdirs and rustup installs group writable) that macOS never shows.
  `scripts/gate-linux <sha> test` is the repeatable form.
- M4/09 (review round 1): the first `scripts/gate-linux` shared one guest checkout with no
  lock, so a concurrent run could switch the tree mid-gate and PASS a SHA it never tested, and
  it would `git init` + `clean -ffd` any existing directory it was pointed at. Fixed: `flock`
  in the guest across checkout, gate and a post-gate HEAD/clean re-check; only a checkout it
  created (or explicitly adopted) is reused; the VM is not stopped while another run holds the
  lock.
- M4/03c (2026-11-22): in a worktree-isolated lead, `gh api repos/.../git/ref/heads/<b>`,
  `git -C <worktree> ...` and commands combining a heredoc with git are refused by the isolation
  check ("too complex to verify"); `gh pr view <n> --json headRefOid` and plain single git
  commands work. A round-1 spec amendment (accepting a bound the spec reviewer judged
  acceptable) kept the slice to two rounds; all four reviewers independently found the cap's
  two sources of truth, which a spec line ("the cap lives in one place") would have prevented.
- M4/04 (lead, 2026-11-22): the paper isn't in the repo, so each lead re-fetches it. A
  `web-fetch` subagent on the arXiv HTML gave an accurate section summary in one minute. A
  short `docs/paper-notes.md` holding the paper's construction and invocation details would
  save that fetch and stop leads working from memory. Polling a PR with `gh pr view` prints a
  long `gh event listen` hint on stderr every 10 s; redirect stderr in poll loops.
- M4/05 (lead, 2026-11-22): the spec proposed an unsigned manifest trusted by directory
  ownership; the security reviewer's PoC (swapped component, re-pinned digest) showed that
  ownership says who copied a store, not who built it, and the fix (HMAC with a per-user key)
  nearly doubled the slice (~400 → ~768 lines). Lesson: for a trust boundary, the spec should
  name the attacker's write access (copied/untarred files, fixtures) up front, not only the
  file owner. The resumed implementer pushed before its final gate ended twice; polling the
  task output for `end_turn` together with the branch head worked reliably.

- M4/13 (2026-11-22): under load the flaky `do_guest_time_is_shared` failed first in five
  `scripts/mutants` runs and stopped the test run before the relevant tests, so five mutants were
  counted "caught" by the wrong test (one was really a survivor). Also, `MUTANTS_ONLY` is read as a
  regex, so a space-separated file list (as ORCHESTRATION.md's wording suggests) matches nothing
  useful. Suggested change: run mutant tests with `--no-fail-fast` (or skip the known timing
  tests) in `scripts/mutants`, and document `MUTANTS_ONLY` as an alternation regex.

- M4/14 (2026-11-23): agents of different sessions share the session scratchpad. reviewer-tests'
  write to `report.md` was refused and `gh pr comment --body-file` then posted another session's
  file of the same name (the #103 security review) on #107. Suggested change: the reviewer agent
  files say to write reports to a uniquely named file inside the reviewer's `scripts/review-copy`
  directory and to check the posted comment's first line.

- Manager entry point and parallel managers (2026-11-23, side session): the manager had no entry
  point (leads have `lead.md`) and nothing stopped two sessions from both acting as manager, each
  owning `PLAN.md`/`manager.md`, picking the next slice and counting its own 3-lead cap. Checked
  options: sub-managers as subagents fit the 3-level nesting limit, but an interactive subagent
  waits for its children (one turn for hours, no user steering) and adds a layer that does the same
  job; peer managers per track work only with a machine-wide lead budget, a merge lock and separate
  D-ranges, and buy no throughput while 3 leads already fill the 2 gate slots (load ~18 on 12
  cores, 3–8 h per code slice). Change made: `/manager` skill, `scripts/manager-lease` (per-track
  lease, one track `main`), `scripts/manager-status`. Revisit peer tracks only for a CPU-light
  second track (design review, reports).

- quality/06 (2026-11-24): an implementer's hand mutant of `scripts/clean-targets` (waiter end
  conditions removed) leaked an orphan process that outlived its test; other slices' merge gates
  running `clean-targets.test.sh` matched it through a machine-wide `pgrep -f` suffix pattern and
  failed (#121, #123). Fixed in #124 (tests scope to their own PIDs, EXIT trap kills leftovers).
  Suggested change: the implementer and reviewer agent files say that after a hand mutant of a
  shared script they kill every process under their scratch dirs and check none is left (`pgrep`
  on the dir) before running anything else; script tests never match processes machine-wide.
- **(quality/05 lead) Reviewers must not touch the lead's worktree's branch.** In quality/07 a
  resumed reviewer switched branches in the lead's worktree and left it detached. Suggested
  change: the reviewer agent files say "never `git switch`/`checkout`/`reset`/`stash` in a
  worktree you did not create; read other revisions with `git show <sha>:<path>` or work in a
  `scripts/review-copy`", and the lead checks `git status` and the branch before every push.
- **(M4/15 lead) The note above recurred.** During slice 15b's spec review (a read-only
  `reviewer-spec` briefed with `git show <sha>:<path>`), the lead's worktree was found detached
  at `origin/main` (reflog: "checkout: moving from m4/15b-phase3-checks to origin/main"). No work
  was lost because everything was pushed. The agent-file change suggested above is still open;
  until then, leads should check the branch before every commit.
- **(M5/03 lead) An implementer's `pkill -f gate` killed another PR's merge gate.** While
  clearing its own stuck push in PR #152, the implementer ran `pkill -f gate`, which matched a
  concurrent `scripts/gate-pr 148 full` run (merge-pr restarted it 9 minutes later). Suggested
  change: deny `pkill`/`killall` with a pattern in `.claude/settings.json` for agents, and say in
  `.claude/agents/implementer.md` that an agent kills only the PIDs it started itself.
- **(M5/03 lead) Implementers stop before their background gate finishes.** In both PRs of
  M5/03 the implementer ended its turn with "waiting for the gate notification" three times;
  the lead had to resume it each time. The `SubagentStop` hook lets the second stop through.
  Suggested change: the implementer brief (or agent file) says to wait for the gate in the
  foreground with a bounded loop on the stamp, not to end the turn while it runs.

- **(tooling/07 lead, 2026-11-27) The disk floor stops implementers mid-slice.** The r3 implementer's
  `gate test` refused at 29 GB free (floor 30) and it stopped without a marker, because
  `clean-targets` is forbidden while slices run. The lead freed the `target/` of its own two finished
  implementer worktrees by hand (idle, `lsof` empty; 11 GB) and resumed it. Suggested change: let a
  lead free the `target/` of its own finished implementer worktrees (or give `clean-targets` a
  `--worktree <path>` mode for exactly that), and have the manager run `clean-targets` when
  `scripts/manager-status` shows free space near the floor.
