# Plan

The manager owns this file. Each milestone gets one lead (see `ORCHESTRATION.md`).
Status: `todo` · `in-progress (lead: <name>)` · `review` · `done`.

## MVP target (end of M5)
One seed problem and its problem class, end to end:

| Item | Purpose |
|---|---|
| 1 seed question (GSM8K-style word problem) | S solves it, B builds the cache (construction) |
| 2–3 hand-written variants: reworded, different numbers, both | must **hit** the cache: IS1 match + T parameter extraction + correct answer (the actual point of ARC) |
| 1 unrelated question | must **miss** and fall back to S |

Then grow: 5 seeds × 3 variants (M6), then a GSM8K/MATH-500 subset, then perturbation
generation by G with judges J (paper §evaluation).

## Budget
API spend for the demo: **≤ $200/month** (agents are on a subscription and don't count).
Rough cost at list prices (Opus 5.5 $4/$20 per MTok; Haiku 5.5 $0.10/$0.50 for prompts
≤100K):
- S solve, ~5K output tokens with thinking: ≈ $0.10
- B build, the paper reports 12–84× the source cost: ≈ $1–8 per seed
- T invocation: well under $0.01
- MVP live run (1 seed + variants): ≈ $2–10. Grown set (5 seeds): ≈ $10–45.

So the budget allows a handful of live runs a month. Everything else runs on replayed
fixtures for $0. The M2 budget guard enforces it.

| # | Milestone | Outcome | Status |
|---|---|---|---|
| M0 | Initial setup | Workspace, lints, gates, hooks, CI, docs | done |
| M1 | Runtime core | `Value` type, Context layer stack, description registry, `Embedder` trait + fake, flat cosine index | done (PRs #3 #5 #8 #10 #12 #13 #15 #16 #20; handoff `docs/handoffs/M1-final.md`) |
| M2 | Model clients + budget | Anthropic client (Messages API, extended thinking, prompt caching), record/replay fixtures, **budget guard** (per-run cap + monthly ledger, hard fail before a call would exceed it), role config; EmbeddingGemma 2 ONNX backend (superseded by D33) | done (PRs #4, #7, #14, #18, #19, #27, #36; handoff `docs/handoffs/M2-end.md`) |
| M3 | Cache execution host | D5 decided: wasm components in `wasmtime`; host primitives; run a hand-written cache end-to-end | done 2026-11-21 (handoff `docs/handoffs/M3-end.md`) |
| M4 | Builder pipeline | B's 5 construction steps (§2.2.1) with the implement → run → judge (J) → fix loop (max-iteration and cost caps) and the static narration check; root-level validation Stage 1 (correctness) + Stage 2 (N extraction round-trips); entry-point registration of template + original input | done 2026-11-24 (slices `docs/slices/M4/README.md`; report `docs/milestones/M4.md`, page https://claude.ai/artifact/7BuWVz8MCXimujtNA3Wseb; review `docs/reviews/M4-triage.md`) |
| M5 | Invocation + MVP | EmbeddingGemma v1 `candle` backend replacing the ONNX one (D33; weights download needs the user's OK); IS1–IS4, gated `serve()` with S fallback; **MVP e2e** (above) as an `e2e_mvp` test on replayed fixtures. Prerequisites: the **M4 cleanup slice** (triage groups 1–3 and D56, `docs/reviews/M4-triage.md`) and the container build environment (Q5, M4 entry conditions 2/5; with triage C4, C6 and D52 i(3)) before the first live B run. The post-M4 design review with the user comes before any live run | in-progress (M4 cleanup done: #134, #135, #143; 01 merged #145; 01b #148, 02a #150, 02c #155, 02b2 #161, 02b #159, 03a #151, 03b #152, 04 #158, 05a #160, 05b #163; first `live-lite` run PASS 2026-11-25 ($0.002); 04b #165 (agent-run `live-lite`, D64; first agent run PASS); 06 #176 (Q6 spike, D65); Q6 run PASS 2026-11-25 ($0.061, n-check ok, fixtures #178); tooling/04 #175; 07 #180 (tracing, build summary, stop rule at build end, D66); 08 spec #181 (D67, sub-slices 08a–08g); 08b #186 (typed Phase 3, shared contract check, D67 a); live-lite PASS on 4687bd5; Q6 re-recorded #190 ($0.066, PASS); 08c #188 (entry record, manifest v3, provenance, D67 b); #206 (orchestration rules simplified), #207 (`mark-ready`, `propose-pr`), tooling/05 #204 (subagent context budget) merged 2026-11-26; 08a #198 (clap, D53 a amended) and 08d #192 (`arc-serve` core, D67 c; fast accept only for a tested text tuple) merged 2026-11-26; tooling/06 #214 (Codex before `ready` and in round 2, `codex-review --since`) and 08e1 #213 (serve model calls, dispatch, per-serve budget, D67 d; 08e split into 08e1/08e2) merged 2026-11-26; Actions over its monthly cap (3,357 of 1,500 min on 2026-11-26): CI off, local gates only; 08e2 #217 (`serve()` flow), M5/10a #222 (`arc show`, D69 a), cleanup 09a #218 (D68 a–c), 09b #219 (tooling), 09c #225 (Phase 3 seed render check, one renderer, D68 d/e), 08f1 #223 (serve log store) and 08f2 #226 (serve record, D67 e) merged 2026-11-27; 08g #227, 10b1 #236, tooling/07 #229, M5/11 #246 (Phase 5 prompt, D70), 10b2 #245, 10c #252 merged 2026-11-27; **MVP passed end to end on real output** (showcase live run 2026-11-27, $0.37, recorded as e2e_mvp); live builds under the user's standing approval (manager.md); M5/12 seed sweep #251 merged and run live 2026-11-27 (15/15 builds pass, 0 wrong hits in 105 serves, match hit rate 62.7%, $4.44; thresholds need no change); M5/13a #256 merged 2026-11-28 (host-side false-fallback fixes, D72 a); M5/13b #259 merged 2026-11-28 (prompt changes, D72 b; live sweep 2: hit rate 73.8%, 0 wrong hits); M5/13c #262 merged 2026-11-28 (T's subject refusals, D72 c; showcase re-recorded, 03 reworded now hits); M5/14 #263 merged 2026-11-28 (answer precision, D73); live sweep 3 (17 seeds): hit rate 74.1%, 0 wrong hits, no near-miss hit; milestone end: integration review done 2026-11-28 (triage in docs/handoffs/manager.md); next: pre-M6 fix slices M5/15a (D74, build: host-compile default, seed match forms, guest overflow, at_most) and M5/15b (D75, serve/tooling: session recording check, binary provenance, report parser, variant 07), then the M5 report; **M5/10 showcase** (user, 2026-11-26: "Yes, add it"): `arc show --store DIR` (each function's source, signature, tests, narration; root template and parameters), `arc serve --trace LEVEL` (match, extraction, checks, cache run or equivalence call, S fallback), a seed with several sub-steps (criterion: build summary shows ≥ 3 functions), a demo script (build, show, serve ~6 variants: same, new numbers, reworded, both, near miss, unrelated) and a report page; its live run is recorded as replay fixtures (doubles as `e2e_mvp`) and needs the user's go with the lead's exact worst-case cost (a full live build is not covered by the live-lite exception); tooling/07 `scripts/agent-stats` (proposal 2026-11-26-agent-stats) after tooling/06) |
| M6 | Evaluation | Per-sample → master cache merge (§3.4, needed for >1 seed); grown set; SAcc, CAcc, fidelity, Build×/Savings× report; then perturbations (G + 2-judge committees, unanimity). From the roadmap (proposal 2026-11-25, user 2026-11-25): **Batch API** for S baselines, T, G and J (moved from M7; not B's loop); **2 of the 5 seeds from a harder class** (MATH-500 or similar); per-entry thresholds plus a minimum margin to the runner-up; seed coverage scored by false hits as well as passes; a judge-independence ablation (same candidates through J on another model); `arc cache rm`; targets: false-hit rate < 1% on G variants, break-even < 50 reuses on the harder class; at the end, design builds without a golden answer (M7). Spec inputs: ReTrace lessons 1–3 (`docs/proposals/2026-11-25-retrace-lessons.md`) | todo |
| M7 | Stretch | Compilation mode; builds without a golden answer (one S solve is the reference, no person involved; an optional second S at build time, disagreement → not cached; M6 measures whether it's worth keeping; user 2026-11-25); a service agents can call (after the miss-log retention rule and no-golden builds); I1 regex fast path (reuses the answer check's re-render); learn from misses; optional off-the-shelf local T (no training or fine-tuning of an LLM, user 2026-11-25; other model types are fine), only if M6 shows T is a large share of a hit's cost. *T fine-tuning dropped; Batch API moved to M6.* | todo |

**M5 spec decisions (user, 2026-11-24, from the M4 report's spec questions).** Binding inputs for
the M5 slice specs; each lead records the one it implements as a D-row.
- **MVP pass:** besides the 2–3 variants that must hit with the right answer and the unrelated
  question that must miss, 1–2 **near-miss** questions (look like the seed, need different
  reasoning) must fall back to S.
- **IS1 threshold:** calibrated on a small hand-written dev set (~10 questions: hits, misses, near
  misses) with the real embedder; every match score is logged. No guessed default for the MVP.
- **`serve()` when unsure:** any failed or uncertain step (no match, extraction fails its checks,
  cache error, failed answer check) falls back to S. An unchecked cache answer is never served.
- **Container build environment:** a standard image definition (Containerfile), run through a
  Docker-compatible CLI (`docker` or `podman`, auto-detected). Linux runs it natively (and CI);
  macOS uses colima (free, Lima-based; runs until `colima stop`) or Docker Desktop. Installed here 2026-11-24 with the user's OK: `--vm-type vz`, 4 CPUs, 8 GiB. Chosen for easy setup on
  new machines over bare Lima + nerdctl.
- **Judges:** two J members per check, both must pass (`judge_committee_size = 2`, unanimity, D38),
  with D56's verdict reuse.
- **`live-lite` gate:** added to M5 as a slice: a few real, cheap model calls (cents) that check
  real replies still fit the formats, run before any bigger paid run. Each run still needs the
  user's go (spend rule unchanged).
- **Hooks for a later deterministic mode** (`docs/ideas.md` I4): IS1 logs the top two scores and
  their margin, not only hit or miss; every Phase 3 parameter carries an explicit type (number,
  money, percent, …) next to its valid range; misses and fallbacks to S are logged for offline
  review. Nothing changes the cache at run time.

**Post-M4 design review (user, 2026-11-24).**
- **M5 order:** after the M4 cleanup, three parallel tracks in different crates: the container,
  the real embedder, and in `arc-llm` first **schema-enforced replies** then `live-lite`. Then the
  Q6 spike, then IS1–IS4 + `serve()`, then the dev-set calibration and `e2e_mvp`.
- **Schema-enforced replies (user, 2026-11-24, from `docs/proposals/2026-11-24-agentic-roles.md`):**
  an M5 slice before `live-lite`, so the paid runs test the format we keep. The wire types gain
  `output_config.format` (and strict tools if needed); T, J and B phases 1–4 get schema-valid
  replies, and a reply that does not match is an error, not a free-text re-ask. Amends D37 (and
  D38b, D39a, D44e where they reuse it). The spec first checks which configured models support
  it (Haiku too, for `live-lite`). No agent loop in this slice.
- **B as a multi-turn agent:** decided after the M5 live run, with its fresh-request cost and
  success as the baseline. Nothing of it is built before M6.
- **Roadmap from the architecture review** (proposal `docs/proposals/2026-11-25-review-gaps-roadmap.md`,
  accepted 2026-11-25). Into the **IS1–IS4 / `serve()` spec**, before it is frozen after Q6: item 2,
  the serve-time answer check (types and ranges, re-rendered template matches the question, a
  margin over the runner-up; any failure → S); item 5, model IDs and embedder profile in the
  manifest (one version bump, with the Follow-up row); item 6, miss-log retention (local,
  size-capped, raw text only by a setting). **Before the first live B build:** item 3, tries per
  function and per-phase timings (via `tracing`, crate assessment) and a stop rule (start: median
  tries > 3 or > 30% of functions failing after 5 tries → stop live builds). **MVP target:** 0 of the
  near misses served (user 2026-11-25). "Correct" for no-golden caches means agreeing with S (user).
  **Read before writing these specs:** `docs/proposals/2026-11-25-retrace-lessons.md` (ReTrace,
  arXiv:2611.14492): idea 2 (record each cache's tested parameter region; outside it, lower
  confidence or miss) for the serve answer check and per-entry thresholds; idea 1 (merge seeds at
  the Phases 1–4 analysis level, not from transcripts) for the M6 master-cache merge spec, which
  must say which level it merges at and why; idea 3 (a CPU check of S's intermediate numbers) as
  the no-model baseline of the M6 judge ablation.
- **Q6 spike timing:** after `live-lite` has checked the plumbing, and before the IS1–IS4 /
  `serve()` specs are frozen. The container, embedder and `live-lite` specs may be written now.
  The manager asks again with the exact figure before running it.
- **`live-lite` shape:** all roles on Haiku (role model override), hard cap about $0.25 per run
  under the budget guard and D43. It runs only when the user asks in the session (same rule as
  `gate live`); no standing approval.
- **Cache sharing (D45):** not a goal before M7. Keep the per-user key; revisit after M6 if wanted.
- **Q1:** the user accepts the Gemma terms and adds `HF_TOKEN` to `.env`; the ~1.2 GB download is
  approved, so the embedder slice tests with the real weights.

Dependencies: M1 → M3 → M4 → M5 → M6. M2 runs in parallel with M1 (different crates).

**Quality track (user, 2026-11-23):** a whole-repo review for simplicity, reuse, design and
Rust quality (`docs/reviews/quality-2026-11-triage.md`) runs as slices `docs/slices/quality/`
before the M4 integration review. **Done 2026-11-24:** 01 #116, 02 #117, 03 #118, 04 #122,
08 #123, 06 #124, 07 #126, 05a #129, 05b #130 (no D-numbers used).

## Follow-ups
Confirmed findings deferred out of a slice (`docs/ORCHESTRATION.md`, Slice cycle step 5). The
manager adds a row when it approves the deferral; the milestone-end integration review schedules
them. A sixth open row mid-milestone triggers a cleanup slice. **Hardening freeze (user, 2026-11-27, proposal `2026-11-27-hardening-freeze.md`):** rows targeted "After MVP (hardening freeze)" don't count toward that trigger and wait until the MVP passes on real output.

| Finding | Source | Why deferred | Target |
|---|---|---|---|
| Five capped readers (`arc_embed::read_capped` plus `arc-llm`'s replay loader copy) could share one function via a std-only leaf crate; today arc-llm keeps its own copy to avoid a new crate edge. | Slice quality/07 (PR #126) lead | Needs a new crate (layering decision) | Next cross-crate cleanup, if a leaf crate is wanted for other reasons |
| `.env.example` still describes EmbeddingGemma 2; agents can't open `.env*` files. | Slice M5/01 (PR #145) lead | Permission rule | The user, or a session they allow to edit it |
| The tokenizer id bound is derived from raw JSON, not kitoken's parsed specials (kitoken pin done in #160). | Slice M5/01b (PR #148) reviewer nits | Root `Cargo.toml` change / minor | Next arc-embed slice |
| macOS RSS is measured by running `/bin/ps`; a `ps` hanging to its 2 s timeout leaves 2 s unmetered for the compile watchdog. In-process measurement needs FFI (`unsafe`) or a crate. | Slice M5/02c (PR #155) | Needs `unsafe` or a new dependency | After MVP (hardening freeze, proposal 2026-11-27); was: Next arc-host slice |
| Size cuts skipped in 02b: make `build_function*` test-only (`arc-host/src/lib.rs`, `function_build.rs`), merge `run_group` with `run_group_with` (`arc-host/src/guest_build.rs`). | Slice M5/02b (PR #159) rust review | Files outside the slice; `arc-host` was out of bounds for M5/09a | Next `arc-host` slice |
| D52 (i)(1)/(i)(2) residuals: primitive requests and a queued save can still run after the wall-time deadline (bounded by D43 and the save rule). | Slice M5/02b (PR #159) | Recorded residual | After MVP (hardening freeze, proposal 2026-11-27); was: Revisit after the first live B run |
| `Executor::call` payload embedding is the caller's and outside `max_embed_time` (bounded only by D51's 1 MiB); measure the typical bytes-per-token ratio with the real tokenizer. | Slice M5/02b2 (PR #161) | Caller-owned / informational | After MVP (hardening freeze, proposal 2026-11-27); was: IS1–IS4 slice |
| `gate-linux --all-features` fails on aarch64: candle's `gemm-f16` 0.19 doesn't build there ("fullfp16"). x86 CI covers Linux; 05b target-gates `gemma` off on aarch64 Linux. | Slice M5/05 (PR #160) lead | Upstream crate | When candle/gemm fixes it, or a tooling slice |
| Agents could run an ignored live test directly (`cargo --config 'env.ARC_LIVE="1"' test …`) if the API key were exported in the shell Claude Code inherits (today it is not). Fix needs a user settings change (deny cargo `--config` env injection) or keeping the key out of that environment. | Slice M5/04 (PR #158) security m1 / Codex B2 | Only the user can change settings | After MVP (hardening freeze, proposal 2026-11-27); was: The user |
| `do`/`load` at score 0.5 can resolve a paraphrase with real vectors; the threshold needs calibration (the embedder profile is in the signed manifest since #188). | Slice M5/05 (PR #160) lead | Needs calibration | Calibration slice |
| B's prompt cache in analysis Phases 1–4: `cache_read` is 0 by construction (about 200 shared system-prompt tokens, under the 512-token cache minimum; each phase sends its own schema and data). Q6 run (2026-11-25): 6,088 tokens written at the 1.25× price, 0 read, about $0.008 wasted per build; turning B's cache off for Phases 1–4 is the likely fix. | Slice M5/06 (PR #176) lead | Not a bug; decide with Phase 5 caching | After the first live B build |
| Live runs (live-lite, Q6 spike) hold the API key in the test process environment during the run (readable via `ps -E` by the same user); pass it by file descriptor instead (needs a `live_from_env` change). Mitigation: run with no agent sessions active. | Slice M5/06 (PR #176) security m1 | Same exposure as live-lite; needs arc-llm change | After MVP (hardening freeze, proposal 2026-11-27); was: Next arc-llm slice, before routine live B builds |
| Adopt **proptest** (dev, `default-features = false, features = ["std"]`) for the parsers of model output (replies, source gate, escaping, capped readers). Later per the assessment: sysinfo (next arc-host slice), insta (prompt tuning), cargo-fuzz (needs an NCSA licence exception in `deny.toml`: the user's call). schemars: not adopted. | Slice tooling/04 (PR #175) A8 | One crate per change | After MVP (hardening freeze, proposal 2026-11-27); was: After tracing |
| Tracing spans inside `arc-host` for candidate compiles and component runs (D66 A7); today `arc-build` wraps those calls in `debug` spans. | Slice M5/07 (PR #180) lead | Optional in the spec; arc-host untouched | Next arc-host slice |
| A model refusal on a primitive call inside a cached entry ends the serve with an error instead of falling back to S (fails safe: no cache answer, S not called, no money leak; D67 d records it). Needs `MeterTicket::settle` to report a refusal. | Slice M5/08e1 (PR #213) rust r2 m1, security r2 residual, tests r2 | Needs `arc-host`, outside 08e1's files | M5 cleanup slice or the next `arc-host` slice |
| M6: a build-time variant check (run the root on new values and compare with S) so `extrapolated` hits are checked before serving (user's E4 answer, 2026-11-25). | M5/08 spec (#181), E4 | Out of MVP scope by the user's answer | M6 |
| tooling/05 follow-ups: the two older hook commands in `.claude/settings.json` are unquoted (`${CLAUDE_PROJECT_DIR}` with spaces); `scripts/context-budget --hook` starts python on every main-session tool call (~40 ms, silent). | Slice tooling/05 (PR #204) lead | Outside the slice's scope | Next tooling slice (06 or 07) |
| Scan each Phase 5 candidate source before it is compiled (today a key-shaped text reaches the compiler's build dir, and is resent to B as `previous`, before the driver's per-function scan) and each Stage 2 value set before it is dispatched and judged (today J sees it before the drop). B and T cannot know the key (inputs are scanned first, D67 b), so defence in depth. | Slice M5/09a (PR #218) Codex r1 2, 3 | Needs `implement.rs` / `root.rs` (owned by 08e2 then) | After MVP (hardening freeze, proposal 2026-11-27); was: Next `arc-build` implement slice |
| A cache saved before D68 c can hold a glued-slot template (`{{1}}kg`, `flag_{{1}}`, `{{1}},5`, `({{1}},{{2}})`); the loader still accepts it, and a boolean or comma-glued one can fast-accept at serve. Apply the glued-slot rule at serve eligibility, keeping load compatibility. | Slice M5/09a (PR #218) Codex r1 8, r2 3, r3 3 | `arc-serve` was out of bounds | After MVP (hardening freeze, proposal 2026-11-27); was: 08f2 or 08g |
| D68 d's seed match compares every slot, numbers included, by the renderer's exact form, so a seed that writes a value differently cannot match and is re-asked (its build can fail): a number not in shortest form (`$2.50`, `1,000`, `5.0`, `1e3`), a list in prose (`3, 4 and 5` for `[3,4,5]`), a number word (`three`), a text value B normalised, or a Phase 1 `input` B rewrote in more places than Phase 3's re-asks can show. Showcase seeds write numbers in shortest form and use scalar values only. A numeral tolerance is unsafe as such (a spelling can carry meaning, 09c round-1 Codex #2): it would need the entry to record that the seed needed a spelling change and refuse it as a fast-accept witness; a tolerant matcher for prose lists and number words would close the rest. | Slice M5/09c (PR #225) spec, C1 residual | Needs an entry-record change (for a safe numeral tolerance) and a prose-list and number-word matcher at build time | Next `arc-build` validation slice |
| **Must fix before the M5/10c live run** (assigned to 08g #227; fixed in its r1a, lands with it). D67 b's input scan passes the raw query/transcript/golden label to a live client's response-body scanner: prose with a backslash (LaTeX `\frac{1}{2}`) is not valid JSON and is counted as a possible key, so the showcase's math questions are refused before any call. Scan caller prose as a JSON string (keeping the response-body form for response-shaped text). | Slice M5/09a (PR #218) Codex r2 4, r1 pre-ready 6 | Pre-existing since D67 b; a D67 b decision | Manager to assign (probably 08g) |
| macOS extended ACLs, inherited entries included, are not checked on the store key directory (D45), the budget ledger (D18), the serve log (D67 e) or a live serve's calibration file (D67 f; M5/08g, Codex spec B4: a named ACL can let another account change the IS1 threshold): only owner and mode bits are. Not a regression (the key and ledger have the same exposure today). Consider `exacl` after a cargo-deny and maintenance check, refusing any allow entry for another principal, for all three together. | Slice M5/08f1 (PR #223), Codex r1 #2, security r2 m2 | Reading ACLs needs FFI (`unsafe`) or a new crate; project-wide, not the log alone | After MVP (hardening freeze, proposal 2026-11-27); was: Next slice touching the key directory or ledger checks, or the M5 cleanup slice |
| `Provenance::new` and the manifest's pre-save scan check the `arc-llm` markers and the configured clients' keys but not Hugging Face `hf_` tokens, which fit the model-id pattern, so a library caller's declared S id can carry one into the signed manifest (`arc build --source-model` refuses it at parse time since M5/08g). | Slice M5/08g (PR #227), Codex spec B7 | `arc-build` `store.rs` is outside 08g's files | After MVP (hardening freeze, proposal 2026-11-27); was: Next slice touching `arc-build` `store.rs` |
| A library caller can open a serve session with a client that records (`ARC_RECORD`) or has a lower run cap while the `lookup` it passes says otherwise; `open`'s refusals read the lookup, not the client. `arc serve` is safe (one lookup builds both). Fix: `LlmClient::is_recording()` and its run cap read by `open`. | Slice M5/08g (PR #227), Codex spec B4 (deferred from #217, Codex B1) | Needs `arc-llm` accessors and `arc-serve` `session.rs` (08f2's) | After MVP (hardening freeze, proposal 2026-11-27); was: Next slice touching `arc-serve` `session.rs` |
| `s_model` is missing from the serve record when S's reply settles above its estimate (the error path carries no model); needs an `arc-llm` error change. | Slice M5/08f2 (PR #226) A7 | Not money-affecting: the cost is still recorded | Next `arc-llm` slice |
| Flaky `arc-host` watchdog test `completion_after_deadline_before_next_poll_terminates` under machine load (failed once in #223's gate, passed on rerun). | Slice M5/08f1 (PR #223) gate | Pre-existing; timing-sensitive | Next `arc-host` slice |
| `--log-raw-question` on a live client drops the raw part of a question with a backslash (LaTeX): the serve log's extra scan (`crates/arc-serve/src/session.rs:277`) still uses `may_contain_secret`, whose "not JSON and has a backslash" verdict flags it. Switch it to `may_contain_secret_in_prose` (added by M5/08g) and flip the 08f2 test `a_raw_question_with_a_backslash_loses_its_raw_part_today`, keeping an assertion that a real key still drops the raw part. | Slice M5/08g (PR #227), Codex r1 5 (C5) | `session.rs` was outside 08g's files; 10c does not use `--log-raw-question` (manager, 2026-11-27) | After MVP (hardening freeze) |
| **Known wrong-hit class N2:** a gender-swapped rename plus a pronoun swap ("Nora has 30 and Sam has 20. She gives him ...") can make T's rendering byte-equal to the question, so T accepts and the cached root answers for the seed's roles (e.g. 43 where 17 is right). 13b accepted it too; no seed covers it. | Slice M5/13c (PR #262) spec/security r2, Codex r2 | Pre-existing; the fix needs pronoun slots in Phase 3 or the entry's original question in T's data (a re-record) | Pronoun-slot work (M6) or an 18th seed with N2 as its near miss; not a hardening-freeze row |
| **f64 noise in unrounded roots:** since D73 no intermediate rounds, so a break-even input (e.g. `[1,3,0.1,0,1,0.3]`) can return a tiny nonzero value where S says 0; the sweep report calls it `wrong`. Fix idea: normalise numeric answers to about 12-15 significant digits (a D73 amendment). | Slice M5/14 (PR #263) Codex r4 blocker | Not a materially wrong answer; needs a serve/answer-format decision | M6 or a serve slice; not a hardening-freeze row |
| Generated helpers can overflow `i64` for very large valid inputs (the recorded revenue helper wraps and could answer a loss). | Slice M5/14 (PR #263) Codex r4 major | Pre-existing class of generated-code fault | M6 build-time variant check |
