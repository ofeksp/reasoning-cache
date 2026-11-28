# Manager handoff

Living handoff for the **manager** session (see `docs/ORCHESTRATION.md`). It records what is
in flight and not yet captured by `PLAN.md`, `ARCHITECTURE.md` or the milestone handoffs, so the
manager can be compacted or respawned without losing state. Update it once per milestone and at
compaction checkpoints (`docs/ORCHESTRATION.md`, Manager).

Last updated: 2026-11-28 late night. **M5/15b merged (#268, D75)** at d918bc2: serve preflight reads the client (`records_fixtures`, `run_cap`; `ServeSession::open(store, env)`), live showcase/sweep build `arc` themselves at a clean HEAD and verify the run's private copy (SHA-256 + revision) before every paid step, `run.json`/`sweep.json` record `arc: {revision, sha256}`, exact hit-answer parser (`Unread` for cut/unparsed/missing), `fallback_matches` for fallbacks (07 `90 km/h`). No re-record. **Live runs recorded before d918bc2 cannot be resumed live.** `scripts/showcase --live` now builds the binary itself (the manual rebuild rule is kept as a cross-check). 15b deferrals (hardening freeze): build from a private checkout (cargo config under HOME/CARGO_HOME can still set rustflags/wrapper); a trusted build record outside the run dir. **All M5 slices are merged. M5 report published:** docs/milestones/M5.md, page https://claude.ai/artifact/PrdPojSZfknBFmF4fUQvFp (Codex attention: 4 of 5 items folded in; item 3, the container overflow check, was already done after the merge). Told the user. **2026-11-29: the user stopped the session and will discuss the report's questions later; they are recorded as owner questions Q9-Q12 (plus Q7, budget). Next session: bring Q9-Q12 and Q7 first; no M6 spec before the answers.** Milestone-end leftovers: `scripts/agent-stats --since <M5 first day>` summary into orchestration-notes, `scripts/clean-targets --dry-run` then clean, decide on stale worktrees (incl. `.claude/worktrees/agent-a24f287cb5c7ca88e`, `agent-ad7698f1e85679536`). Alignment questions: (1) seed match: option A = slots carry the seed's spelling, an M6 slice before the GSM8K harness (normalisation would bring back D68 d's wrong hit); (2) caches saved before 15a keep wrapping arithmetic: accept for showcase caches until option A's manifest change; (3) M6 starts with the variant check; (4) a held-out near-miss set plus N2. Then agent-stats, clean-targets, stale worktrees. No leads active; watcher stopped. Follow-ups still to record in PLAN: the triage section and the earlier list (10b1/08g/10b2/10c/M5/11, #251 r3, 13a, 13b, 13c, 14 handoffs, T's 4 rewording refusals, seed serves can't be recorded). Process: propose allowing clean-targets when the 30 GB floor blocks a gate. CI: Actions over cap, local gates only.

## RESTART POINT 2026-11-26 (after the orchestration round; next session starts fresh with /manager)
The user's order (2026-11-26): orchestration work first, then restart the session, then M5.
**Done in this session:** #206 merged (ORCHESTRATION.md simplified; manager call: no ci.yml, comment-only
script changes), #207 merged (`scripts/mark-ready` = implementer's last act, `scripts/propose-pr` for
`/propose`; r2 fixes by a fresh implementer), #204 merged at 2e8f386 (tooling/05: `scripts/context-budget`
PostToolUse hook warns subagents at 250k / hand off at 300k; CLI `scripts/context-budget <agent-id>`
gives a child's context; fix rounds go to a FRESH implementer; CI 45809105623 green). Main at 022ab62.
**Next, in order:**
1. **DONE 2026-11-26: 08a #198, 08d #192 merged by fresh leads.** Was: resume M5 with fresh leads under the new rules (no lead running now; the old agents are gone):
   - **08d PR #192** (head 4738477): spec amended 9cea8af (D4 fast accept: text values). Round 2 items
     for one fresh implementer: security MAJOR (single text value carries a number-free clause and the
     fast accept serves the cached answer) + minors (full-width digits, "a couple", "several", XII number
     words); spec 2 doc minors; rust 3 nits; reviewer-tests r2 MINOR (comment 7186208434: adjacent text
     slots trade words; `{{1}}kg` glued slot never serves, round 1 left it without a disposition).
     Old lead worktree `.claude/worktrees/agent-ab1bf8ea67f7d847c` (do not resume that lead).
   - **08a PR #198** (head 17d59da): round 1 done (tests 1 major + 3 minor, rust 2 minor + 3 nits, Codex
     comment 7186089233 unread), state comment 7186234516. Next: triage, fresh implementer r2.
   Both branches predate #204/#206/#207: the leads merge main before their next round. Replace the
   epochs in their assignment lines (the lead-assignment list below) when spawning, then start `watch-leads`.
