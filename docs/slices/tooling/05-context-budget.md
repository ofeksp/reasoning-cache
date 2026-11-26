# Slice 05: subagent context budget (tooling)

**Branch:** `tooling/05-context-budget` **Depends on:** none (accepted proposal
`docs/proposals/2026-11-26-subagent-context-budget.md`, `docs/PLAN.md` M5 row)
**Classification:** tooling (one hook script with a CLI mode, one added hook entry in
`.claude/settings.json`, rules docs); paper semantics or money: no; sandbox, generated code,
network, secrets, money or `unsafe`: no. The hook reads agent transcripts, which may contain
anything the agent saw, but prints only numbers; it adds a hook and weakens nothing.
**Reviewers:** tests, codex, spec (the rules text against the proposal and the manager's
decisions; no Rust, so no `reviewer-rust`)
**Size:** about 150 lines of shell/Python (script ~110, settings ~10), plus a script test and docs.

**One-way door:** no (rules and a non-blocking hook; all reversible)

## Goal
Keep every subagent (implementer, lead, reviewer) at about 300k context or below (the user's goal,
2026-11-26): fix rounds go to a fresh implementer that starts from written notes, agents are told
their own context size at ~250k and ~300k, and slices are sized for the budget at spec time.

## Paper reference
n/a (orchestration tooling).

## Spike (done by the lead before this spec; evidence goes into the handoff)
Question: can a hook running inside a subagent see that subagent's own usage?
**Answer: yes.** Evidence, Claude Code 2.1.330 (the binary the desktop app runs here):
- *cited*: the common hook-input builder (minified `Ym` in the bundled CLI) returns
  `{session_id, transcript_path, cwd, ..., agent_id: ctx.agentId, agent_type}` and is spread into
  the `PreToolUse`, `PostToolUse` and `PostToolUseFailure` inputs; `SubagentStop` adds
  `agent_transcript_path`. `transcript_path` is the *main* session's transcript; `agent_id` is set
  only inside a subagent.
