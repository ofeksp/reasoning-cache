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
