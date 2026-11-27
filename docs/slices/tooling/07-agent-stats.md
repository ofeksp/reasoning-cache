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
- **Token format: both scripts accept exactly `^r[0-9]+[a-z]?$`** (r1, r2, r1a, r12b). Tokens
  count assignments, not review rounds (PR #226: `r2`..`r5` over two triage rounds). The manager
  reports leads briefing a letter suffix (`r1a`, typically a hand-off successor), which `wait-pr`
  accepts and `mark-ready` refuses, so the implementer cannot post its marker (the sampled markers
  on PRs 200-226 are all `r<digits>`: suffixed ones never got posted). Accepting the suffix in both
  is the smaller change and keeps those briefs working; the alternative, only `r<digits>` with a
  plain rule in the lead file, was rejected because it relies on every lead remembering it
  (`[none]`) while the scripts can agree by themselves (`[script]`). `wait-pr` narrows from any
  `[A-Za-z0-9._-]+` to the same pattern, so a token `mark-ready` would refuse can never be waited
  for. Nothing in `agent-stats` reads a round from a token.
- **Scratch files live in the agent's own worktree** under a gitignored `/.scratch/` directory,
  with names that carry the PR number and the token or SHA. Untracked files there do not make the
  tree dirty for `mark-ready` (it reads `git status`, which skips ignored files) and are removed with
  the worktree. The session scratchpad is shared by every agent of the session, so it is never used
  for files that are posted or reread.
- **Transcript location:** `$CLAUDE_CONFIG_DIR/projects/<key>/*/subagents/agent-*.jsonl` (default
  `~/.claude`), for every project directory whose name equals the main checkout's key (its path
  with every `/` and `.` replaced by `-`, e.g. `-Users-ofeks-dev-reasoning-cache`) or starts with
  that key followed by `--claude-worktrees-`. A prefix match, because past agents' worktrees are
  removed and cannot be listed. Unlike `scripts/context-budget` (which finds one agent id anywhere)
  this keeps other repositories' transcripts out of the totals. `ARC_STATS_PROJECTS` (a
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
      type when it is a built-in type or a `.claude/agents/<name>.md` of the checkout, else
      `other`, for A9; `unknown` if none; amended in round 1), PR (the PR number its own tool calls
      name most often in `scripts/mark-ready`, `scripts/wait-pr`, `scripts/review-copy`,
      `scripts/codex-review pr` or `gh pr <verb> <n>` invocations, including ones inside `$(...)`,
      an assignment or quotes, as in `head="$(scripts/wait-pr 301 --ready r1)"`; `-` if none; a
      best-effort majority vote over the shell text, not a full shell parser: rare shapes (a
      command name only echoed, a quote inside a comment inside `$(...)`, nesting past the
      scanner's depth) may miss or add one vote, amended in round 2), peak and final context (same definition as
      `scripts/context-budget`: `input_tokens + cache_read_input_tokens +
      cache_creation_input_tokens` of an assistant turn), turns (distinct assistant message ids),
      wall time (first to last record timestamp), and the context at each `scripts/mark-ready` call
      it made, with that call's token (a token not matching the token pattern prints as `?`).
      Ties in the PR count go to the lowest PR number; a `gh pr create` without a number counts for
      nothing.
- [ ] A5 **Per PR** (from `gh`): number of `ready` markers (comments whose whole body is
      `ready <40-hex sha> <token>` with a token matching the token pattern; any other `ready ...`
      comment is not a marker); for each marker, the minutes from the marker to the first report
      of each review source posted after it and before the next marker; minutes from the last marker
      to the merge; the merge gate's duration in seconds, from the `total <s>s` of the phase-times
      block in the `**gate-pr:**` comment that says PASSED on the merged head (`gh pr view`'s
      `headRefOid` of the merged PR); `-` if there is none. Review sources are recognised from a
      comment's first line only, after stripping leading `#`, `*` and spaces, case-insensitively:
      a line starting with `codex review` → `codex`; `lead triage` → `triage`; `gate-pr:` → `gate`;
      otherwise a line containing `reviewer-<type>` or `<type>-reviewer` (`<type>` one of `spec`,
      `tests`, `rust`, `security`) → `<type>`; otherwise a line starting with an optional
      `round-<n>` word, then the type word (`spec`, `test`/`tests`, `rust`, `security`), at most
      one more word, and `review` → that type. These cover the real forms on PRs 200-226
      (`## reviewer-rust · PR #226 ...`, `## Spec review of <sha> (reviewer-spec)`,
      `**Spec review, round 1, PR #225 ...**`, `## Rust review (reviewer-rust), PR #217`,
      `## Round-1 Rust review`, `## Rust quality review` (#213), `## Security review, PR #226
      ...`). Other comments are ignored. A Markdown fenced code block in a triage comment is
      literal text: a table inside it is not a triage table (A6).
- [ ] A6 **Per finding source** (from the PRs' `## Lead triage` comments): for each source,
      findings raised, findings raised by that source alone (only-source), and dispositions. A
      triage table is a Markdown table whose header row is exactly `| # | Source | Finding |
      Disposition |` (U2). A row's Source cell is split on commas outside parentheses; each part
      is trimmed and matched case-insensitively: starting with `codex (pre-ready)` →
      `codex-pre-ready`; otherwise its first word decides (`spec`, `tests`, `rust`, `security`,
      `codex`), else `other` (`rust m1 (ran)` → `rust`, `Codex B4` → `codex`,
      `Codex (pre-ready) #2` → `codex-pre-ready`). A row's labels are de-duplicated
      (`rust m1, rust m2` is one source raising one finding); only-source means the de-duplicated
      set has one label. A disposition is the first word of the
      Disposition cell, ignoring `*` and `_`, lowercased and mapped to `fix`, `dismiss`, `defer`,
      else `other` ("fixed" → `fix`, "dismissed"/"rejected" → `dismiss`, "deferred"/"deferral" →
      `defer`).
- [ ] A7 **Totals per role** for the range: number of agents, median, p75 and max peak context,
      median turns and wall time; and over the range's **code PRs**: median `ready` markers, median
      and p75 last-marker-to-merge minutes, median gate duration, median minutes from marker to
      report per source. A code PR is one whose PASSED merge-head gate comment names level `full`
      (`[gate:full]`), or, with no such comment, one with at least one marker; the other PRs
      (docs, handoffs, proposals: no markers, a seconds-long `gate docs`) are left out of the PR
      totals and their count is printed (amended in round 1: on real data they made the median
      0 markers and a 1 s gate). The per-PR section still lists every PR. A statistic with no data
      prints `-`, never 0.
- [ ] A8 **Format drift fails clearly.** An assistant record that has `message.usage` but lacks one
      of the three token fields, a `user` or `assistant` record without a parseable timestamp
      (other record types, e.g. `api-request-blob`, need none and are otherwise ignored; "first
      record" and wall time use `user`/`assistant` records only), or a line that is not JSON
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
- [ ] A11 It streams transcripts line by line (never loads a whole transcript into memory). Not a
      pass/fail criterion but evidence: the PR reports one run's wall time over the real transcript
      set on this machine (numbers only).
- [ ] A12 `gh pr list` is called with an explicit limit (at least 1000); a result that reaches the
      limit makes the script exit non-zero saying the range is too large, never a silent
      truncation.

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
      step 3) says: PR body files, the agent's own captures of command output (e.g. a background
      `scripts/codex-review` run's stdout/stderr) and any other file an agent writes to post or
      reread later live in its own worktree's `/.scratch/` directory, under a name carrying the PR
      number and the token or SHA (e.g. `.scratch/pr-231-body-r2.md`,
      `.scratch/codex-231-r2-<sha12>.out`); never in the session scratchpad, which other agents
      share (PR #217's body was overwritten there). `codex-review`'s own reports and private
      failure logs stay where the script keeps them (its cache dir, mode 600); agents read them at
      the printed path and do not copy failure logs. `[none]`
- [ ] W2 `/.scratch/` is in `.gitignore`; `.claude/agents/lead.md` and
      `.claude/agents/implementer.md` each carry a one-line pointer to W1.
- [ ] C1 `scripts/codex-review` never overwrites another run's private failure log: today it is
      `<report>.failed.log`, one name per input set, so a second failed run with the same inputs
      overwrites the first. Each failed or timed-out run keeps its log under a name unique to that
      run (as the login-check log already is: timestamp and PID), and prints that path. Old logs
      are not cleaned by this slice (one small file per failed run; a follow-up if it matters). A
      quota exit (75) keeps no log, as before this slice (amended in round 1: keeping it would
      persist more tool output that can hold secrets); a time-out after a failed first attempt
      keeps that attempt's log like any failure.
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
- `gh` reads: one `gh pr list` for the range (limit A12) plus one `gh pr view` per PR; no retries.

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
    marker is not counted for the earlier one), last-marker-to-merge and gate duration (a FAILED
    gate comment on an older head is ignored); the reviewer comments use one real first line of
    each A5 form, and one unrelated comment is ignored;
  - per finding source: a triage table with the real cell shapes (`rust m1 (ran), security m1
    (ran)`, `Codex B4, Codex (pre-ready) #2`, `rust m1, rust m2`), bold dispositions, an unknown
    source (`other`) and one malformed row (skipped, counted);
  - A12: a stubbed `gh pr list` returning exactly the limit fails clearly;
  - totals and `--compare`: medians and p75 over the fixtures; a range with no data prints `-`;
  - date ranges: an agent and a PR just outside `--since`/`--until` are left out;
  - A8: a usage record missing `cache_read_input_tokens` exits non-zero naming the file, line and
    field and prints no table; a non-JSON middle line likewise; a truncated last line only warns;
    a timestamp-less `api-request-blob` record does not fail; a `mark-ready` call with a token
    outside the pattern prints `?`;
  - A9: fixture briefs, descriptions and comments contain a canary string and a fake key-shaped
    string; neither appears in stdout or stderr of any test run;
  - A10: the stub `gh` records only read calls (`pr list`, `pr view`), and the fixture directory is
    unchanged after a run.
- `mark-ready.test.sh` and `wait-pr.test.sh`: one shared token table, a single file both tests
  read (e.g. `scripts/tests/tokens.txt`), so the scripts cannot drift again (`r1`, `r12`, `r1a`,
  `r2z` accepted; `r`, `1`, `r1A`, `r1ab`, `ra`, `r1-a`, `x1`, empty refused) (T1).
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
`reviewer-spec` on `docs/slices/tooling/07-agent-stats.md` at
964859cefdd04a1426fb9aa916558fe68f0879c5:
https://github.com/ofeksp/reasoning-cache/pull/229#issuecomment-7211768841 (0 blocker, 3 major,
6 minor; ran on real transcripts and PRs 200-226). All nine taken: S1 timestamps required only on
`user`/`assistant` records (A8); S2 A5's recognition rule widened to the real first-line forms;
S3 A6's source split and matching rule stated, with de-duplication for only-source; S4 explicit
`gh pr list` limit (A12); S5 gate duration from the PASSED comment's seconds total on the merged
head; S6 transcript directories by key prefix; S7 the token decision no longer claims rounds and
cites the manager's report, one shared token table file; S8 `?` for a bad token, PR tie rule;
S9 W1 covers only the agent's own captures (codex-review's private logs stay in its cache dir),
C1 names today's fixed name and says old logs are not cleaned, A11 is evidence, not pass/fail. Not
a one-way door, so no Codex spec run.
