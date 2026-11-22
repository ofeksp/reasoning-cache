# Manager handoff

Living handoff for the **manager** session (see `docs/ORCHESTRATION.md`). It records what is
in flight and not yet captured by `PLAN.md`, `ARCHITECTURE.md` or the milestone handoffs, so the
manager can be compacted or respawned without losing state. Update it once per milestone and at
compaction checkpoints (`docs/ORCHESTRATION.md`, Manager).

Last updated: 2026-11-22, third compaction checkpoint late in M4 (main at `77d1682`).

## Start here (resumed manager, mid-M4)
Reread `CLAUDE.md`, `docs/ORCHESTRATION.md` (rules from #82: `merge-pr` is the only gate run,
spec review, `scripts/mutants`, `scripts/codex-review`), this file and `docs/owner-questions.md`.
The M4 plan of record is `docs/slices/M4/README.md`.

**User's instructions for the rest of M4 (2026-11-22).** Finish M4 completely. Only **after** M4
is done: (1) a proper **design review** with the user (agenda includes `docs/ideas.md` I3, a cheap
`live-lite` gate), then (2) think about live runs. Do not propose or ask about paid runs before
both. Stop before the M4 integration review (see "Stop point" below).

**M4 state.** Merged: 00, 01, 02, 03a–c, 04 (D44), 05 (D45), 06a (#87, D46), 07b (#97, D52), 08,
09, 10 (#90, D48), 11 (#95, D50), 12 (#91, D49), 13 (#96, D51). In flight (background leads; their
PRs and branches persist; if a lead does not report, spawn a fresh `lead` with the PR/branch):
- **06b** `arc build` CLI (arc-cli, D53): PR #98. Round 3 re-checks done; final push asked for:
  sound `--store` check (no `missing/../link` bypass), split C1's stdout cases (166 s vs 180 s),
  join reader threads instead of a 200 ms sleep, second-signal message mentions a background guest
  build. Then the approval request.
- **07a** pipeline-wide caps (arc-build, amends D52 or D54): spec reviewed
  (`docs/slices/M4/07a-pipeline-caps.md`), implementing; also maps `ExecError::EntryPayload` to
  `Stage::Run` feedback (from 13) and checks arc-build stat assertions against entry-payload embeds.
- **14** build-env and compile limits (arc-host, D55): just started. Includes 06b's L4 arc-host side
  (control characters in compiler flags, re-lookup gap) and 07b's D52 (c) handle-based accesses.
**Stop point (user, 2026-11-22): stop once 06b, 07a and 14 are merged, BEFORE the M4 integration
review.** Then write the final checkpoint and prune finished agents' `target/` dirs. The user clears
the context and updates the orchestration first; only then does the M4 end (integration review with
`reviewer-spec` + `reviewer-security` + `scripts/codex-review milestone M4`, the report page
`docs/milestones/M4.md` as an Artifact) run, under the updated orchestration.

**Lessons from today (fold into the M4 report and orchestration notes).**
- Cold-cache timeouts: `merge-pr` gates in a fresh worktree; fixed by 07b (memoised guest builds,
  scoped watchdogs). Disk filled twice from agent worktrees' `target/` (5–9 GB each): delete
  finished agents' `target/` dirs, not their worktrees.
- Load: arc-host mutation runs reached load average 45 on 12 cores; use `MUTANTS_JOBS=1` and run at
  most three slices at once. Don't start `merge-pr` while a mutation run is going.
- Subagent completion notifications often reach the manager, not the lead: forward them. Several
  implementers died of stream stalls after pushing; check their worktree for unpushed commits.
- Parallel slices all append decision rows at the table end: expect an `ARCHITECTURE.md` conflict
  on each main merge; keep both rows in D-number order.

**Paid calls.** The user bought $20 of API credits and put the key in `.env` (the manager has not
read it). Auto-reload off, no Console limit (Q2). Included $200 arrives about 2026-11-27. Nothing
paid has run. **Deferred by the user until after M4 and the design review** (above).

**Housekeeping.** Finished agent worktrees pile up under `.claude/worktrees/` (their `target/`
dirs filled the disk on 2026-11-22). Prune merged worktrees at the M4 end; leave other sessions'
worktrees alone. Another session also cleans old worktrees (2026-11-22).

## CI status
**Actions is down** (minutes used up / billing refused, 2026-11-21; about 1,080 billable min counted
this month by `scripts/ci-usage`). The user decided: run gates locally on the exact PR head and merge
without CI (temporary paragraph in `docs/ORCHESTRATION.md`, Gates). Remove that paragraph when
Actions works again (monthly reset, or the user raises the limit).
When CI is back: code PRs get one approval-time run (`gh workflow run ci.yml --ref <branch>`, on a
head that already contains the latest main); docs-only PRs run `docs.yml` (`gate docs`). Cap 1,500
min/month, warning at 1,200. **Watch the first Linux CI run after #75**: `do_fuel_is_shared` took
32–79 s alone on the 4-vCPU runner and now runs beside other tests under a 3 × 60 s watchdog. If it
gets close, lower the `cold-build` group to max 1 (`.config/nextest.toml`) before touching the watchdog.

## How this project is run (beyond CLAUDE.md / ORCHESTRATION.md)
- Leads are **background subagents** of the manager. A lead ends its turn to report; the manager
  resumes it with `SendMessage`. Leads sometimes end a turn "waiting" with nothing running: resume
  them with what they were waiting for (read the task notification; reviewers' results reach the
  manager too).
- **Approving a PR:** `scripts/pr-check <n>` gathers the facts; check the diff yourself
  (`docs/ORCHESTRATION.md`, Manager), then run `scripts/merge-pr <n> <full-sha>` in the
  background. It runs the gate on that exact head itself (about 5 min for `full`) and merges only
  if it passes, so neither the lead nor you run `gate-pr` separately.
- **Milestone end:** integration review, then the report page (`docs/milestones/`), then tell
  the user and continue (`docs/ORCHESTRATION.md`, Milestone end). The M4 report is the first.
- Force-push is denied, so branches merge `main` in rather than rebasing.
- **Decision numbers:** `scripts/next-decision` (main and open PRs); see "Start here" for reserved ones.
- Long waits run in the background; don't spend manager turns polling.
- Update this file once per milestone and at compaction checkpoints, not after every merge.

## Done
| Item | State |
|---|---|
| M1, M2, M3 | done (handoffs `docs/handoffs/M*-end.md`) |
| Orchestration review | done 2026-11-21: proposals PR #72; the user approved them with the manager's amendments (B1 without a nightly run, A7 only `reviewer-spec` on Sonnet, A8 dropped). Applied in #73 (tooling: B1 B3–B8) and #74 (docs and agent files: A1–A7, A9); B2 as slice M4/00 in #75. Status per id in `docs/orchestration-review.md` |
| Embedding-model evaluation | done 2026-11-20; the user picked EmbeddingGemma v1 on `candle` (D33). Implementation is an M5 slice |

## Small follow-ups (none blocks M4)
- **no-verify hook:** lets through deliberate indirection (`alias g=git; g commit -n`, a shell
  function wrapping git, a global git alias, computed `.git/hooks` paths) and an agent can forge the
  B8 pass stamp. Accepted: the hook guards against accidents; CLAUDE.md forbids evasion.
- **`gh pr:*` allow rule:** the security reviewer of #73 suggested dropping `gh pr comment`/`merge`
  from it. The manager kept it (leads post gate results; the manager re-runs gates itself). Settings
  are the user's call; raise it only if the threat model changes.
- **`docs.yml` also triggers on mixed PRs** (any PR touching a docs path, e.g. #75). Harmless (about
  1 min) but redundant with `ci.yml`; fix in a tooling PR when CI is back.
- **slice-03 app session** (`m3-lead-03`) may still need archiving from the sidebar by the user.

## Follow-up from orchestration review 2
- PR #79's 12 surviving mutants (`implement.rs`; `docs/orchestration-review.md`, C5) go to slice 07.
- **Codex review** (user, 2026-11-22, widened by review 3): round 1 of every code slice, spec
  review and a draft on one-way-door slices, every milestone end (code, then Attention). Its
  findings are candidates; the M1–M3 run had 0 refuted but inflated severities (53 findings,
  3 majors after triage), hence the calibrated prompt (v3).
- **Active lead assignments** for `scripts/watch-leads` (label=pr:<n>|branch:<b>@<start epoch>):
  none recorded yet; add one line per lead when spawning it, remove it at merge.

## Owner's ideas
Parked ideas for later live in `docs/ideas.md` (not in `PLAN.md`). Add new ones there when the user
mentions them.

## Waiting on the user
The queue of record is `docs/owner-questions.md` (Q1–Q3 open); this list is a summary.
- **Paid runs:** $20 bought, key in `.env`; Q6 spike and the S re-record are deferred by the user
  until M4 is finished and the post-M4 design review is done. Don't use OpenAI API credits (decided); Codex CLI runs on the
  user's ChatGPT plan, which they approved for reviews.
- **Console spend limit (Q2):** none set; auto-reload off. Recommend a $200/month limit when the
  included $200 arrives (~2026-11-27).
- **M5 embedding weights:** the user accepts the Gemma terms and puts a read token in `.env` (Q1);
  the ~1.2 GB download still needs their OK.

## Decided by the user so far
D5 = wasm components in `wasmtime`; D33 = EmbeddingGemma v1 on `candle`; D17 = refusal fallbacks
off ("keep fallbacks off"); merges gated on local `gate-pr` evidence plus one approval-time CI run
(#73) plus manager approval, and while Actions is down local gates alone (no GitHub Pro); the repo
stays private for now; the manager owns code and PRs; agents run on the user's Claude subscription,
and the $200/month cap covers only the demo's API calls (S/B/T/G/J); never run `scripts/gate live`
or anything paid unless the user asks; project knowledge lives in the repo, not in memory; the
orchestration review proposals with the manager's amendments (2026-11-21); the Gemma
`tokenizer.json` download (done, pinned); git identity set globally; Q5 = option C (in-process
hardening in M4/08, container build env before the first live B run in M5); orchestration review 2
(#82, 2026-11-22); Codex CLI review at every milestone end and on risky slices (2026-11-22);
fix the confirmed M1–M3 Codex findings inside M4 (2026-11-22); finish M4 completely, then a design
review, and only then live runs (2026-11-22).

## cargo-deny version drift (fix with M5)
cargo-deny 0.22.0 changed `advisories.unmaintained` to default to workspace scope; CI `gate full`
installs 0.21.0 via `taiki-e/install-action`. Plan: pin the version in CI, set
`unmaintained = "all"` explicitly in `deny.toml`, and add one reviewed ignore for `paste`
(RUSTSEC-2024-0436), in the candle backend slice (D33 notes).
