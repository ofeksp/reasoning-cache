# Slice 07: `scripts/agent-stats`, token format, per-worktree scratch files (tooling)

**Branch:** `tooling/07-agent-stats` **Depends on:** tooling/06 (merged, #214; shares the rules
files). Input: accepted proposal `docs/proposals/2026-11-26-agent-stats.md` (`docs/PLAN.md` M5
row), plus two tooling fixes the manager added to this slice (brief, 2026-11-27).
**Classification:** tooling (one new read-only script and its test, small changes to
`scripts/mark-ready`, `scripts/wait-pr`, `scripts/codex-review` and their tests, rules text in
`docs/ORCHESTRATION.md` and two agent files, one `.gitignore` line); paper semantics or money: no;
sandbox, generated code, network, secrets, money or `unsafe`: no. `agent-stats` reads local
transcripts and `gh` only and makes no paid call; it prints numbers and fixed labels, never
transcript or comment text (A9), so no secret handling is added. `codex-review` keeps every safety
property; only the names of the files it writes change (C1, C2).
**Reviewers:** tests, rust (shell/Python quality of the new script; no Rust crate is touched),
codex (round 1 and 2, as every code slice). No security (no secret handling added), no spec
reviewer for the diff (no paper semantics); the spec itself gets `reviewer-spec` (step 2).
**Size:** about 350 lines for `scripts/agent-stats` (bash wrapper plus standard-library Python, as
`scripts/context-budget`), about 20 lines across `mark-ready`, `wait-pr` and `codex-review`, about
40 lines of rules text; tests and fixtures excluded. One implementer build fits the ~300k budget:
the new script is self-contained and the other files change by a few lines each.

**One-way door:** no (a read-only script and reversible rules; the token pattern only widens
`mark-ready` and narrows `wait-pr` to what leads already brief).

## Goal
Measure the orchestration from local transcripts and GitHub so "re-measure after N slices" (the
Context budget and Codex-before-ready rules) is one command instead of an hour of one-off parsing.
Fix two tooling traps met on the way: tokens that `wait-pr` accepts and `mark-ready` refuses, and
PR body files and Codex logs overwritten in the shared session scratchpad (PR #217).

## Paper reference
n/a (orchestration tooling).

## Decisions taken by this spec
- **Token format: both scripts accept exactly `^r[0-9]+[a-z]?$`** (r1, r2, r1a, r12b). Leads
  already brief a letter suffix for a second assignment in the same round (a hand-off successor,
  `r1a`), and the suffix keeps the round number readable for `agent-stats`. The alternative, only
  `r<digits>` with a plain rule in the lead file, was rejected: it breaks briefs already written
  that way and loses the round. `wait-pr` narrows from any `[A-Za-z0-9._-]+` to the same pattern,
  so a token that `mark-ready` would refuse can never be waited for.
- **Scratch files live in the agent's own worktree** under a gitignored `/.scratch/` directory,
  with names that carry the PR number and the token or SHA. Untracked files there do not make the
  tree dirty for `mark-ready` (it reads `git status`, which skips ignored files) and are removed with
  the worktree. The session scratchpad is shared by every agent of the session, so it is never used
  for files that are posted or reread.
- **Transcript location:** `$CLAUDE_CONFIG_DIR/projects/<key>/*/subagents/agent-*.jsonl` (default
  `~/.claude`), for every project key that is the main checkout's path or one of its worktrees'
  paths in Claude Code's key form (every `/` and `.` becomes `-`). `ARC_STATS_PROJECTS` (a
  colon-separated list of project directories) replaces that set, for a second machine or user.
- **Date ranges:** an agent belongs to a range by its first record's timestamp; a PR by its merge
  time (`gh`, merged PRs only, unless named with `--pr`). Dates are UTC days, inclusive.
- No D-number: no `docs/ARCHITECTURE.md` decision is touched.

## Acceptance criteria
State the intended **behaviour**, not a mechanism. Rules live in `docs/ORCHESTRATION.md`; the agent
files point there with at most a one-line pointer, and every new rule carries its enforcement tag.

### `scripts/agent-stats` (read-only)
- [ ] A1 `scripts/agent-stats --since <YYYY-MM-DD> [--until <YYYY-MM-DD>]` prints four sections:
      per agent, per PR, per finding source, and totals per role. `--until` defaults to today (UTC).
- [ ] A2 `scripts/agent-stats --pr <n> [--pr <m> ...]` prints the same sections restricted to those
      PRs and the agents attributed to them (A4), whether or not the PRs are merged.
- [ ] A3 `scripts/agent-stats --compare <from>..<to> <from>..<to>` prints the totals of both ranges
      side by side with the difference, for "before/after a change".