- *ran*: the subagent transcript is `<dirname(transcript_path)>/<session_id>/subagents/agent-<agent_id>.jsonl`
  (this lead's own: `.../507c19d7-.../subagents/agent-a157ed24e37ac49e4.jsonl`), and its last
  assistant record's `message.usage` gives the context as
  `input_tokens + cache_read_input_tokens + cache_creation_input_tokens` (87,522 at turn 21 of
  this lead), the measure the proposal used.
- Not yet observed: the hook firing live inside a subagent. Settings hooks are read from the main
  checkout's `.claude/settings.json`, so that check comes after merge (Acceptance criterion H7).

## Acceptance criteria
State the intended **behaviour**, not a mechanism.

### Rules (docs)
- [ ] R1 `docs/ORCHESTRATION.md` has a "Context budget" rule: every subagent (implementer, lead,
      reviewer) stays at about 300k context or below; warn at ~250k, hand off at ~300k; leads use
      the same numbers; how an agent learns its size (the hook, H1–H6) and how a parent learns a
      child's (the CLI, C1–C3). It says what "context" means (the sum above) and that the
      manager is out of scope (it compacts; its ~40% rule stays).
- [ ] R2 Slice cycle step 5 sends fix rounds to a **fresh** implementer, not a `SendMessage`
      resume. The brief names: the spec, the PR number and head SHA, the triaged findings with
      dispositions, the "Notes for the next implementer" (R4), a new token. Resuming the
      previous implementer is allowed in exactly one case: it stopped before its own `gate test`
      pass or its `ready` comment on that assignment *and* not because of the context budget
      (it was below ~250k when it stopped; the lead checks with C1). An implementer that handed off
      under R5 is never resumed. Reviewers' round 2 may still resume
      (`Reviewers`), unless the reviewer is itself past ~250k. Step 3 and Lead mechanics say the
      same where they mention resuming, so no rule elsewhere contradicts step 5.
- [ ] R3 The fresh implementer gets a new worktree (`isolation: "worktree"`), as in step 3.
      Reusing the round-1 worktree or sharing its `target/` is not done: the round-1 worktree
      may be auto-removed when its agent ends or its `target/` deleted by `clean-targets`
      (`in origin/main`, idle), and two worktrees sharing one target dir is outside the gate's
      target lock's design (`scripts/gate-pr`, header comment: one target dir per worktree). The accepted costs
      are written down: a cold first build (minutes) and one more `target/` on disk until
      `clean-targets` frees it (the disk floor, `GATE_MIN_FREE_GB`, still guards the gate). (Manager's preference was reuse "if simple and safe"; this is the lead's
      reason it is not.)
- [ ] R4 `.claude/agents/implementer.md` requires, before every `ready` comment, a short
      "Notes for the next implementer" section in the PR description: design choices and why,
      traps met, where the main pieces live, what to check first if a finding lands. A fix-round
      implementer updates it rather than appending a second one.
- [ ] R5 Handing off at the threshold, per role, in `docs/ORCHESTRATION.md` (agent files point
      there; no rule text copied):
      - implementer: finish the current small step, update the notes, and either push (when the
        tree passes `gate test`) or make a local commit on its worktree branch (passing the
        pre-commit `gate fast`; never `--no-verify`, never a push of a failing tree), then end with
        a handoff report: PR, pushed head or local commit SHA, its worktree path, what is left.
        Worktrees share one object store, so a successor in a new worktree can check that commit
        out by SHA; the lead checks the SHA resolves (`git cat-file -e <sha>`) before spawning. No
        `ready` comment for unfinished work. The `SubagentStop` gate hook blocks this first stop
        when the tree has no pass stamp; the implementer then stops again at once without running
        the gate (the second stop is let through, ORCHESTRATION.md, Hooks). `gate-hook.sh` is not
        changed.
      - lead: write an interim handoff and ask the manager to be replaced (the existing Lead
        mechanics rule, now with a trigger), after its running subagents finished.
      - reviewer: post the report with what it has, say what it did not cover, and stop.
      The lead then spawns a fresh implementer from the handoff report and the notes.
- [ ] R6 Slice sizing (spec-time rule in step 1; `docs/slices/TEMPLATE.md` is out of this slice's
      file scope, so step 1 says what the Size line must cover): a slice
      whose first build would not fit in ~300k is split before review (the M5 a/b/c splits are the
      model); the spec's Size line says why it fits. Estimator, from the 2026-11-26 measurement: a
      first build reached a median 295k after ~300 turns at about 400 production lines, so a slice
      well over ~400 production lines, or touching many large files, is split.
- [ ] R7 `docs/handoffs/TEMPLATE.md` has a field for peak context: each implementer assignment's
      peak (round 1, each fixer) and the lead's own, with how to get them (C1–C3).
- [ ] R10 The spike's result (feasible, with the evidence in "Spike" above) is recorded in this
      slice's handoff (the lead's job at Finish).
- [ ] R8 The re-measurement rule: after two code slices under these rules, the manager re-measures
      subagent peaks from transcripts and notes the result in `docs/orchestration-notes.md`
      (written as a manager task; the measuring itself is not in this slice).
- [ ] R9 `.claude/agents/lead.md` names, in its "easy to get wrong" list, fresh implementers for
      fix rounds and the context budget, pointing at ORCHESTRATION.md.
