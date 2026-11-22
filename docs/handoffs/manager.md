# Manager handoff

Living handoff for the **manager** session (see `docs/ORCHESTRATION.md`). It records what is
in flight and not yet captured by `PLAN.md`, `ARCHITECTURE.md` or the milestone handoffs, so the
manager can be compacted or respawned without losing state. Update it once per milestone and at
compaction checkpoints (`docs/ORCHESTRATION.md`, Manager).

Last updated: 2026-11-21, final handoff before the fresh manager context (main at `015c67f`).

## Start here (fresh manager)
The user cleared the manager context after M3 and the orchestration review, before M4. Nothing is
in flight: no open PRs, no running leads. Read, in this order:
1. `CLAUDE.md` (rules, including "Working with the user": give your opinion, push back with evidence).
2. `docs/ORCHESTRATION.md` (roles, gates, reviewer matrix, "Running a lead as a subagent").
3. This file, then `docs/owner-questions.md`.
4. `docs/handoffs/M3-end.md` (open items and the **M4 entry conditions**), `docs/caches/README.md`
   (the M3→M4 contract), `docs/PLAN.md` (M4 row) and `docs/ARCHITECTURE.md`.

**Next step: M4 (builder pipeline).** Start one lead per slice as a background subagent. The first
lead breaks M4 into slices (PLAN.md M4 row, M3-end entry conditions) and writes the first spec.
`docs/handoffs/M4-00-parallel-guest-tests.md` is slice 00 (test infrastructure, done); M4 feature
slices start at 01.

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
- **Decision numbers:** `scripts/next-decision` (main and open PRs). D1–D36 used; next free D37.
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
- PR #79 has 12 surviving mutants in `crates/arc-build/src/implement.rs` (`bounded_previous`,
  `cap_feedback`, `fit_prefix`; list in `docs/orchestration-review.md`, C5 trial). 03b has
  shipped: put their triage and killing tests in slice 07 (builder hardening).

## Owner's ideas
Parked ideas for later live in `docs/ideas.md` (not in `PLAN.md`). Add new ones there when the user
mentions them.

## Waiting on the user
The queue of record is `docs/owner-questions.md` (Q1–Q3 open); this list is a summary.
- **API credits:** expected about 2026-11-27 (Q3). Nothing needs them before M5. Don't use OpenAI
  credits (decided). If still missing when M4 is done, suggest buying a small amount then.
- **Console spend limit:** recommended as an independent $200/month backstop (Q2).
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
`tokenizer.json` download (done, pinned); git identity set globally.

## cargo-deny version drift (fix with M5)
cargo-deny 0.22.0 changed `advisories.unmaintained` to default to workspace scope; CI `gate full`
installs 0.21.0 via `taiki-e/install-action`. Plan: pin the version in CI, set
`unmaintained = "all"` explicitly in `deny.toml`, and add one reviewed ignore for `paste`
(RUSTSEC-2024-0436), in the candle backend slice (D33 notes).