2. **tooling/05 manager tasks:** H7 live check (first subagent past 250k should see the warning; if not,
   the spec's fallback applies) and R8 re-measurement after two code slices under the new rules
   (`docs/orchestration-notes.md`).
3. **Queued tooling:** tooling/06 (Codex before `ready` and in round 2), tooling/07 (`scripts/agent-stats`);
   they touch the same rules files, so one at a time and not beside another rules-file change.
- Old pause notes: tooling/05's first worktree `.claude/worktrees/agent-a157ed24e37ac49e4` is obsolete
  (clean at a142d69); `scripts/wait-pr` trailing-text miss is moot now that `mark-ready` posts the exact line.

## Start here (resumed manager, M4 slices done)
Start with `/manager` (takes the manager lease, runs `scripts/manager-status`). Reread `CLAUDE.md`, `docs/ORCHESTRATION.md` (now with orchestration review 3, #100: `wait-pr`,
`watch-leads`, Codex v3; and #104: gates share 2 machine-wide slots, `gate-pr`/`merge-pr` exit 75
when busy, a 30 GB free-disk floor), this file and `docs/owner-questions.md`. The M4 plan of record
is `docs/slices/M4/README.md`.

**User's instructions (2026-11-22).** Finish M4 completely. Only **after** M4 is done: (1) a proper
**design review** with the user (agenda includes `docs/ideas.md` I3, a cheap `live-lite` gate), then
(2) think about live runs. Do not propose or ask about paid runs before both.

**M4 state: every slice is merged.** 00, 01, 02, 03a–c, 04 (D44), 05 (D45), 06a (#87, D46),
06b (#98, D53), 07a (#103, D52 e–i), 07b (#97, D52), 08, 09, 10 (#90, D48), 11 (#95, D50),
12 (#91, D49), 13 (#96, D51), 14 (#107, D55). D54 was not used. Handoffs per slice in
`docs/handoffs/M4-*.md`.

**Quality track first (user, 2026-11-23).** The user asked for a whole-repo quality review
(Codex, 7 passes) and then to fix it with parallel leads, before the M4 integration review.
Plan: `docs/slices/quality/README.md`; triage: `docs/reviews/quality-2026-11-triage.md`.
- Merged: 01 #116, 02 #117, 03 #118, 04 #122, 08 #123 (no D-numbers used). Also merged from a
  side session, with the user's OK: #121 (`/manager`, manager lease, `manager-status`) and #125
  (discussion sessions, `/propose`, `docs/proposals/`).
- 06 #124 (scripts): merged 2026-11-24 at `361fe3f`.
- 07 #126 (one owner per shared contract): merged 2026-11-24 at `c810995`. D61 not used.
  Manager call: accepted +71 production lines (track rule is net reduction) because the growth is
  the documented shared modules plus a real fix (reuse `previous` now bounded); round 1's -4
  came from compaction the reviewers rejected. Don't trade clarity for a line count.
- 05 split at spec review: 05a #129 (arc-build test_support, narrower nextest group, gsm8k `?`)
  and 05b #130 (committed CLI replay fixtures via `RecordingTransport`, host fixture reuse,
  shared fakes). Accepted 05b's +111 test lines (production unchanged). D62 not used.
- **Track done 2026-11-24**; README outcome and PLAN note updated.
- GitHub Actions is blocked by a billing limit (jobs never start); merges rely on `merge-pr`'s
  local gate per the temporary Actions rule.

**Manager calls in the quality track (keep them consistent).**
- No runtime mode flags or invariants held only by a doc comment: #116's `trusts_analysis` was
  dropped on that ground. A net line reduction is required for production code, not for tests
  (06's +23 from reviewer-requested tests accepted; no `gate_test_env` exception).
- #123: accepted a scan work bound of 64 units/byte (worst case about 6 GiB at the 96 MiB fixture
  cap, user-run record jobs only).
- Nested-agent notifications (implementers, reviewers) often reach the manager instead of the
  lead: forward them to the lead with SendMessage.
- Merge gates: start one `merge-pr` at a time when leads are gating; `clean-targets.test.sh` B7
  failures came from a leaked waiter process (fixed in #124's test, which now tracks by PID). If
  B7 fails again, check `pgrep -fl 'perl -e'` for orphans before blaming code.

**Checkpoint 2026-11-24 (before a compact at the user's request).**
- **In flight:** two cleanup leads, started 2026-11-24. M4/15 (arc-build: triage groups 1+2, C10,
  D56; PRs 15a then 15b, D57) and M4/16 (arc-host/arc-cli/arc-llm: group 3 live-run guards, D58) merged 2026-11-24 as #135.
  Their assignment lines are below. After the compact, restart `scripts/watch-leads` with the args
  `scripts/manager-status` prints. If the lead agents are gone after the compact, inspect their
  branches and PRs and replace them from the handoffs.
- **M4 cleanup done:** 15b merged as #143 at `8cef4fb` (gate full). K and L follow-ups closed.
- **M5/01b merged** (#148, real weights, D59 relative per-layer tolerance 1e-5, manager call). **M5/03a
  merged** (#151). User answers on 03: re-ask scope left to the lead (keep bounded re-ask for content
  checks), narrower parameter values accepted for now (lead checks a fixed-depth record type in 03b),
  hidden-prompt estimate 4,096 calibrated on the first `live-lite` run.
- **D55 (e):** manager chose a watchdog slice 02c before the first live B run; 02a keeps live builds
  refused (A10). Leads must send escalations to the manager directly, not only in specs.
- **colima installed** (user OK, 2026-11-24): `--vm-type vz`, 4 CPU, 8 GiB; `colima stop` when idle.
- **GitHub Actions back** (user set a $15 limit, 2026-11-24): run `ci.yml` once per code PR at approval.
- **Architecture review page** for the owner: https://claude.ai/artifact/FEEoW1ZNFFNcHh5vNsCjkg (source
  `docs/overview/architecture-review.html`, #153). Open owner points: where the correct answer comes from
  in real use; serve-time answer check undesigned (IS spec must define it); M6 evaluation size.
- **02a merged** (#150, after CI fix #156: CI cache dropped arc-host's cargo-home marker). **03b merged**
  (#152; parameter values may be one-level records). A10 lift: whichever of 02b/02c merges last (manager).
- **Leads now:** 02c compile watchdog (container lead, PR #155, arc-host/arc-cli) and 04 `live-lite`
  (new lead, D62, arc-llm/scripts; never runs it). Next: 05 embedder wiring (arc-cli/arc-build) after 02c;
  02b after 02c. The first `live-lite` run needs the user's go with the lead's exact command and cost.
- **Container track done (2026-11-25):** 02c #155, 02b2 #161, 02b #159 merged; live builds unlocked
  (still `ARC_LIVE=1`, budget guard, D43 $10 cap; ask the user before any live build). Pre-live
  real-engine suite passed on `b9f84fe` (9/9, colima). M5/04 `live-lite` merged #158; its first run is
  the user's (in their shell): `(set -a; . ./.env; set +a; ARC_LIVE=1 scripts/gate live lite)`, about
  $0.01-0.03, cap $0.25. Then calibrate D61 d from its report, then the Q6 spike (ask with the figure).
- **M5/05 done (2026-11-25):** 05a #160, 05b #163 merged. **First `live-lite` run PASS** (user's shell,
  19/19, $0.001990). D61 d calibration: schema overhead 212-1,448 input tokens (largest: B phase 2,
  2,050 schema bytes); no call exceeded N=4,096 (closest 244 under); **keep 4,096** until Q6 checks
  Opus. The user agreed agents may run `live-lite`: lead M5/04b (D64, PR #165) builds
  `scripts/live-lite` (reads only the key, $10/month cap across runs, manager only); the user committed
  the allow rule `Bash(scripts/live-lite:*)` (ce0010f), deny list unchanged (the user kept `.env`
  unreadable on my advice). Next: Q6 spike slice (its lead computes the exact cost; ask the user before
  running), then IS1–IS4 + `serve()`. Cleanup/tooling slice still due (Follow-ups well over six rows;
  includes the `clean-targets` gap and the crate assessment the user agreed to: tracing, proptest,
  schemars, sysinfo, insta). clap replaces lexopt in the IS1–IS4 + `serve()` slice (PLAN Follow-ups).
- **Checkpoint 2026-11-25 (late), do these next, in order:**
  1. ~~Code tour~~ done: #173 merged, https://claude.ai/artifact/Lhh1DyH3VfSRHctz2oFZoB (source
     `docs/overview/code-tour.html`). Optional: republish the architecture review with a link to it.
  2. **Q6 spike slice:** spawn its lead (next D from `scripts/next-decision`). It builds a test like
     `e2e_live_lite` on Opus (S, B phases 1–4, J once on the seed problem), records replies as replay
     fixtures, and computes the **exact cost** from live-lite's token counts and Opus pricing. Ask
     the user with that figure before running; the run is the user's go, not `scripts/live-lite`.
     Also have it report whether B's prompt cache is ever read (live-lite: `cache_write` ~8.1k
     tokens, `cache_read=0`), and check N=4,096 on Opus (D61 d).
  3. **Cleanup/tooling slice** (may run beside Q6 if crates don't overlap): Follow-ups rows,
     `clean-targets` gap, crate assessment.
- **M5/06 Q6 spike merged (#176, D65, 2026-11-25):** built, not run. Expected ~$0.36 (likely
  $0.25-0.70), worst case $3.02 over 7 calls, cap $4.00 (`min(ARC_BUDGET_USD, 4)`). The run is the
  user's, in their shell, with no agent sessions active; exact command in
  `docs/handoffs/M5-06-q6-spike.md`. After a PASS: commit `crates/arc-build/tests/fixtures/q6_spike/`
  in a small PR (replayed test then runs in `gate test`), read the report (n-check vs N=4,096,
  timings), then write the IS1–IS4 + `serve()` spec. B `cache_read=0` is by construction (Follow-up).
  **Run by the user 2026-11-25: PASS**, $0.060960 (7 calls; Opus replies short, thinking empty),
  n-check ok (worst 1,206 under N on Opus: keep 4,096), B cache 6,088 written / 0 read (Follow-up:
  turn it off for Phases 1-4). S=36 correct, J pass, T `["Maya",24,0.5]`, Phase 4 graph right.
  Fixtures merged #178 (also: end-of-file-fixer excludes arc-build fixtures). Phase 3 `valid_range`
  can be a free-text cross-parameter constraint: IS spec must define a checkable range form.
- **tooling/04 merged** (#175, no D-number used; D65 is the last). Native pre-push hook installed
  here (`scripts/install-hooks` run 2026-11-25). Crate assessment `docs/reviews/crate-assessment-2026-11.md`:
  tracing now (first), proptest next; sysinfo/insta later; cargo-fuzz needs an NCSA exception (user);
  no schemars.
- **Next, in order:** (1) tracing adoption slice (lead; arc-cli/arc-build/arc-llm; roadmap item 3:
  per-phase timings, tries per function, stop rule), may run beside (2) the IS1–IS4 + `serve()` spec
  lead (spec first; roadmap items 2, 5, 6; ReTrace idea 2; the Q6 range finding; clap). Sequence
  their crate files. Then proptest.
  **Spawned 2026-11-25:** both. Manager call on D66's stop rule: verdict + summary + exit status 3,
  no persistent marker; plus a mid-build abort once failed functions already exceed the threshold
  share (median-tries arm stays end-of-build).
  **M5/07 merged (#180, 2026-11-25):** the manager withdrew its own early-stop instruction before
  merge (an Exhausted function already ends the attempt, D52 h, so within-attempt failing share is
  ≤ 1; the early stop killed the retry for ≤ 3 functions and never fired for ≥ 4). Stop rule now:
  median tries and failing share over all attempts, judged at build end; exit 3 for a saved cache
  with verdict `stop`. Accepted ~1,150 production lines (spec ~430): all spec/review-driven.
  **M5/08b merged (#186 at 4687bd5, D67 a):** typed Phase 3 contracts (kinds incl. `mixed`, bounds,
  conditions decided in exact decimal arithmetic after round-2 majors repeated round 1's float
  tolerance bug; spec amended by the lead), one shared contract check (`validate/contract.rs`),
  `From<&Parameter> for ParameterSpec` shared (follow-up closed), Q6 fixtures deleted. ~800 prod lines
  vs ~350 est., review-driven, accepted. Go for 08c (manifest v3) sent; add its assignment line when
  its PR opens. Q6 re-recorded by the user 2026-11-26 (run q6-spike-20261125T220259Z-55107): PASS,
  $0.066, n-check ok, B's Phase 3 states the cross-parameter rule as integral_product({{2}},{{3}})
  (E1 works); fixtures merged #190. 08c PR #188 open (round 2).
  **M5/08c merged (#188 at 62207c6, D67 b):** entry record, manifest v3 (provenance, embedder
  profile, tested tuples), load refusals, pre-call secret scan of query/transcript/golden. CI caught
  an e2e bug `gate test` misses (test paired a 256-d identity with the 768-d embedder; r4 fixed the
  test): leads now have implementers run the replayed e2e before `ready` when arc-cli/store change.
  Acknowledged outside the file list: `arc_llm::has_secret_marker`, `LlmClient::may_contain_secret`.
  Deferral accepted (per-root failure on a save-time secret hit, PLAN Follow-ups). 08d go sent;
  its inputs (tuple equality, LoadEnv identity, loaded provenance has no scanners: attach clients
  before any re-save) are in `docs/handoffs/M5-08c-manifest-v3.md`. Add its assignment line when its PR opens.
  08d PR #192 opened 2026-11-26 01:20Z; machine crashed overnight after the spec and Codex round-1
  reviews (Codex: 1 blocker, 7 majors). Lead resumed 08:5x to rerun tests/rust/security round 1.
  live-lite on 4687bd5: PASS (month total $0.0045 of $10).
  **M5/08 spec merged (#181, D67; `docs/slices/M5/08-invocation-serve.md`):** sub-slices 08a–08g,
  each its own PR. The lead is idle until #180 (tracing) merges: then message it to start 08b
  (typed Phase 3), then 08c; 08d needs 08b. Add its assignment line when its first sub-slice PR
  opens. After 08b merges: ask the user to re-record Q6 (D65 command, cap $4.00), then run
  `scripts/live-lite` on the new main; add the M6 build-time variant check row to PLAN.
- **M5/04b done:** #165 merged (D64). First agent run of `scripts/live-lite` PASS ($0.001993; month
  $9.998 of $10 left; key not in output). The manager may run it without asking after prompt or
  schema changes. Proposals #168 (review roadmap) and #170 (ReTrace lessons) accepted (#169, #171).
- **Process:** `CLAUDE.md` now forbids kill by name/pattern (#162) after an implementer's `pkill` killed
  a merge gate twice. Disk: free space hovers near the gate's 30 GB floor; delete finished worktrees'
  `target/` dirs.
- **Disk (older note):** the gate needs 30 GB free; `scripts/clean-targets` plus old worktrees' `target/` dirs (about
  60 GB in unchecked agent worktrees remains). An implementer's `pkill -f gate` killed a merge gate once
  (notes in `docs/orchestration-notes.md`).
- **M5/02 container (D60) and M5/03 schema replies (D61) leads spawned 2026-11-24.** Both may need
  `arc-build`: each must tell the manager its files before implementing there; sequence them (03a is
  `arc-llm` only). After 03: 04 `live-lite` (asks the user before each run), 05 embedder wiring.
- **Design review done (2026-11-24).** Decisions are in `docs/PLAN.md`, Post-M4 design review
  (M5 order, Q6 after `live-lite`, Haiku `live-lite` asked each time, no cache sharing before M7,
  Q1 answered). Agentic-roles proposal (#140): schema-enforced replies go first in the `arc-llm`
  track, before `live-lite`; B-as-agent is decided after the M5 live run. Next: once the cleanup
  leads merge, spawn the container, embedder and `arc-llm` (schemas, then `live-lite`) leads in
  parallel (each with its own D-number); check `HF_TOKEN` exists before the embedder
  lead downloads weights (never print it).
- **Was next: the post-M4 design review** (the user asked to start it right after the
  compact). Agenda:
  1. `docs/ideas.md` I3 (`live-lite`; now an M5 slice by the user's decision).
  2. The Q6 spike before the M5 specs are frozen (report attention item 1).
  3. Whether sharing caches between people or machines is a goal before M7 (D45; item 3).
  4. Q1 (Gemma token and download).
  5. M5 slice order and specs from `docs/PLAN.md`, M5 spec decisions.
  Live runs come only after the review.
- **Report shape:** the M4 report was reworked with the user. `docs/milestones/TEMPLATE.md` has
  the owner-focused shape (#136). The user's M5 answers are in `docs/PLAN.md` (#138).
- **Deterministic-machine proposal** (#137): parked by the user as `docs/ideas.md` I4. Its M5
  hooks are accepted. Tell the proposing session (`local_769917e7-…`) the outcome if not done.

**M4 closed (2026-11-24).** The user discussed the integration review with the manager. Report:
`docs/milestones/M4.md` (page https://claude.ai/artifact/7BuWVz8MCXimujtNA3Wseb). Decided by the user: **D56**, Stage 2 reuses J's
verdict for byte-identical evidence (triage spec m2). Next, in order: the **M4 cleanup slice** (triage
groups 1–3 + D56; `docs/reviews/M4-triage.md`, Proposed fix-slice grouping), the docs PR for spec
nits n1–n5, the **post-M4 design review with the user** (agenda: `docs/ideas.md` I3, a cheap
`live-lite` gate), then M5. The report's alignment questions ask whether the cleanup slice may start
before the design review (default yes) and whether C10 goes into it (default yes). C4, C6 and
D52 (i)(3) (compiler-lock cancellation / staged publish) go to the M5 container slice.

**Decisions the manager took in the last slices (record in the M4 report).**
- 14 / D55: generated components are capped at 4 MiB (`FunctionBuildConfig::max_wasm_bytes`),
  plus 1 MiB per function body; `HostConfig::max_component_bytes` stays 16 MiB. Measured: a
  ~16 MiB component took 122 s and +17 GiB to compile; GSM8K's is 123 KiB.
- 14: the managed cargo home moved to `cargo-home-v2` with an ownership marker, so old checkouts
  need no manual step (an old unmarked `cargo-home` is left alone, about 29 MiB of junk).

**Residuals going into the integration review** (details in each slice handoff):
- 07a: a primitive call already holding a build ticket may still send once after `build_cache`
  returns (cost-capped; needs cancellation in arc-host/arc-llm). Calibrate the pipeline cap
  defaults in M5. Response-byte counting misses unknown provider fields.
- 14: compile deadline in a child process and the swapped work-dir ancestor go to the M5 container
  slice; optional `catch_unwind` around compilation.
- 06b: the ledger's `eprintln!` may panic on a closed stderr (not verified as fixed; D50 already
  covers the replay FIFO/regular-file reads and API-key redaction).
- Flaky under load: `do_guest_time_is_shared` ("no spin of about 62.5ms found") failed once and
  passed on re-run; its calibration step may need the fix its budget got.
- Deferred past M4 (from M4-12): the candle `with_checksum_file` bound and the `url = "2.5.9"` floor.
- Stray comment on #107 (issuecomment-7087726640) is #103's security review, posted there by
  mistake through the shared scratchpad; left in place.

**Lessons from M4's last days (fold into the M4 report and orchestration notes).**
- Cold-cache timeouts: `merge-pr` gates in a fresh worktree; fixed by 07b (memoised guest builds,
  scoped watchdogs). Disk filled twice from agent worktrees' `target/` (5–9 GB each): delete
  finished agents' `target/` dirs, not their worktrees.
- Load: arc-host mutation runs reached load average 45 on 12 cores; use `MUTANTS_JOBS=1` and run at
  most three slices at once. Don't start `merge-pr` while a mutation run is going.
- Subagent completion notifications often reach the manager, not the lead: forward them. Several
  implementers died of stream stalls after pushing; check their worktree for unpushed commits.
- Parallel slices all append decision rows at the table end: expect an `ARCHITECTURE.md` conflict
  on each main merge; keep both rows in D-number order.
- Merging main into a branch can break it without a textual conflict (07a + 06b: a new struct
  field and a bigger future in arc-cli). `merge-pr` catches it, but budget a fix push.
- GitHub can lag a few seconds behind a push: `merge-pr` then sees the old head and refuses.
  Wait until `gh pr view --json headRefOid` shows the pushed SHA.
- Another session's PRs move main during a 5-minute gate; `merge-pr` refuses and the branch needs
  one more main merge.

**Paid calls.** The user bought $20 of API credits and put the key in `.env` (the manager has not
read it). Auto-reload off, no Console limit (Q2). Included $200 arrives about 2026-11-27. Nothing
paid has run. **Deferred by the user until after M4 and the design review** (above).

**Housekeeping.** Finished agent worktrees pile up under `.claude/worktrees/` (their `target/`
dirs filled the disk on 2026-11-22). Prune merged worktrees at the M4 end; leave other sessions'
worktrees alone. Another session also cleans old worktrees (2026-11-22).

## M5 integration review triage (2026-11-28, main 03415ef)
Sources: reviewer-spec (0 blockers, 3 majors, 4 minors), reviewer-security (0/0/2 minors), Codex milestone (`~/.cache/reasoning-cache/codex-review/M5-03415ef6368d-c7796d65ffb3e286.md`: 10 blockers, 5 majors, 1 minor, candidates).
- **Fix slice M5/15a (D74, arc-build/arc-host/guests):** Codex B1 (default `FunctionBuildConfig::new` compiles model Rust on the host; only the CLI uses the container; manager confirmed the default), spec major 3 = PLAN row D68 d seed match too strict (`$2.50`, `1,000`, `three`), Codex B7 guest `i64` overflow (enable overflow checks so it traps to fallback), Codex B9 `at_most` f64 cross-multiplication.
- **Fix slice M5/15b (D75, arc-serve/arc-llm/arc-cli/scripts):** Codex B4 = spec minor 4 = PLAN row 138 (session reads recording state and run cap from the lookup, not the client), Codex M2 (showcase/sweep attribute a recording to HEAD, not the binary; the stale-binary incident), Codex M5 (report parser splits a text answer at ` = `), Codex B10 (variant 07 `90 km/h` flagged mismatch).
- **M6 entry items (not M5 fixes):** spec major 1, fast-accepted new-number hits rest on a root run only on seed values -> the build-time variant check is M6's first slice; spec major 2, T's near-miss safety is measured in-sample -> a held-out near-miss set written independently of T's prompt, plus N2, before M6 reports any hit-safety number.
- **Already tracked:** Codex B3 (HF token in manifest, PLAN row), B6 (f64 noise, row added in #266), B7's class (row), B8 = N2 (row).
- **Deferred, After MVP (hardening freeze):** Codex B2 (`arc solve` writes a credential echoed by S), B5 (per-step cap race when caps change mid-sweep), M3 (showcase --check reads control files before bounds), M4 (nested-ledger RecursionError leaves the lock), security m1/m2 (bidi, U+2028 and autolinks in sweep/showcase reports).
- **Deferred to M6 harness design:** Codex M1 (public `Checked::answer` lets a library caller forge a `ServedAnswer`), spec minor 5 (refused primitive ends the serve as an error, not S), minor 6 (load threshold not in the manifest; `min_margin` always 0).
- **To do (spec minor 7, Codex minor):** record the handoff follow-ups in PLAN (the list in Last updated) and fix ARCHITECTURE.md:28 ("serve() itself in 08e").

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
  (none)
  add one line per lead when spawning it, remove it at merge. Keep them in this
  paragraph (no blank line before them): `scripts/manager-status` reads them from here.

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

## Pending manager notes (2026-11-26)
- 08g lead must take Codex B4 (macOS calibration file ACLs) and M8 (S text without an answer line) from #223's spec review, plus G5 (store-path check call sites).
- Codex B1 on 08d code CONFIRMED major (template + seed values not checked against the seed → wrong hit): fix sent to the cleanup lead (09a or 09c). B2 minor (whitespace runs in `same_words`) → Follow-up.
- 08e2 #217 merged 2026-11-26 (twice blocked: disk floor, then flaky `container-entry.test.sh` under load ~25; sent to 09b).

## Decided by the user so far
- **2026-11-26, showcase slice M5/10 after 08g:** the user wants a live-lite-style run where they see everything (generated code, every step, serves of reworded and new-number variants, the narration, a cache with several functions). Manager's plan (PLAN M5 row), user: "Yes, add it". The live build/record run needs the user's go with the exact figure.
- **2026-11-27, showcase 10c (spec #235):** user approved the live-run cap: worst case **$12.00** (build `ARC_BUDGET_USD=8`, S solve $0.50, 7 serves × $0.50; `demo/showcase/caps.env`; expected ~$1.10); runs only after 10b1 and 10b2 merge, manager tells the user before starting. Q1 recording live serves: "Opt-in flag" (a new serve flag allows `ARC_RECORD` only for questions from committed demo files; normal live serves keep refusing, F2), after the manager explained why serves refuse to record. Q2 `--judge-committee 2` for the showcase build only and Q3 live S solve: "Keep both".
- **2026-11-27, API credit:** the user reports $200 extra in API credit has arrived (owner-questions Q2/Q3). The project's demo budget stays $200/month (CLAUDE.md); recommended to the user: a Console monthly limit ≤ $200 as the backstop.
- **2026-11-27, standing live-run approval (user, this session):** asked what standing approval to work under, the user answered: "We can burn the entire 200$ until next Monday. The main goal is to speed up the process." So until **Monday 2026-11-30** the manager (only the manager; never a lead or other subagent) may run paid live runs without asking per run, up to **$200 total** across all of them, each run still under the budget guard with its own cap, each logged below (date, what, cap, actual spend, outcome) and the user told after each run. Priorities (user): the showcase 10c run, then **more seeds** and **threshold calibration**. This does not change the CLAUDE.md $200/month cap. **Live-run log** (earlier: live-lite ~$0.002 each, Q6 $0.061 and $0.066): (1) 2026-11-27 `arc build` Q6 Maya seed x3 (cap $8 each; container d60, recorded S transcript): all PASS, root validation attempt 1; $0.40, $0.35, $0.31; 2-3 functions; the root function needed 3-4 tries every run (10 compile errors, all `arc_guest` API misuse; one J narration fail per run); prompt cache writes, never reads. Artifacts /private/tmp/claude-501/live-maya-{1,2,3}/. -> slice M5/11. (2) 2026-11-27 `arc serve` x7 on live-maya-1 (cap $0.50 each, test calibration min_score 0.8 margin 0.05): 7/7 correct; hits: same 1.00, new numbers 0.96, reworded 0.98 (T ok), reworded+numbers 0.83 (T ok); fallbacks: name+pronoun change 0.85 (T not-equivalent: template's 'she' vs 'he', a safe missed hit), near miss 0.99 (T caught it), unrelated 0.42; $0.018 total; hit ~$0.0001-0.0002 vs S ~$0.003-0.005. Artifacts /private/tmp/claude-501/live-serve-maya/. (3) 2026-11-27 after M5/11 (#246): `arc build` Maya x2: all PASS, every function 1 try, $0.144 and $0.161, 63-74 s, Phase 5 cache reads 2,974 tokens per call after the first. (4) Q6 re-record (cap $4): PASS, fixtures #250. (5) 2026-11-27 showcase 10c live (cap $12, `scripts/showcase --live`, ANTHROPIC_BASE_URL unset; it pointed at api.anthropic.com): lemonade build 4 functions each 1 try, root validation attempt 1, $0.34; 7/7 serve outcomes and fallback reasons as predicted (07's '90 km/h' vs '90' is a cosmetic report mismatch); recorded and committed as e2e_mvp (#252). (6) 2026-11-27 M5/12 seed sweep live (`scripts/seed-sweep --live --budget 135`, worktree manager-live at 5284d07, summary /private/tmp/claude-501/seed-sweep-1/summary.md): **15/15 builds passed** (root validation attempt 1 everywhere; 52 of 57 functions accepted on try 1), $4.44 total (builds $0.17-0.53, mean $0.26; hit serve $0.0002 vs fallback $0.0047). 105 serves: **0 wrong hits / 47 hits**; 15/15 near misses and 15/15 unrelated fell back; match hit rate 62.7% (same 87%, new numbers 67%, reworded 67%, both 53%, subject 40%); false fallbacks 28/75: T not-equivalent 11 (mostly subject variants), fuel-trip answer-kind 5 (root returns a formatted string '22.50'), lake-cycle answer-missing 4 + value-type 1, unchecked-condition 4 (coffee-blend, painting-rooms), value-not-in-question 3; coffee-blend '54' vs S '54%' unparsed 3. Threshold calibration from the data: embedding scores separate cleanly (match min 0.848, dev pass min 0.760 vs unrelated max 0.559, dev miss max 0.617; per-seed min_score 0.69-0.73 sits in the gap), so no threshold change; near misses score 0.976-0.997 (above most matches), so only T separates them, and it caught 15/15. (7) 2026-11-28 on #259 head 4abc4ed: showcase re-record (cap $12; 6/7 as predicted, 03 reworded now falls back not-equivalent), Q6 re-record (cap $4, PASS), **live sweep 2** (16 seeds incl. book-payment role swap, $3.80, /private/tmp/claude-501/seed-sweep-2/summary.md): 16/16 builds, 0 wrong hits / 59 hits, role-swap near miss fell back, match hit rate 73.8% (same 100, new numbers 87.5, reworded 81.2, both 68.8, subject 31.2); false fallbacks: not-equivalent 13, equivalence-uncertain 4, unchecked-condition 4. The first try was refused by the then-present `Bash(ARC_LIVE=1:*)` deny rule; earlier runs (showcase 10c, sweep 1) had passed it only because the command put ARC_SHOWCASE_LIVE=1 first (told the user); the user then removed the live-run deny rules (ca9be99, "you are now allowed to run live runs"). (8) 2026-11-28 on #262 (13c) head 14360a7: showcase re-record, first try with a stale release binary (built 02:51 at 13b's 4abc4ed; showcase/seed-sweep do not rebuild; the lead caught it from the recorded T prompt), ~$0.32 wasted; plus one aborted start on the old head (one S call, cents) after a failed checkout; re-run after `cargo build --release --locked`: 7/7 as expected, 03 reworded now hits (437.5), ~$0.32 (/private/tmp/claude-501/showcase-13c-r2). Sweep 2's binary was 13b's (built 3 min after 4abc4ed), so its numbers stand. **Rule: `cargo build --release --locked` at the exact head, and check `git rev-parse HEAD`, before every live run.** (9) 2026-11-28 on #263 (14) head bc9c54e, fresh build: showcase re-record 7/7 as expected (~$0.29, /private/tmp/claude-501/showcase-14; recorded build has no `.round()`), Q6 re-record PASS (cap $4). (10) 2026-11-28 **live sweep 3** on main 03415ef, fresh build, 17 seeds, ledger $4.38 (/private/tmp/claude-501/seed-sweep-3/summary.md): 0 wrong hits / 63, no near-miss or unrelated hit (lunch-payment 06 and book-payment 06 fell back), match hit rate 74.1% (same 100, new numbers 88.2, reworded 76.5, both 52.9, subject 52.9 from 31.2); false fallbacks 22/85: not-equivalent 9, equivalence-uncertain 8, unchecked-condition 5; rounding 2 (cached root more precise than S's display). Scores: match min 0.835 vs unrelated max 0.559 and dev miss max 0.617; near misses 0.976-0.997 (only T guards them). A first launch without ARC_SHOWCASE_LIVE=1 exited before any call. Running total under the approval: ~$16.5 (Q6 untraced, under its $4 cap).
- **2026-11-27, hardening freeze (proposal #239):** 10c live run is the top priority; no new hardening slices or hardening follow-ups until the MVP passes on real output (except what 10c needs). Manager confirmed once with the user, recommending a case-by-case check for the budget guard, sandbox and secret handling; user chose **"As written"**: the manager may drop any guardrail that blocks progress, budget guard and sandbox included, without asking first, one revertible PR each, and tells the user afterwards. Manager still prefers the narrowest check that unblocks. **Guardrail drop log** (what, why, PR): (1) 2026-11-28 #260: `scripts/tests/gate-live-lite.test.sh` A3a (settings must deny `scripts/gate live` and `ARC_LIVE=1`) dropped and the H7 pinned deny list in `context-budget.test.sh` updated, because the user removed those deny rules (ca9be99) and main was red; who may start live runs is the CLAUDE.md/ORCHESTRATION rule.
- **2026-11-27, product scorecard (proposal #240):** accepted; a standing one-page owner scorecard Artifact, updated after every milestone and live run; first version before 10c.
- **2026-11-27, coding-agent harness (proposal #238):** parked with the agentic-roles proposal until after the M5 live run, then brought to the user together.
- **2026-11-26, subagent context goal:** about 300k or below per subagent (proposal `2026-11-26-subagent-context-budget`, accepted as tooling/05, lead running). Interim rule sent to running leads: fresh implementer per fix round.
- **2026-11-26, paid recording for calibration and `e2e_mvp`:** the user: "same as live-lite - this run is so cheap that i have no problem that you'll run it yourself whenever you want". The manager may run that slice's real T/S recording without asking (never a lead or subagent); the slice spec sets a hard per-run cap through the budget guard (manager's proposal: $1 per run), and the run is reported to the user afterwards. Covers only that recording, not `gate live` or other paid runs.
- **2026-11-26, 08a in parallel:** the user agreed to a second lead for 08a (clap, `arc-cli`) alongside 08d–08f (`arc-serve`); the M5/08 lead skips 08a and pulls main before 08g.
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
review, and only then live runs (2026-11-22). M5 spec decisions (2026-11-24): near misses in the MVP, IS1 threshold
calibrated on a dev set, `serve()` always falls back to S when unsure, container = Containerfile +
docker/podman CLI (colima on macOS), two judges with unanimity, a `live-lite` gate slice in M5
(`docs/PLAN.md`, M5 spec decisions).

## cargo-deny version drift (fix with M5)
cargo-deny 0.22.0 changed `advisories.unmaintained` to default to workspace scope; CI `gate full`
installs 0.21.0 via `taiki-e/install-action`. Plan: pin the version in CI, set
`unmaintained = "all"` explicitly in `deny.toml`, and add one reviewed ignore for `paste`
(RUSTSEC-2024-0436), in the candle backend slice (D33 notes).
