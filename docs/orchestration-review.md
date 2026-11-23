# Orchestration review after M3 (2026-11-21)

Step 1 of "Next after M3" in `docs/handoffs/manager.md`. This is a list of **proposed** changes
to how the project is orchestrated. The user approves the list
first (step 2), then one or two leads apply it (step 3).

## Status
Approved by the user on 2026-11-21 ("Merge it and apply with your amendments"), with the
manager's amendments recorded in `docs/ORCHESTRATION.md` (Gates). The tables below keep the
proposals as written; the amendments override them.
- **B1** applied in #73, amended: no nightly or `main` run; one approval-time CI run per code
  PR (`workflow_dispatch`) on a head that includes the latest `main`.
- **B2** a separate code slice (another lead).
- **B3** applied in #73 (`scripts/pr-check`, `scripts/merge-pr`).
- **B4** applied in #73 (`.claude/hooks/no-verify-hook.sh`; Q4 closed). Widened after the
  security review: abbreviations of `--no-verify`, quoted flags, `GIT_CONFIG_*`, `commit-tree`,
  `.git/hooks`, prek uninstall.
- **B5** applied in #73, without reserved ranges (A8 dropped).
- **B6** applied in #73 (`scripts/review-copy`).
- **B7** applied in #73 (`scripts/ci-usage`).
- **B8** applied in #73 (pass stamp, `scripts/pre-push-gate`).
- **A1** applied in #74 (review matrix by slice type, targeted round 2).
- **A2** applied in #74 (reviewer edits only in a `scripts/review-copy` copy).
- **A3** applied in #73 (items 3, 4, 8) and #74 (items 1, 2, 5, 6, 7).
- **A4** applied in #74 (slice handoff on the feature branch; manager handoff per milestone).
- **A5** applied in #74 (`docs/slices/TEMPLATE.md`).
- **A6** applied in #74 (subagent leads only).
- **A7** applied in #74, amended: only `reviewer-spec` gets `model: sonnet`.
- **A8** dropped.
- **A9** applied in #74 (about 400 production lines, excluding tests and docs).

**Sources.** `docs/orchestration-notes.md`, `docs/owner-questions.md`, the handoffs, the agent
files, `.claude/settings.json` and its hook, `scripts/gate`, the CI workflows, 71 merged PRs
with their review comments, 330 GitHub Actions runs, and the local session transcripts: the
manager, the M1 and M2 lead sessions, the four M3 app-session leads (01, 01b, 02, 03), the four
M3 subagent leads (04, 05a, 05b, 06) and their implementers and reviewers. Nine read-only
subagents read the transcripts and returned short findings. Transcript positions below are
`session:line`, where the line number is a line of the `.jsonl` file or of the condensed view
the readers used. The transcripts stay local.

Session ids used below: `MGR` the manager; `M1L` and `M2L` the M1 and M2 lead sessions; `S01`,
`S01b`, `S02` and `S03` the M3 app-session leads; `L04`, `L05a`, `L05b` and `L06` the M3
subagent leads.

