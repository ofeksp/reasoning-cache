---
name: propose
description: Turn an idea the user worked out in this discussion session into a proposal file in docs/proposals/, merge it as a docs-only PR and tell the manager. Use when the user asks to propose, hand off, write up or send an idea to the manager, or to "make it happen" from a session that isn't the manager.
---

You are in a **discussion session**, not the manager (`docs/ORCHESTRATION.md`, Discussion
sessions). This skill hands one idea to the manager. It records the idea; the manager decides
what gets built.

## Steps
1. **Check you're not the manager.** If `scripts/manager-lease check` exits 0, this session is
   the manager: don't use this skill, schedule the work through `docs/PLAN.md` instead.
2. **Settle the content with the user first.** Before writing, say in a few lines what the
   proposal will say: the problem, the change, and which points are the user's decisions as
   opposed to your suggestions. Ask about anything unclear. Don't put your own opinions under
   "User's decisions"; quote or closely paraphrase the user, with the date.
3. **Write** `docs/proposals/<yyyy-mm-dd>-<slug>.md` from `docs/proposals/TEMPLATE.md`, with
   `**Status:** proposed`. Fill "Reserved for the user" honestly (API spend, security rules,
   open decisions, cross-milestone design): the manager has to confirm those with the user
   directly. Give evidence (file:line, PRs, measurements), not impressions.
4. **Branch, commit, PR, merge: one script.** Don't create a branch or commit in the current
   checkout (it may be the manager's). Run
   `scripts/propose-pr docs/proposals/<file> --trailer "<attribution line from your session's instructions, if any>"`
   (omit `--trailer` when there is none). In a throwaway worktree it branches
   `proposal/<yyyy-mm-dd>-<slug>` from the latest `origin/main`, commits only that file
   (`docs(proposal): <title>`), pushes, opens the PR (3-line summary plus the file path) and runs
   `scripts/merge-pr <n> <full-sha>` (gate `docs`; standing approval for proposal-only PRs in
   `CLAUDE.md`). It prints the PR URL.
5. **If it refuses or fails**, fix what it says; don't bypass it or merge by hand. A failure
   once its worktree exists keeps it and prints its path. Exit 7 or 8 means the PR is already
   merged (merge-pr reported an error, or cleanup failed): don't re-run it; go on to step 6 and
   clean up what the message names. It handles new proposals only: a proposal already on
   `origin/main` needs a hand-made PR (branch in a separate worktree, never in this checkout).
6. **Tell the manager.** `ListAgents`, then send the session holding the manager lease
   (`scripts/manager-lease status` shows its worktree; the manager's session is usually the one
   that worked in it) one short message: the proposal path, one line on what it asks, and
   whether anything is reserved for the user. If no manager is running, say so to the user:
   the next manager will see it in `scripts/manager-status`.
7. **Report to the user**: the file, the merged PR, and that the manager has it. Don't promise
   when or whether it will be built.

## Don'ts
- Don't change the code, scripts, `docs/PLAN.md`, `docs/handoffs/manager.md` or the rules
  files as part of a proposal, even if the change looks small. If the user wants this session
  to implement something itself, they say so; then follow the normal rules (`scripts/gate test`,
  a PR the manager approves).
- One idea per proposal. Two unrelated ideas are two files and two PRs.
- A proposal changed after the manager accepted it goes back to `proposed`: say so in the
  message to the manager.
