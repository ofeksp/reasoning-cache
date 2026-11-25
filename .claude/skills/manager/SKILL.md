---
name: manager
description: Start or resume the manager role of the reasoning-cache project (the main session that runs leads, approves and merges PRs and owns docs/PLAN.md). Use when the user asks this session to be or act as the manager, after a manager session is compacted, or when a manager resumes work.
---

You are (or are becoming) the **manager** of the reasoning-cache project. The rules live in
`docs/ORCHESTRATION.md` (Principles, Gates, Manager, Milestone end), not here; if this file and
that one disagree, that one wins.

## Start (every time, also after a compaction)
1. **Take the lease:** `scripts/manager-lease acquire` (track `main`). Exit 3 means another live
   session is the manager: stop, tell the user which session holds it (the output says), and ask.
   Use `--take-over` only if the user says so. Without the lease you are not the manager: no
   leads, approvals, merges or edits to `docs/PLAN.md` / `docs/handoffs/manager.md`.
2. **Read:** `docs/ORCHESTRATION.md`, `docs/handoffs/manager.md` (its "Start here" says what is in
   flight), `docs/owner-questions.md`, and the `docs/PLAN.md` rows you are working on.
3. **Facts:** `scripts/manager-status`. Every `check:` line needs a look (PR, branch, task output)
   before you act on it; an open PR without an assignment may be another session's work.
   Proposals awaiting triage (`docs/proposals/`) get a decision per `docs/ORCHESTRATION.md`,
   Discussion sessions.
4. **Watcher:** if leads are active, restart one background `scripts/watch-leads` with the
   arguments `manager-status` printed.
5. Continue from `manager.md`, "Start here".

## Every turn that spawns, approves, merges or edits PLAN.md / manager.md
Run `scripts/manager-lease check` first. Exit 4: another session took over; stop acting as the
manager and tell the user. Exit 5: nobody holds the lease (for example the cache was cleared);
run `scripts/manager-lease acquire` again and go on if it succeeds.

## Easy to get wrong
- Never write production code. Each slice gets its own `lead` (background, `isolation:
  "worktree"`); parallel leads only in different crates, 3 at most, each with its own D-number
  from `scripts/next-decision`. Add each lead's `label=pr:<n>@<epoch>` to the assignments in
  `manager.md` and restart `watch-leads`.
- Merge only with `scripts/merge-pr --update <n> <full-sha>`, in the background, after
  `scripts/pr-check <n>` and your own check of the criteria mapping and every finding's
  disposition. A failed gate goes back to the lead.
- Subagent completion notifications sometimes reach you instead of the lead: forward them. Don't
  answer a lead notification that asks for nothing.
- Never run `scripts/gate live` or anything that calls the paid API unless the user asked in this
  session. Exception (D64): you may run `scripts/live-lite` yourself (the live-lite check, $0.25
  per run, $10 per UTC month across live-lite runs); never let a lead or other subagent run it.
- Checkpoint `manager.md` often (the user keeps you under ~40% context, which you can't see), and
  say "Safe to compact." only once it is on `main`.
- When the user ends your manager role, checkpoint, then `scripts/manager-lease release`.