- [ ] R11 (manager, 2026-11-26, after #206) Slice cycle step 6 and `.claude/agents/lead.md` no
      longer contradict Gates' CI rule (`ci.yml` at approval time "on a head that already includes
      the latest `main`"): both say "merge `main` in only to resolve conflicts, or to bring the
      branch up to date right before an approval-time CI run that Gates requires", or words to
      that effect, with no other rule left saying the opposite.
- [ ] R12 (manager, 2026-11-26; only once #207 is on `main`) Slice cycle step 3 names
      `scripts/mark-ready` as the implementer's last act (instead of a hand-written `ready`
      comment), and the scripts table in ORCHESTRATION.md lists `scripts/mark-ready` and
      `scripts/propose-pr`. R4 and R5 follow #207's wording (`mark-ready`) where they mention the
      `ready` comment. If #207 is not on `main` when an implementer starts, it skips R12 and says
      so; the lead merges `main` and gives R12 to the next implementer round.

### Hook (`PostToolUse`, all tools; the script lives at `scripts/context-budget`)
- [ ] H1 Inside a subagent, once its context reaches 250,000 tokens, the agent gets one line of
      added context, delivered as the `PostToolUse` hook's JSON
      `hookSpecificOutput.additionalContext` with exit 0 (the channel the model sees; plain stdout
      is not; schema `PostToolUse: {hookEventName, additionalContext}` in the 2.1.330 bundle) and
      never as a block or denial, naming its current size and the warn action
      ("finish the current step, write notes, prepare to hand off"; pointer to ORCHESTRATION.md,
      Context budget). Once per agent.
- [ ] H2 At 300,000 it gets the hand-off line ("hand off now", same pointer), and again at most once
      per further 50,000 of growth (so 350k, 400k, ...), never on every tool call. "Once" is per
      agent id (state kept outside the repo, e.g. under `${XDG_CACHE_HOME:-~/.cache}/reasoning-cache/`),
      based on the highest level already announced, so a value that jumps past several levels
      gives one line, for the highest.
- [ ] H3 Below 250k, in the main session (no `agent_id`), and on any problem (no or malformed
      input, missing or unreadable transcript, no usage record, unwritable state) it prints
      nothing and exits 0. It never makes a tool call fail or block.
- [ ] H4 It prints only numbers, the agent id/type and the fixed message, never transcript text.
- [ ] H5 Cost per call is bounded: it reads at most a fixed tail of the transcript (≤ 2 MiB, or a
      bound the script states and tests) whatever the transcript size, and finishes well inside
      its settings timeout (≤ 5 s) on a 50 MB transcript. No usage record inside the tail is H3
      (silent).
- [ ] H6 Thresholds and step come from defaults (250000 / 300000 / 50000) overridable by
      environment variables (names documented in the script's `--help` and ORCHESTRATION.md), malformed values falling back to the defaults; the settings entry
      sets none.
- [ ] H7 `.claude/settings.json` gains exactly one hook entry for it; every existing permission,
      deny and hook is unchanged (`git diff` shows additions only). After merge the manager
      confirms once that a subagent past 250k got the line (handoff, Next). Hook commands use
      `${CLAUDE_PROJECT_DIR}` (as the two existing hooks do), which for worktree subagents is the
      main checkout, so the hook goes live for sessions started after merge. If the live check
      shows the line never reaches the agent, ORCHESTRATION.md's fallback applies: the lead runs
      C1 on its implementer when it waits on it, and the manager on its leads; the manager then
      opens a follow-up.

### CLI (same script)
- [ ] C1 Given an agent id, it prints that agent's current and peak context and its turn count
      (distinct assistant `message.id`s; one API turn is written as several records), finding
      the transcript under `~/.claude/projects/<project>/*/subagents/`.
- [ ] C2 Run from an agent's own worktree with no id, it finds the subagent transcript whose
      worktree is that one (the `worktreePath` of its `agent-<id>.meta.json`, else the first
      record's `cwd`; the newest by transcript mtime, if several) and prints the same, so a lead can
      read its own peak for the handoff. No match, or a tie for newest (same mtime to the
      second): a clear error, exit ≠ 0.
- [ ] C3 Given a transcript path, it prints the same. Errors go to stderr with exit ≠ 0; no
      transcript text is printed.

## Bounds
- Transcript size: bounded by the tail limit of H5 in hook mode, tested on a large fixture. The
  CLI's peak needs the whole file and is a by-hand command, not on a hot path: unbounded by
  design, run only by leads and the manager.
- Hook run time: bounded by the settings `timeout` (≤ 5 s) and by H5.

## Validation rules for model output
n/a (it parses Claude Code's own hook input and transcripts, not model output). Malformed input is
H3: silent, exit 0.

## Tests to add first
A script test `scripts/tests/context-budget.test.sh` (picked up by `gate test`'s script pool),
with fixture transcripts and a temporary state dir, never the real `~/.claude`:
- below 250k, main session (no `agent_id`), malformed JSON, missing transcript, a transcript with
  no usage record: silent, exit 0 (H3);
- crossing 250k: one warn line, then silent on the next call at 260k (H1);
- 300k: hand-off line; 320k silent; 350k line again (H2);
- output contains no transcript text (a fixture with a secret-looking string in a message) (H4);
- a > 50 MB transcript whose last usage is in the tail: correct value inside the time bound (H5);
- a tail that starts mid-record (the partial first line is dropped, not parsed) and a tail with
  no usage record at all (silent) (H5);
- env overrides and a malformed override (H6);
- C1–C3 on fixtures, including C2's no-match and the error paths;
- `.claude/settings.json` is valid JSON and its pre-existing entries are unchanged (H7; a check
  against the `main` version of the file, or a fixed list).
Mutation-confirmed: the PR shows each threshold test failing against a hand-made mutant (wrong
threshold, missing once-only state, reading the head instead of the tail).

## Platform-specific tests
None beyond the script running under the `gate test` script pool on macOS; it must use only tools
the scripts already use (bash, python3 or POSIX tools; no new dependency) so CI's Linux runner
runs it too.

## Out of scope
- The manager's own context (it compacts; the ~40% rule stays as is).
- `scripts/manager-status` or `watch-leads` reporting live agents' context (a possible
  follow-up; the CLI makes it a small change later).
- Changing compaction settings, model choice or tool-output volume.
- The re-measurement itself (R8 only writes the rule).
- Any Rust crate, `arc-serve`, `arc-cli` (parallel leads M5/08 and 08a).

## Alternatives considered
n/a (not a one-way door). Fallbacks the manager allowed if the spike had failed (a turn-count
proxy; `manager-status` reading transcripts) are not needed: the hook can see the agent's own
transcript.

## Spec review
`reviewer-spec` on `docs/slices/tooling/05-context-budget.md` at
`7dbf22dd0ab763d98c0d192c0848e8a22e4b3ab4`: 0 blocker, 3 major, 7 minor
(https://github.com/ofeksp/reasoning-cache/pull/204#issuecomment-7185935663). Changed: R2 no
resume after a budget hand-off (major 1); R5 says what to do when the `SubagentStop` gate hook
blocks a hand-off stop, `gate-hook.sh` unchanged (major 2); H1 names the `additionalContext`
channel (checked in the 2.1.330 bundle), H7 cites `${CLAUDE_PROJECT_DIR}` and adds the fallback
if the live check fails (major 3); minors: R3 reasons and disk cost, H2 state semantics, H5 no
usage in tail, H6 env names documented, C1 turn = distinct message id, C2 keys on
`meta.json` `worktreePath`, R6 estimator, R10 spike in handoff. Not changed: the R5 local-commit
path stays a rule (shared object store is standard git; the first real hand-off is its test).

Dispositions per finding (lead, fold-in checked at a142d69, gaps closed in the next commit):
- Major 1: fixed (R2 "not because of the context budget"; "never resumed" after an R5 hand-off).
- Major 2: fixed (R5 implementer bullet: the blocked first stop, then a second stop without the
  gate; `gate-hook.sh` unchanged, the reviewer's first option).
- Major 3: (a) fixed (H1 names `hookSpecificOutput.additionalContext`, exit 0); (c) fixed (H7
  fallback: C1 by the waiting parent, manager follow-up); which settings file applies: fixed (H7,
  `${CLAUDE_PROJECT_DIR}`, the main checkout). (b) a pre-merge live observation: not done. A
  subagent reads the main checkout's `.claude/settings.json`, which every live session on this
  machine shares, so installing an unmerged hook there to test it would put unreviewed code into
  other sessions; the post-merge check (H7) plus the fallback covers the risk, and the hook is
  non-blocking (H3), so the worst case is no warning, today's state.
- Minors 4 (R3 reasons, disk cost), 7 (turn = distinct `message.id`), 9 (H2 state semantics; env
  names in `--help`, H6), 10 (R6 estimator, R10): fixed.
- Minor 5: fixed (the handoff report names the worktree path; the lead checks the SHA resolves
  before spawning).
- Minor 6: fixed (H5: no usage in the tail is silent; tests for a partial first line and a
  no-usage tail).
- Minor 8: fixed (C2 keys on `meta.json` `worktreePath`; "newest" is transcript mtime, a tie is
  the same mtime to the second).