## Key numbers
| What | Number | Evidence |
|---|---|---|
| Actions minutes used | 2,000 of 2,000 in 330 runs (CI 1,989) | runs API, summed per job, rounded up |
| Push + PR duplicate runs (fixed by #69) | 682 min (34 %) | 116 commits ran CI on both events |
| Docs-only changes running the full Rust gate (fixed by #69) | 957 min (48 %) | 156 runs on docs, spec and handoff branches |
| `gate full` duration | median 1.2 min on 11-20, 17.4 min on 11-21 (p90 26.6, max 28.5) | run 44906875919 |
| Test step (excluding e2e) | 474 s, then 1,108 s, then 1,510 s | runs 44785751121, 44887612090, 44906875919 |
| Why the test step is slow | arc-host tests that build guests run one at a time (`.config/nextest.toml` `guest-build`, `max-threads = 1`) | run 44887612090: dispatch 488 s, function 202 s |
| Feature PRs vs docs/spec/handoff PRs | 19 vs 51 | `gh pr list --state merged` |
| Feature PR size | median 1,795 changed lines (about 940 without tests and docs); all 19 over ~400 | same |
| Manager turns per slice | app-session leads 14–32, subagent leads 3–9 | `MGR` lines 3000 to the end |
| Manager wake-ups with no action | 33 of 54 (to line 3000), 34 of 44 (after) | for example `MGR:815`, `MGR:4550` |

## Proposals
Ranked by value within each track. "Rule change" means it changes a rule or a user decision and
needs the user. "Mechanical" means it makes the docs match practice, or adds tooling without
changing a rule.

### Track (a): docs and agent files
| Id | Change | Evidence | Expected benefit | Cost or risk | Files | Kind |
|---|---|---|---|---|---|---|
| A1 | **Review matrix by slice type, and a targeted round 2.** `reviewer-tests` and `reviewer-rust` on every code slice. `reviewer-security` when the slice touches the sandbox, generated code, network, secrets, money or `unsafe` (unchanged list), and no longer on every M3-style slice by default. `reviewer-spec` when the slice implements paper semantics or money rules; otherwise the lead's criteria mapping is enough. Round 2 runs only the types that raised a blocker or major in round 1, plus `reviewer-tests` when tests changed. Round-2 minors go out as one cleanup push that the lead checks (as in 05b and 06). | M3/04–06: 6 of the 7 non-tests round-2 runs found nothing new (for example "no findings" in rust 63-R2 and spec 68-R2). M3 tests reviewers found majors in 7 of 7 first rounds; spec found minors only in 6 of 7 (M1: 0 majors in 7 spec runs). Security found only Low items on 04 and 05a. Duplicates: at least 5 issues were reported by 2–3 types (#43, #50, #63, #65, #68). Counter-evidence: in M2, round 2 by spec and security found money bugs in 7 of 8 runs, so money and security slices keep their full round 2. | About 25–35 % fewer reviewer runs, with the M3-style mix (16 rounds, 64 runs in M3) | A missed issue on a slice classified too low. Mitigation: the lead records the classification in the spec, and the manager can add reviewers. | `docs/ORCHESTRATION.md` (Reviewers), `.claude/agents/lead.md` | rule change |
| A2 | **Mutation work only in a throwaway copy.** `reviewer-tests` (and any reviewer that edits files) makes its own copy at the PR head (`scripts/review-copy`, see B6) and never edits or checks out in the lead's worktree. In round 2 it mutates only code changed since round 1. Each agent's scratch files go in a subdirectory named after the agent. | Reviewers inherit the lead's worktree. Tests reviewer a7fec28 detached HEAD and ran about 15 edit/restore cycles in `L05b`'s tree while three other reviewers worked there. In M2/03 the security reviewer found a stray mutant disabling the monthly cap ("uncommitted change I did not make"), and `MGR:2163` spent a turn on it. Tests reviewers made 73 of the 133 refused "too complex" worktree commands. Tests was the slowest reviewer in all 8 rounds of 04–06 (13–43 min, while the others took 1–4 min). | No mutant can reach a push. Fewer refused commands. Round 2 tests runs about 2× faster (they recompiled for 32–46 mutants). | A copy costs one cold build (about 2–7 min). | `.claude/agents/reviewer-tests.md`, other `reviewer-*.md`, `docs/ORCHESTRATION.md` | mechanical |
| A3 | **Fix stale and contradictory docs.** (1) ORCHESTRATION.md says leads wait with "one blocking `gh pr checks <n> --watch`" (line 32); lead.md says short loops. (2) It still says "lead teammate per ready milestone" and "Lead (teammate, one per milestone…)" (lines 88, 114); the rule is one lead per slice. (3) The Gates table cites `TeammateIdle`/`TaskCompleted` hooks, which only fire for agent teams, which are not used. (4) "CI plus branch protection are the hard backstop": there is no branch protection. (5) "Use a mid-tier model for reviewer-rust/tests", but every agent file says `model: inherit`. (6) `docs/handoffs/manager.md` says "Polling CI with `gh` is avoided", while the manager ran 19 background `--watch … && merge` jobs. (7) `PLAN.md` still shows M3 "in-progress (lead: m3-lead session)". (8) Q4 asks whether to deny `--no-verify`, but `settings.json` has denied `git commit --no-verify:*` since the initial commit (see B4 for the gap). | Lines cited; `git log -S no-verify -- .claude/settings.json` shows `a1c3a28`. `MGR:5653`: a foreground sleep was blocked. | A fresh manager (step 4) starts from correct files | none | `docs/ORCHESTRATION.md`, `docs/handoffs/manager.md`, `docs/PLAN.md`, `docs/owner-questions.md` | mechanical |
| A4 | **Fewer docs PRs.** The slice handoff is committed on the feature branch before approval and merges with it (leads already drafted handoffs before merge, `S01:788`, `S03:556`). The manager updates `manager.md` once per milestone or at a compaction checkpoint, not after every merge. Orchestration notes ride in the next docs PR. | 51 docs/spec/handoff PRs vs 19 feature PRs. `MGR`: the manager handoff alone took 3 PRs in 20 min (#28, #30, #33) and 9 PRs after line 3000. Handoff PRs waited 17–28 min on CI (`L04:311`, `L05b:309`). Since #69 a docs run costs about 1 min, but every PR still costs a turn, a review and a merge. | About 1 PR and 2–3 manager turns saved per slice; one less CI run per slice if docs still trigger CI | The handoff describes the merged state before the merge. The lead fixes it in the approval round if the head changes. | `docs/ORCHESTRATION.md`, `.claude/agents/lead.md`, `CLAUDE.md` (standing approval wording) | rule change |
| A5 | **Spec template: behaviour, bounds, platforms.** Specs state the intended behaviour, not a mechanism. Anything excluded from a budget names what bounds it instead. Platform-specific tests are listed and need Linux evidence (CI or a container). "Mutation-confirmed" is the default bar for binding tests. Fixes from earlier slices that a slice touches get a regression test. | The 06 blocker came from the lead's own spec (`Handle::try_current()`; all four reviewers caught it, `L06:111`). The 02 DoS came from host time excluded from the guest budget with no bound. The 01b Linux-only test had never run before CI (SIGKILL vs SIGXCPU, `S01b:295`, about 25 min of CI cycles). The #56 outputs CPU DoS fix came back in #65 ("Sandbox sign-off verdict: NO at this head"). | Removes a class of round-1 blockers and the back-and-forth over binding tests (`S03`, orchestration notes) | Slightly longer specs | `docs/slices/TEMPLATE.md`, `.claude/agents/lead.md` | mechanical |
| A6 | **Subagent leads are the only default; drop the app-session paths.** Remove the Remote Control workarounds and the archive steps from ORCHESTRATION.md and the lead file. Keep app sessions only when the user asks to steer a lead. The manager does not answer a lead notification that asks for nothing. | Rotation stalls cost about 105 min between M3 app leads (27, 66 and 12 min) plus about 80 min of manager-side waiting (`MGR:3906`, `MGR:4281`: 4 of 7 `start_session` calls refused). 12 of 17 archive attempts were refused (`MGR:3250`–`5003`). With subagent leads: 3–9 manager turns per slice, and 2–3 h idle stretches with no polling. | Simpler rules, fewer manager turns | The user can't type into a subagent lead directly (no complaints so far) | `docs/ORCHESTRATION.md`, `.claude/agents/lead.md`, `docs/handoffs/manager.md` | rule change |
| A7 | **Reviewer models in frontmatter.** `reviewer-spec` and `reviewer-rust` get `model: sonnet` in their agent files. `reviewer-tests` and `reviewer-security` stay `inherit`, because they find most majors and build PoCs. | The spec reviewer already ran on Sonnet by brief in M3 (M3-end, "spec on Sonnet"). M1 used Sonnet for rust and tests and still found 5 rust majors. The doc and the agent files disagree (A3 item 5). | Cheaper review rounds, with the choice recorded in one place | The rust reviewer found the 06 blocker; check it on Sonnet for M4's builder loop, or keep `inherit` for high-stakes slices | `.claude/agents/reviewer-spec.md`, `.claude/agents/reviewer-rust.md`, `docs/ORCHESTRATION.md` | rule change |
| A8 | **Decision numbers reserved per lead.** The manager's brief gives each lead a range (for example D37–D39), recorded in `manager.md`; `scripts/next-decision` (B5) checks it. | The manager assigned or corrected D-numbers by hand at least 7 times (`MGR:678`, `MGR:889`, `MGR:1220`, `MGR:1547`, `MGR:2503`, `MGR:3259`, `MGR:3948`); collisions on D23 and D25 | No collisions and no lookups | Unused gaps in the numbering | `docs/ORCHESTRATION.md`, `docs/handoffs/manager.md` | mechanical |
| A9 | **A realistic slice-size target.** Use "about 400 production lines, excluding tests and docs", and plan hardening as its own slice up front (as 05a/05b did). | All 19 feature PRs were over ~400 changed lines (median 1,795; about 940 without tests and docs). M2 slices grew from 287 to 493 production lines under review (`M2L:1466`). | The target becomes something leads can plan against, not a rule that is always missed | none | `docs/ORCHESTRATION.md`, `.claude/agents/lead.md`, `docs/slices/TEMPLATE.md` | rule change |

### Track (b): hooks, scripts, CI
| Id | Change | Evidence | Expected benefit | Cost or risk | Files | Kind |
|---|---|---|---|---|---|---|
| B1 | **CI policy: local gates are the norm, CI is the backstop.** (1) Leads run `scripts/gate-pr <n> full` (new: clean worktree at the PR head, runs the gate, posts the result with the full head SHA as a PR comment). That is the approval evidence. (2) CI runs **once per code PR**, at approval time: `ci.yml` triggers on `workflow_dispatch` or on a `ci` label instead of on every `pull_request` push. It stays required for slices with Linux-only tests, because all local runs are on macOS. (3) No CI on `main` pushes for merge commits whose tree was already gated on the PR head; a nightly `main` run replaces it. (4) A monthly cap of **1,500 min** (25 % headroom), checked with B7: at 1,200 min, switch to local-only plus nightly. | 2,000 min used in two days. After #69 a slice still costs about 4.4 runs × 20 min ≈ 90 min (3.4 PR runs per M3 feature branch, plus the `main` push), so about 720 min for an M3-sized milestone, about 2 milestones a month. Fixed costs: daily audit about 60 min a month, docs runs about 30. The user found the outage by email (`MGR:5516`), not through tooling. | Per slice: 90 min now; 40 min with (2) alone; 20 min with (2)+(3); 8–10 min with B2. That is about 16, 37 and 70 slices a month, and about twice that with B2. | A merge that CI never saw on Linux: covered by (2) for code PRs and by the nightly run. Needs a change to the user's merge rule ("merges gated on CI"). | `.github/workflows/ci.yml`, `scripts/gate-pr` (new), `docs/ORCHESTRATION.md` (Gates), `CLAUDE.md` (Merges) | rule change |
| B2 | **Parallelise the guest-building arc-host tests.** Give each test its own guest target directory, or build the guest fixtures once per run (a nextest setup script or a build step) and share them read-only. Then drop the `guest-build` `max-threads = 1` group. | The test step grew from 474 s to 1,510 s in about 20 h and takes about 90 % of the job. Serial groups: dispatch 488 s, function 202 s, isolation 166 s (run 44887612090). Implementers spent about 30–50 % of their wall time waiting on cargo; cold `gate test` took about 7.5 min (implementer a218334). | Estimated `gate full` 17–28 min down to 6–10 min (not measured), with the same cut for every local `gate test` | A slice of real test-infrastructure work. Shared fixtures must not hide the build-isolation tests (`tests::isolation` keeps cold builds). | `.config/nextest.toml`, `crates/arc-host` test support, possibly `scripts/gate` | mechanical (needs a slice) |
| B3 | **`scripts/pr-check <n>` and `scripts/merge-pr <n> <sha>`.** `pr-check` prints the approval checklist: full head SHA, MERGEABLE, CI or `gate-pr` comment for that exact head, `unwrap`/`expect`/`panic!`/`unsafe`/`#[allow` added outside tests, dependencies added outside `[workspace.dependencies]`, ARCHITECTURE rows and D-numbers touched, docs-only or not. `merge-pr` merges with `--match-head-commit` and the full SHA, then fetches with a retry on the `cannot lock ref` race. | The manager composed this check by hand 22 times (13 before `MGR:3000`, 9 after; "My own checks agreed with the lead's report", `MGR:4256`). It typed "if green: merge, switch, pull" by hand 32 times. Ref-lock races: `MGR:1730`, `MGR:4199`, `MGR:5185`, `M1L:736`. A short SHA was rejected by `--match-head-commit` (`L04:261`). Leads polled `gh pr checks` in 28–41 calls each, about half their tool calls. | Manager approvals become one command plus judgement; fewer false failures | The script output must not be read as an approval: the manager still decides | `scripts/pr-check`, `scripts/merge-pr` (new), `docs/handoffs/manager.md`, `.claude/agents/lead.md` | mechanical |
| B4 | **Settings hygiene (Q4).** The existing deny `Bash(git commit --no-verify:*)` only matches that prefix, so `git commit -m x --no-verify` and `git commit -n` get through. Add a `PreToolUse` Bash hook that refuses `--no-verify` anywhere in `git commit`/`git push`, and `-n` on `git commit`. Remove the `TaskCompleted` and `TeammateIdle` hooks and `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS`: agent teams are not used, and the `gate fast` on idle never ran. | One `--no-verify` commit in M3/02, reset before push (orchestration notes). `.claude/settings.json` deny list; `a1c3a28`. | Q4 closed mechanically; settings say what is actually used | It edits agent permission settings, so the user approves | `.claude/settings.json`, `.claude/hooks/no-verify-hook.sh` (new), `docs/owner-questions.md` | rule change |
| B5 | **`scripts/next-decision`.** Prints the highest D-number on `main` and in every open PR diff, and the ranges reserved in `manager.md` (A8). | 7+ manual lookups and corrections, and 4 ARCHITECTURE greps (`MGR:752`, `MGR:868`, `MGR:2181`, `MGR:2468`) | No collisions; no manager turns spent on it | none | `scripts/next-decision` (new) | mechanical |
| B6 | **`scripts/review-copy <n>`** for A2: checks out the PR head into `$TMPDIR/review-<agent>-<n>` with its own target dir, in commands simple enough for the worktree guard. | 133 refused commands, 73 of them by tests reviewers. Reviewers that used `git archive` or rsync copies (a89f772, a910659, a82a367) had no conflicts. | Fewer retries; safe mutation | none | `scripts/review-copy` (new), `.claude/agents/reviewer-*.md` | mechanical |
| B7 | **`scripts/ci-usage`.** Sums this month's billable job minutes from the runs API (the billing endpoint returns 404 for this token). The manager runs it at each checkpoint and puts the number in `manager.md`. | The outage was found through the user's email at 90 % (`MGR:5516`); the manager then measured it in about 40 s (`MGR:5534`) | B1's cap becomes checkable; no surprise outages | About 5–20 API calls per check | `scripts/ci-usage` (new), `docs/ORCHESTRATION.md` | mechanical |
| B8 | **Don't run `gate test` twice per push.** `scripts/gate test` writes a stamp keyed by the tree hash (`git write-tree`, plus the toolchain) under `target/`. The pre-push hook skips the gate when the pushed tree has a passing stamp. Implementers stop running the gate by hand right before pushing. | Each push re-ran a gate the implementer had just run: 181–497 s per push, 2–3 pushes per implementer (implementers a218334, a826fb2, a14ce41); a commit took 563 s through its hooks (a79d233). The `SubagentStop` gate hook never had to block anyone. | About 5–15 min saved per implementer | It weakens a hook (a stale or forged stamp). Local only; `gate-pr`/CI are the backstop. | `scripts/gate`, `.pre-commit-config.yaml` | rule change |

### Summary
- 17 proposals: 9 in track (a), 8 in track (b).
- Rule changes (need the user): A1, A4, A6, A7, A9, B1, B4, B8 = **8**.
- Mechanical: A2, A3, A5, A8, B2, B3, B5, B6, B7 = **9**. B2 is code work and needs its own slice before M4 gets slow.
- Top 5 by value: B1, B2, A1, B3, A2.

## Considered and rejected
- **Drop `reviewer-tests` because it is the slowest.** It found majors in every M3 slice (13 in
  04–06) and in 5 of 6 M1 runs, all backed by surviving mutants. Make it faster instead (A2, B2).
- **Drop `reviewer-spec` everywhere.** In M2 it found the `max_cost` undercount, a reachable
  `cost() > max_cost` in round 2, and the Gemma BOS/EOS blocker. A1 keeps it for semantics and money.
- **Add rust-cache, prebuilt tools, or drop the release build in CI.** rust-cache is already
  on (via `setup-rust-toolchain`) and tools are already prebuilt. The release build is about
  0.3 min a run (about 5 %).
- **A self-hosted runner on the user's Mac.** No Actions minutes, but it runs PR code on a
  personal machine, and macOS can't run the Linux-only sandbox tests.
- **Buying Actions minutes or GitHub Pro.** That is a spend and an earlier user decision. Left to
  the user; B1 and B2 should make it unnecessary.
- **A `SubagentStop` hook that rejects long reviewer returns.** Reviewers have followed the
  "PR comment + ~15 lines" rule since #37; before that, full reports came back (about 90k
  characters in M1, 6.8k on average in M2).
- **A third review round for security slices.** Round 2 in M3 found new majors only from
  `reviewer-tests` (#36, #43). Cleanup pushes that the lead checks have worked (05b, 06).
- **App auto-merge on green.** Approval is pinned to a head SHA and CI is down; B3's `merge-pr`
  keeps the manager's decision explicit.

## What worked (keep, make explicit where noted)
- **Subagent leads.** Manager turns per slice dropped from 14–32 to 3–9. No rotation stalls.
  Agent ids survived two compactions (`MGR:5106`, `MGR:5292`).
- **One lead per slice, with reviewer reports as PR comments.** Lead peak context fell from
  256k (`S01`) to 152–158k, against 550k for the M2 lead that ran six slices.
- **Mutation-based test review and measured security PoCs.** They provided most of the evidence
  for majors and made triage quick (05b refused-read PoC, 02 DoS reproduced at 6.77 GB).
- **Reviewers start while CI runs** after the implementer's local `gate test`. About 15 min saved
  per round (`L05a:252`); no review was wasted on a red CI. Make this explicit in ORCHESTRATION.md.
- **Resuming the round-1 reviewers for round 2** with SendMessage: spec and rust took 1–3 min.
- **Approval requests that map every criterion to a test, with run ids.** The manager approved in
  under 40 s each time, and the approval was pinned to the head SHA.
- **Files are the memory.** Compactions were safe because the pre-compact checkpoint was in the
  repo (`MGR:2194` to `MGR:2286`). Rules learned mid-run went into the repo the same day.
- **Escalation discipline.** `deny.toml` changes, downloads, the CI outage and merging without CI
  all went to the user. Zero paid API calls in M1–M3.
- **The manager as a real reviewer.** It caught a contradiction in the context-stack rules (D23),
  the build-time code-execution hole that became slice 01b, the M2 budget upper bound, and an
  unsafe retry release.

# Orchestration review 2 (2026-11-22)

Done with the user after M4/03a. The user agreed to all of it and added milestone report pages.
`docs/ORCHESTRATION.md` now holds only the current rules; this section keeps the reasons.

| Id | Change | Why |
|---|---|---|
| C1 | `ORCHESTRATION.md` rewritten as rules only (235 → ~170 lines); `lead.md` points to it instead of restating it; CLAUDE.md's merge rule shortened | The rules lived in three copies mixed with history; review 1 found 8 contradictions between them. Every fresh lead re-reads all of it. |
| C2 | `scripts/merge-pr` runs `gate-pr` (full/docs) on the exact head and merges only on a pass; the lead no longer runs `gate-pr`, the manager no longer re-runs it | The lead's gate comment was only a claim (every agent posts as the same account), so the manager re-ran the same 5-minute gate. Now the gate is a precondition of the merge itself, and the approval is pure judgement. The gate uses a persistent target dir (clean source, incremental build). After review: `gate-pr` takes the expected SHA and refuses any other head; a code PR must contain the latest `main` before and after the gate (so the gated tree is the tree that lands); settings deny a direct `gh pr merge` (tightening only). |
| C3 | The lead's work ends at the approval request; no "ready to rotate" turn | The manager merges; one fewer manager turn per slice. |
| C4 | Spec review: one `reviewer-spec` pass on the spec before code; the spec template lists validation rules for model output up front | The M3/06 blocker came from the lead's own spec; M4/01 and M4/03a grew ~30 % in review from validation rules that could have been in the spec. |
| C5 | `scripts/mutants <n>`: cargo-mutants on the PR's changed lines, in a throwaway copy; `reviewer-tests` starts from its survivors | `reviewer-tests` was the slowest reviewer (13–43 min) because it wrote and built mutants by hand, and its mutation evidence found most majors. Principle 2: what a script can do, a script does. Trial: see below. |
| C6 | Slimmer handoffs (Next, Gotchas); orchestration notes only when something should change | Handoffs repeated the D-number text and the PR's review comments. |
| C7 | Milestone end: integration review of the whole milestone at `main` (not a diff), then a report page (`docs/milestones/`, published as an Artifact) with a demo, deviations, risks, the next milestone and ≤3 alignment questions; the manager continues unless one must wait | Every review looked at one diff; nobody checked a milestone as a whole against the paper. The user wants to stay aligned with little intervention: one short look per milestone instead of per PR. |
| C8 | Q6: a ~$2–5 live spike of S, B phases 1–4 and J when credits arrive, recorded as fixtures (user's decision, asked with the figure first) | Zero paid calls so far: every B/J prompt and parser is built against hand-written fakes, first tested for real in M5. |

**History moved out of `ORCHESTRATION.md`.** Leads were agent-team teammates, then app sessions
(M1–M3/03), then background subagents (A6, from M3/04), because app sessions could not be started
or archived on turns the user didn't start (rotation stalls of 12–66 min). CI ran on every push
until #69, then once per code PR at approval (B1, #73); Actions has been out of minutes since
2026-11-21.

**C5 trial (PR #79, merged after two review rounds with hand-made mutants).** `MUTANTS_BASE=fbe8774^1
MUTANTS_JOBS=4 scripts/mutants 79`: 116 mutants in 13 min (baseline 47 s build + 114 s tests),
92 caught, 12 unviable, **12 missed**, all in `crates/arc-build/src/implement.rs`
(`bounded_previous` 4, `cap_feedback` 1, `fit_prefix` 7: the control-character escape-size
branch and its boundaries). The manual review had not found these. Follow-up for slice M4/07 (builder hardening):
triage the 12 (some boundary mutants may be equivalent) and add killing tests.

# Orchestration review 3 (2026-11-22)

Comparison of our setup with cursor's pstack plugin (`github.com/cursor/plugins`, `pstack/`:
skills `interrogate`, `blast-radius`, `arena`, `swarm`, `correct`, `create-verification-skill`,
`show-me-your-work`, `statechart`, the `poteto-mode` worker rules and the Autopilot-full, Feature
and Session pickup playbooks), plus a look at how Codex has done here. The user went through each
proposal (pros, cons, evidence) on a private decision page and recorded a decision per item; the
notes below fold in their comments. **Nothing here is applied yet**: a lead applies the adopted
items, and `docs/ORCHESTRATION.md` changes only then.

pstack agrees with most of our principles already (scripts decide, evidence or drop it, files are
the memory, a cross-vendor second opinion). What it adds is stricter proof of findings, a stop line
for review scope, design drafts in parallel, and turning repeated lessons into tools.

## Adopted (user, 2026-11-22)
| Id | Change | Why | Main cost or risk |
|---|---|---|---|
| D1 | **`scripts/wait-pr`** waits on a PR: head past a SHA, or a done marker. The implementer's last act is a PR comment `ready <sha>` after its gate passes; the script waits for that marker on the current head. It tries `gh event listen` first and falls back to a 10 s poll. Each rule in ORCHESTRATION.md gets a short enforcer tag at its end (`[hook]`, `[script]`, `[settings]`, `[none]`) instead of a separate table. | Leads rediscovered how to wait for a resumed implementer in 5 notes (M3/04, M4/02, M4/08, M4/03c, M4/05). Polling the head alone gave false "done" signals (M4/03b, M4/05). `[none]` tags show the rules that rely on memory. | A script every lead depends on; `gh event listen` is in preview. |
| D2 | **Every finding states its proof level**: cited (`file:line`), walked (failure traced step by step), ran (a failing test, mutant or PoC), reproduced (real CLI or e2e). A blocker or major needs "ran", or a stated reason why it can't be run (API design, doc drift, paper semantics). | Mutants and measured PoCs carried most majors and made triage quick (review 1; M3/05b; M4/03a). | Longer rust/spec reviews; a trivial "ran" script still needs reading. |
| D3 | **Findings outside the slice become follow-ups.** A finding blocks the slice only if the diff introduced it, the spec's criteria cover it, or the diff newly reaches an existing bug. Others go to a follow-ups list in PLAN.md. Money and sandbox slices keep today's bar. **When they are done** (user's question): the milestone-end integration review goes through the list. Security or money items, and items the next milestone builds on, become a fix slice before the next milestone starts. The rest stay tagged with the milestone that will touch that code. More than 5 open mid-milestone → a cleanup slice right away. | Slices grew in review: M4/01 by about a third, M4/03a by 120 lines. Same pattern as M4/10 fixing the M1–M3 Codex findings. | M2 found that splitting after review costs more than it saves; follow-up debt if the list isn't worked. |
| D4 | **Several design drafts for one-way-door slices** (a trust boundary, WIT or on-disk formats, an open decision, or a slice the lead calls hard): Codex writes one draft and a Claude agent another, before the spec. The lead picks a base, folds in the rest, and records what it rejected in a new "alternatives considered" field of `docs/slices/TEMPLATE.md`. Codex also reviews the written spec (X3). Trial on the next such slice, then keep or drop. | The costliest mistakes started in specs: M3/06 (prescribed mechanism), M4/05 (trust model; nearly doubled the slice), M4/03c (two sources of truth for one cap). | About 2 extra runs per qualifying slice; drafts without code can be speculative. |
| D5 | **`docs/paper-notes.md`**: the paper's construction and invocation details in our own words, each point citing its section. Leads read it instead of re-fetching arXiv. Before merging it is reviewed by Codex with the paper supplied (X4) and by `reviewer-spec` running on Fable. | M4/04: every lead re-fetches the paper; suggested then, never done. The user's concern: a wrong summary would be wrong everywhere, hence two independent reviewers against the source. | Must be kept in step with ARCHITECTURE decisions that deviate from the paper; no excerpts (copyright). |
| D7 | **Question the spec when round 2 fails in the same place** (pstack: Attack the Premise). If round-2 majors land where round-1 majors were, the lead writes down the assumption both fixes shared and checks it against the spec, then amends the spec or escalates. One sentence in Slice cycle step 5. | M4/03c: a spec amendment kept the slice to two rounds. | Rarely fires. |
| D8 | **`scripts/watch-leads`**, run by the manager in the background. It exits, and so wakes the manager, only when a lead's branch or PR has had no push, commit or comment for 90 minutes, printing which lead and since when. The manager restarts it after it fires and after starting a lead. (The user's idea: a background command uses no context while things are healthy.) | Nobody watches for stuck leads today (user). The 90-minute threshold sits above the longest normal quiet stretch (a mutants run plus a 17-min gate). | False positives on unusually long runs; needs the lead branch names from `manager.md`. |

## Deferred
- **D6 `verify-arc` project skill** (pstack `create-verification-skill`): build `arc`, drive its flows on
  replayed fixtures, keep the output, with a doctor check. Revisit at the end of M4: PR #98 adds
  `arc build`, the first real flow, and the M4 demo can be the skill's first run.
- **D9 transcript condenser in `scripts/`**: write it at the next transcript review instead of
  maintaining it unused.

## Codex (adopted, user, 2026-11-22)
The user asked where Codex reviews would help more. Its record here so far:
- M1–M3 milestone review: 53 findings, none refuted, but inflated severities. 4 blockers and 29
  majors were claimed; 3 majors were left after triage (`docs/handoffs/manager.md`).
- PR #90: 9 of 10 findings confirmed, at least 5 that no Claude reviewer raised (gateway JSON
  arrays, lossy UTF-8, the D48 bound, retry-after over 60 s); most downgraded from major to minor.
- PR #95: all 4 majors accepted. PR #98 (open): 8 majors, including a FIFO that blocks `--replay`
  and U+001F in `--store` splitting `CARGO_ENCODED_RUSTFLAGS`.
- Nearly every PR report ends at about 7 minors: the findings are real, their sizes are not.

| Id | Change | Decision |
|---|---|---|
| X1 | Codex in round 1 of **every** code slice, not only sandbox, generated-code, secrets or money slices. If the ChatGPT plan quota becomes a problem, limit it to slices over about 300 production lines. | Adopted, together with X2 |
| X2 | Calibrate `scripts/codex-review`'s prompt: a severity rubric (blocker = a merge ships a security, money or correctness break on a reachable path; major = a wrong result or missing bound a test can show; otherwise minor), "no findings is a valid result", at most 3 minors on PR reviews, D2 proof tags. | Adopted |
| X3 | A `spec` mode in `scripts/codex-review`; Codex reviews the spec next to `reviewer-spec` on D4 slices. | Adopted, D4 slices only |
| X4 | `scripts/codex-review` fetches the paper (pinned arXiv URL and version, fail closed) into Codex's read-only worktree, outside git, removed on cleanup; Codex itself stays offline. Used for D5, milestone reviews and X3 specs with paper semantics. | Adopted |
| X5 | At milestone end Codex reads `docs/milestones/M<n>.md` with the handoffs, `owner-questions.md` and PLAN, and returns at most 5 decisions or weak claims for an "Attention" section of the report page (pstack `show-me-your-work`). | Adopted as a trial at the end of M4 |

**Where Codex should not run:** round 2 and fix checks (it starts fresh each run and re-raises
findings the lead already dismissed; resumed Claude reviewers take 1–3 min); gates, tests, CI or
hooks (not deterministic, quota not metered by the budget guard); as a reviewer of record or merge
vote (see the inflated severities); docs-only, handoff and notes PRs (except D5); test strength
(`scripts/mutants` does it deterministically); writing code or specs that land (it has no hooks,
and two authors would split ownership); anything that needs secrets, the network or paid calls.

## Rejected (user, 2026-11-22)
| Id | pstack idea | Why not here |
|---|---|---|
| R1 | Fresh subagents for every fix round | Resumed round-1 reviewers take 1–3 min, and round 2 still found new majors (#36, #43). |
| R2 | Merge without a rebase unless trunk can affect the patch | One workspace and lockfile make "can't affect" hard to judge; `merge-pr`'s "head contains main" can't be wrong, it only costs gate time. |
| R3 | Multi-vendor panels on every review and design question | Codex where it pays (above) covers the value; more panels mostly add triage noise. |
| R4 | TLA+ statecharts | Java and TLC plus a model to keep in step; `proptest` state-machine tests are the Rust-native route if needed. |
| R5 | Style skills (comment-sicko, unslop, TypeScript practices) | They fight the paper-fidelity doc-comment rule and target problems we don't have. |

## Applying it
One lead, docs and scripts only: D1, D2, D3, D7, D8 in `docs/ORCHESTRATION.md`, the agent files and
`scripts/`; D4's template field; X1 in ORCHESTRATION.md (Reviewers); X2–X4 in `scripts/codex-review`; X5 in
Milestone end. D5 is its own docs
slice (writing and reviewing the notes). D3's follow-ups list starts with the M4 integration
review.

## Applied (2026-11-22)
Before implementing, Codex (`gpt-6.2-astra`, read-only, at `9744b7b`) reviewed the plan; most of
its 13 points changed the design. Differences from the tables above:
- **D1:** `scripts/wait-pr` polls only. `gh event listen` has no comment event, and a missed event
  would hang a healthy wait. The marker is `ready <full-sha> <token>`: the lead gives each
  assignment a token, so a marker from an earlier round never matches. It is a coordination
  signal, not evidence (every agent posts as the same account). The slice PR is opened at spec
  time, so the marker and spec comments have a home.
- **D3:** CLAUDE.md's approval rule changed from "evidenced findings resolved" to "every confirmed
  finding has a disposition", or the two rules would contradict each other. Leads propose
  deferrals; the manager, who owns PLAN.md, records them in its new Follow-ups table. The sixth
  open item mid-milestone triggers the cleanup slice.
- **D4/X3:** the brief and the spec are committed before Codex sees them (`codex-review draft` and
  `spec` take a path and a commit). Drafts are input; the lead owns the text, and an open decision
  still goes to the owner.
- **D8:** `scripts/watch-leads` takes the active assignments explicitly (kept in `manager.md`),
  counts only activity it observed (head changes, new comments or reviews), keeps its
  observations across restarts, reports all overdue leads at once, and exits 11 for a monitoring
  failure instead of calling a lead idle.
- **X2:** proof level is independent of severity; Codex, read-only, reports *cited* or *walked*
  and never claims *ran*. The three-minor cap applies to its PR reviews only.
- **X4:** the script fetches arXiv's HTML for 2611.09891v1, checks a pinned SHA-256, and converts
  it to text in a private directory outside the review tree; any failure stops before Codex
  starts. The read-only sandbox does not stop Codex reading other files on the machine, so every
  report is now secret-scanned before it is saved or posted. Restricting what Codex can read is
  not possible with the current CLI flags; it stays a known limit.
- **X5:** a separate `attention` mode runs on the committed draft report, after the integration
  review, since the report doesn't exist when the milestone code review runs.
- **X1 extras:** `codex-review pr --head <sha>` refuses a moved head and keeps (not posts) a report
  whose head moved during the run; a repeated run with the same inputs reuses the report; the
  fallback model is tried only when the default is unavailable; quota exhaustion is exit 75.
- **Tests:** `scripts/tests/*.test.sh` (fake `gh`, `codex`, `curl`) and the hook tests now run in
  `gate test`, since the Rust gates and mutants never exercise shell scripts.
- **Codex review of #100** (at `c9ff94d`; the success-path paper test was dismissed, since it
  would need an override of the pinned digest):
  - B1: `codex-review` requires `codex login status` to report a ChatGPT login before any model
    call and refuses an API-key login (no OpenAI API credits); API-key variables are removed from
    Codex's environment.
  - B2: a Codex failure prints a fixed message and the path of the log, copied mode 600 next to
    the reports; the log itself is never printed.
  - B3: the report scan uses `gitleaks --ignore-gitleaks-allow`, so model output can't suppress
    its own finding.
  - B4: saved reports are keyed on a hash of mode, label, path, PR, SHA, model, effort and prompt
    version.
  - B5: `codex-review.test.sh` uses a stand-in gitleaks where none is installed (the Lima guest).
  - B6: `wait-pr` re-reads the head after a marker matches; `review-copy <n> <agent> <sha>`
    refuses a moved head, and reviewers get the SHA wait-pr printed.
  - M1: `wait-pr`'s deadline starts before the repository lookup (single gh calls stay unbounded:
    macOS has no `timeout`).
  - M2: a saved report goes through the same final head check as a fresh one before posting.
  - M3: quota exhaustion and a missing model are read from the log's last 5 lines only.
  - M4: `watch-leads --ack <label>` restarts the clock of an overdue lead the manager accepted.