- [ ] A4 **Per agent** (one row per subagent transcript): agent id, role (the meta file's agent
      type; `unknown` if none), PR (the PR number its own tool calls name most often in
      `scripts/mark-ready`, `scripts/wait-pr`, `scripts/review-copy`, `scripts/codex-review pr` or
      `gh pr <verb> <n>` commands; `-` if none), peak and final context (same definition as
      `scripts/context-budget`: `input_tokens + cache_read_input_tokens +
      cache_creation_input_tokens` of an assistant turn), turns (distinct assistant message ids),
      wall time (first to last record timestamp), and the context at each `scripts/mark-ready` call
      it made, with that call's token.
- [ ] A5 **Per PR** (from `gh`): number of `ready` markers (comments whose whole body is
      `ready <40-hex sha> <token>`); for each marker, the minutes from the marker to the first report
      of each review source posted after it and before the next marker; minutes from the last marker
      to the merge; the merge gate's duration as the `gate-pr` comment on the merged head states it.
      Review sources are recognised from a comment's first line only: `## reviewer-<type>` →
      `<type>`, `## Security review` → `security`, `## Codex review` → `codex`, `## Lead triage` →
      `triage`, `**gate-pr:**` → `gate`. Other comments are ignored.
- [ ] A6 **Per finding source** (from the PRs' `## Lead triage` comments): for each source,
      findings raised, findings raised by that source alone (only-source), and dispositions. A
      triage table is a Markdown table whose header row is exactly `| # | Source | Finding |
      Disposition |` (A10). A row's sources are its Source cell split on `,`, each mapped to a
      label from the fixed set `spec`, `tests`, `rust`, `security`, `codex`, `codex-pre-ready`
      (written "Codex (pre-ready)"), else `other`. A disposition is the first word of the
      Disposition cell, ignoring `*` and `_`, lowercased and mapped to `fix`, `dismiss`, `defer`,
      else `other` ("fixed" → `fix`, "dismissed"/"rejected" → `dismiss`, "deferred"/"deferral" →
      `defer`).
- [ ] A7 **Totals per role** for the range: number of agents, median, p75 and max peak context,
      median turns and wall time; and over the range's PRs: median `ready` markers, median and p75
      last-marker-to-merge minutes, median gate duration, median minutes from marker to report per
      source. A statistic with no data prints `-`, never 0.
- [ ] A8 **Format drift fails clearly.** An assistant record that has `message.usage` but lacks one
      of the three token fields, a record without a parseable timestamp, or a line that is not JSON
      (except a transcript's last line, which may still be being written: it is skipped and counted
      in a warning) makes the script exit non-zero naming the transcript path, the line number and
      the missing field, before printing any table. A `gh` failure likewise exits non-zero naming
      the PR. A triage table row with the wrong number of cells is not fatal (people write them):
      it is skipped and the count of skipped rows per PR goes to stderr and into the per-finding
      section.
- [ ] A9 **Privacy.** Output (stdout and stderr) contains only numbers, dates, agent ids, PR
      numbers, tokens matching the token pattern, transcript paths, and labels from the fixed sets
      above. It never prints brief, prompt, message, description, comment or tool text, not even a
      prefix. (The proposal allowed ~60 characters to name an agent; the role and PR do that
      instead, so no text is needed.)
- [ ] A10 It writes nothing (no files, no comments, no `gh` writes), calls no model and no paid
      API, and makes no network call other than `gh` reads. `--help` documents the options, the
      environment variables and the definitions above.
- [ ] A11 It streams transcripts line by line (never loads a whole transcript into memory), so a
      run over the real transcript set finishes in about a minute; the PR shows one run's wall time
      on this machine (numbers only).

### Token format
- [ ] T1 `scripts/mark-ready` and `scripts/wait-pr --ready` accept exactly the tokens matching
      `^r[0-9]+[a-z]?$` and refuse every other token with a usage error naming the pattern
      (`mark-ready`: before any `git` or `gh` call; `wait-pr`: exit 64).
- [ ] T2 `docs/ORCHESTRATION.md` (Slice cycle step 3, where tokens are introduced) states the
      format in one sentence: `r<round>` with an optional letter for a further assignment in the same
      round (a hand-off successor: `r1a`); the implementer agent file's token mention matches.
      `[script]`

### Scratch files per worktree
- [ ] W1 `docs/ORCHESTRATION.md` (Lead mechanics, and the implementer's Codex step in Slice cycle
      step 3) says: PR body files, Codex output logs and any other file an agent writes to post or
      reread later live in its own worktree's `/.scratch/` directory, under a name carrying the PR
      number and the token or SHA (e.g. `.scratch/pr-231-body-r2.md`,
      `.scratch/codex-231-r2-<sha12>.log`); never in the session scratchpad, which other agents
      share (PR #217's body was overwritten there). `[none]`
- [ ] W2 `/.scratch/` is in `.gitignore`; `.claude/agents/lead.md` and
      `.claude/agents/implementer.md` each carry a one-line pointer to W1.
- [ ] C1 `scripts/codex-review` never overwrites another run's private failure log: each failed or
      timed-out run keeps its log under a name unique to that run (as the login-check log already
      is), and prints that path.
- [ ] C2 Two `scripts/codex-review` runs with the same inputs at the same time never leave a
      half-written or interleaved saved report: a report appears complete or not at all.

### Rules for using the stats
- [ ] U1 `docs/ORCHESTRATION.md` says when the manager runs `scripts/agent-stats` (at milestone end,
      Milestone end step 4, and after an orchestration change lands, with `--compare` around the
      merge date) and that its summary goes into `docs/orchestration-notes.md`; the two existing
      "Re-measure" bullets (Context budget, Reviewers) name it as the way to measure. `[none]`
- [ ] U2 Slice cycle step 5 pins the triage table columns `| # | Source | Finding | Disposition |`
      and the disposition's first word (`fix`, `dismiss`, `defer`), and `.claude/agents/lead.md`
      has a one-line pointer to it. `[none]`

## Bounds
- Transcript size: no cap on the number or size of transcripts read; memory is bounded by
  streaming (A11) and the per-agent state kept (counters and one context number per `mark-ready`
  call), tested by `agent-stats.test.sh` not by size. Lines longer than 16 MiB are an A8 error, not
  read further.
- `gh` reads: one `gh pr list` for the range plus one `gh pr view` per PR; no retries.

## Validation rules for model output
n/a (the script parses transcripts and PR comments, not model output it acts on; their parsing rules
are A4-A8).

## Tests to add first
All in `scripts/tests/` against fixture transcripts (a temporary `CLAUDE_CONFIG_DIR` or
`ARC_STATS_PROJECTS`) and the existing `scripts/tests/stub-gh` (extended only if needed). Binding
tests are mutation-confirmed (the PR names the hand mutant each kills).
- `agent-stats.test.sh`:
  - per agent: a two-implementer, one-reviewer fixture gives the exact peak, final, turns, wall time,
    role, attributed PR and context at each `mark-ready` call (including a token `r1a`);
  - per PR: a fixture PR with three markers, reviewer, Codex, triage and gate comments and a merge
    time gives the exact marker count, minutes per source per marker (a report after the next
    marker is not counted for the earlier one), last-marker-to-merge and gate duration;
  - per finding source: a triage table with multi-source rows, `Codex (pre-ready)`, bold
    dispositions, an unknown source (`other`) and one malformed row (skipped, counted);
  - totals and `--compare`: medians and p75 over the fixtures; a range with no data prints `-`;
  - date ranges: an agent and a PR just outside `--since`/`--until` are left out;
  - A8: a usage record missing `cache_read_input_tokens` exits non-zero naming the file, line and
    field and prints no table; a non-JSON middle line likewise; a truncated last line only warns;
  - A9: fixture briefs, descriptions and comments contain a canary string and a fake key-shaped
    string; neither appears in stdout or stderr of any test run;
  - A10: the stub `gh` records only read calls (`pr list`, `pr view`), and the fixture directory is
    unchanged after a run.
- `mark-ready.test.sh` and `wait-pr.test.sh`: one shared table of tokens (`r1`, `r12`, `r1a`, `r2z`
  accepted; `r`, `1`, `r1A`, `r1ab`, `ra`, `r1-a`, `x1`, empty refused) run through both scripts
  (T1).
- `codex-review.test.sh`: two failed runs with the same inputs keep two logs (C1); a report write
  interrupted part-way (or two concurrent runs, with the existing Codex stub) leaves no partial
  report at the saved path (C2).

## Platform-specific tests
none (bash and standard-library Python, as `scripts/context-budget`; the script tests run on macOS
locally and on Linux in CI when CI runs).

## Out of scope
- A one-line summary in `scripts/manager-status` (the proposal's "maybe"): a follow-up if the
  manager wants it.
- Printing one agent's current context: `scripts/context-budget` already does it (tooling/05).
- Reviewer agent files (`reviewer-*.md`): they already write reports into their review copy
  (M4/14 note).
- `.claude/settings.json` (the user's file): not touched.
- Parsing triage tables written before U2 in other formats beyond A6's rules: skipped rows are
  counted, not guessed.

## Alternatives considered
n/a (not a one-way door). Token rule alternative: see Decisions.

## Spec review
Pending.
