# Triage: M4 integration review at b3d6dab (main)

Inputs: Codex milestone review (17 candidates: 5 blockers, 12 majors), Claude integration reviews
m4-int-spec (0/0/2 minor/5 nit) and m4-int-sec (0/0/2 minor/2 nit). Everything was checked
against the code at b3d6dab in a throwaway detached worktree, since removed. Scratch tests ran
with `cargo test -p arc-build --lib triage --release`:
- `parse_artifact::<Verdict>('{"pass":false,"pass":true,"critiques":[]}')` gives `Ok(pass: true)`,
  both bare and fenced (#3).
- `parse_artifact` of `{"source":..,"test_inputs":{"children":[3,4]}}` gives
  `Err("children[0] must be a JSON object")`. A nested `{"tree":{"children":[2]}}` gives the same (#5).
- `summarize(["x"], cap = 1)` gives `["… and 1 more problems"]`, 26 bytes listed (#15).
- `parameters()` with `valid_range = "\n" × 1025` reports no problems (#13).
- `numerals("add 1e3 units")` is `[]`, and `9007199254740993 as f64 == 9007199254740992.0` (#11).
- `template_slots("}}" × 65536)` takes 636 ms (release) and records 65,536 problems (#14).

**Summary:** 10 CONFIRMED, 5 PARTIAL, 2 DUPLICATE, 0 REFUTED. **No blocker or major remains after
re-rating** (5 blockers and 12 majors rated by Codex become 12 minor and 5 nit). All 17 fail
closed or only waste capped spend or local CPU. None lets model output reach a capability, spend
past BuildBudget or the M2 guard, or load an unsigned or unpinned component. The worst new items
are #5 (deterministic false rejection in Phase 5), #10 (a paper rule missing from Phase 3) and #2
(an operator-chosen `--store` can hold the signing key). Codex inflation on this milestone:
17 → 0 majors.

## Codex blockers (all re-rated)

**C1. Format retry puts model text in a host-attributed user turn: PARTIAL, minor.**
- Confirmed: `phases.rs:361-365` joins the problems into `prompts::reask` (`prompts.rs:243`)
  outside the `<untrusted-data>` envelope.
- The problems hold model text: serde's unknown-field name, raw (`phases.rs:461`), and
  `validate::quote` values (`validate.rs:362`, `{:?}`, which escapes control characters but not `<`).
- D37 records the re-ask as "B's reply + problems naming the id/slot/description", so this is
  documented design, not a regression.
- Impact: the text goes back only to the role that wrote it. Its assistant turn already holds the
  same text verbatim, and the next reply is validated again. A model already steered by the query
  gains nothing it lacked (J could simply answer pass). This is defence in depth.
- Fix (cheap): keep the reask text fixed and put the problem list in the escaped data envelope.
- Home: fix/cleanup slice (builder parsing).

**C2. `--store` can contain `store.key`: PARTIAL, minor.**
- Confirmed: `check_store_path` (`arc-cli/src/build.rs:84-104`) checks only path text and `..`,
  and `StoreKey::user` (`store/key.rs:38-43`) uses `<state>/reasoning-cache/store.key`.
- `--store <state>/reasoning-cache`, or an ancestor of it, passes the checks, so the key sits
  inside the store.
- Mitigations: the default store (`<state>/reasoning-cache/caches/<hash>`, `build.rs:72-77`) never
  contains the key. The key stays `0600` and owner-checked, and the sweep deletes only `<hex>.wasm`.
- The leak needs the operator to choose that path and then copy or share the directory. It is a
  footgun, not an attack path.
- Fix: refuse a store whose canonical path is the key's directory or an ancestor of it, in
  `CacheStore` as well (library callers).
- Home: fix/cleanup slice (store).

**C3. A duplicate `pass` member collapses before typed validation: CONFIRMED, minor.**
- Scratch test: `{"pass":false,"pass":true,…}` deserialises as `pass: true`, bare and fenced
  (`extract_json` builds a `Value` first at `phases.rs:471` and `:511`, last member wins).
  `deny_unknown_fields` on `VerdictReply` (`judge.rs:67-72`) does not catch duplicates through a `Value`.
- Impact: J's verdict is a quality gate on untrusted model output, not a security boundary. An
  injected J can write a clean `pass: true` anyway, and a well-behaved J writing contradictory
  duplicate members is improbable. Stage 1 and Stage 2 still re-judge the root against the golden
  label and transcript.
- Fix: reject duplicate keys while parsing (a small `Deserialize` visitor, or
  `serde_json::Deserializer` into a map that errors on a repeat).
- Home: fix/cleanup slice (builder parsing).

**C4. A later build of an accepted helper's source overwrites its component: PARTIAL, minor.**
- **Closed by M5/02b (D60 d):** publication never replaces an entry (`publish_component`), a component is reused only if this build published it, and `save` compares every alias with the bytes on disk.
- Confirmed in part: `try_candidate` always rebuilds written source (`implement.rs:738-741`), and
  `build_component` renames over `<sha256(source)>.wasm` (`arc-host/src/function_build.rs:540`, `:635`).
- It fails closed: `save` re-reads each component file and compares it with the pinned digest
  (`store.rs:414-418`), so an overwrite with different bytes ends in `DigestMismatch`. A load
  would also refuse it (`store.rs:651`, D52 i(3): "a replaced component fails digest
  verification at load").
- The trigger is rare: B must write byte-identical source for a different function, and the
  rebuild must give different bytes (cold builds only; warm per-source targets are
  deterministic in practice). The cost is a failed save of a validated build (capped spend).
- The "check every alias" part is real but also fails closed: two aliases of one name with
  different digests are refused at load with `ConflictingDigest`.
- Fix: reuse the accepted component for identical source, and check every alias in `save`.
- Home: later slice (with D52 i(3) staging), or the cleanup slice if cheap.

**C5. Helper `test_inputs` that hold a `children` list are always rejected: CONFIRMED, minor.**
- Scratch test: `{"test_inputs":{"children":[3,4]}}` and a nested `{"tree":{"children":[2]}}`
  both fail with "children[0] must be a JSON object".
- Cause: `positional_field` (`phases.rs:565-576`) recurses into every key except `value`. The
  Phase 5 `Asker` does not set `with_free_field("test_inputs")` (only T's `parameters` does,
  `root.rs:371`).
- The same happens for `operations`, `parameters` and `functions` keys in helper data.
- Impact: a deterministic, unfixable re-ask loop for that function until
  `max_function_iterations` runs out, then the build fails. Bounded by caps, with no
  integrity effect. It matters for tree- or list-shaped problems (unlikely in GSM8K).
- Fix: exempt `test_inputs` as a free field (one line plus a test), or apply the positional check
  only at schema locations.
- Home: fix/cleanup slice (builder parsing). Cheapest real bug in the list.

## Codex majors (all re-rated)

**C6. A held work/target lock blocks the deadline and the first Ctrl-C: DUPLICATE (D52 i(3)), minor.**
- **Closed by M5/02b (D60 d):** the lock wait polls `try_lock` and the build's cancel flag, which a dropped build future sets, so the deadline and the first Ctrl-C end it.
- Confirmed: `lock()` uses a blocking `File::lock` (`function_build.rs:576-583`), and
  `drop(runtime)` (`arc-cli/src/build.rs:314-317`) waits for it.
- This is exactly D52 (i)(3). 07a handed it to slice 14 (`M4-07a-pipeline-caps.md:8-13`), but
  14's handoff (`M4-14-build-env-compile-limits.md:7-20`) neither did it nor re-homed it, and
  `manager.md`'s residual list does not include it. **Process gap: the residual lost its home.**
- Impact: it needs a second concurrent build holding the same lock. A second Ctrl-C exits at once.
  A late publish leaves an orphan or replaced `.wasm` that load refuses by digest (fail closed).
  No spend.
- Home: put it back into the residual list, targeted at the M5 container slice (which reworks
  builds anyway) or a later arc-host slice.

**C7. New work can start after the wall deadline inside one poll: PARTIAL, nit.**
- Confirmed in shape: `timeout_at` polls the inner future before the timer (`driver.rs:459-465`),
  and `BuildBudget::open` (`cost.rs:222-231`) has no clock check.
- The overrun lasts one synchronous section, ms against a 2 h cap. The synchronous trigger is the
  replay transport, which is offline and free.
- A live call is async, so the timer fires at the next poll. A ready result that reaches `save`
  is intended (D52 e: "a started save always finishes").
- Home: no action (or a one-line clock check in `reserve` in the cleanup slice).

**C8. A timed-out build under-reports in-flight primitive spend: CONFIRMED, minor.**
- `failure(e, attempts, spent, usage)` uses only settled `spent()` (`driver.rs:426`), not
  `reserved()` (`cost.rs:204-207`). A primitive ticket held in a blocking dispatch settles later.
- The 03c handoff asked for "`spent`/`reserved`" in the report (`M4-03c-cost-cap.md:37-38`).
- Money is unaffected: the reservation counts against the cap, and the M2 guard and ledger record
  the real cost. Only the reported number is short, by at most one call per running dispatch
  (D52 i(1)).
- Related: sec nit-1 (primitive calls are missing from `PipelineUsage`).
- Fix: report `reserved` alongside `spent`.
- Home: cleanup slice, or with the D52 i(1) cancellation slice.

**C9. An invalid `ContextConfig` is refused only after paid phases: CONFIRMED, minor.**
- `check_inputs` (`driver.rs:503-519`) validates the builder and host config, not `env.context`.
  `Context::new` refuses `load_min_score` outside [-1, 1] only at the first dispatch
  (`arc-core/src/context.rs:137-141`).
- Library callers only: the CLI always passes `ContextConfig::default()` (`driver.rs:129`). The
  waste is capped spend for Phases 1–4.
- Fix: a `ContextConfig::validate` called in preflight.
- Home: cleanup slice.

**C10. Phase 3 accepts the whole problem as one parameter: CONFIRMED, minor (paper fidelity).**
- `prompts::PARAMETERS` (`prompts.rs:50-59`) does not state §2.2.1 Phase 3's exclusion of whole
  problem descriptions or narratives. `validate::parameters` (`validate.rs:103-133`) has no check
  for it, and `root.rs:332` only rejects template == query.
- Impact: a degenerate `{{1}}` entry key and a root that parses free text. That hurts cache
  quality and IS1 in M5, but Stage 1 and 2 still require correct answers. No security or money
  effect.
- Fix: add the rule to the prompt, and reject a template that is only slots (with no literal text
  left) when the isolated input has more than one sentence.
- Home: cleanup slice. Prompt text will be re-tuned in M5 live runs anyway.

**C11. Numeric value-independence misses exponents and conflates large integers: CONFIRMED, nit.**
- Scratch test: `numerals("add 1e3 units") == []`, and 2^53+1 equals 2^53 as `f64`
  (`validate.rs:421`, `:446-498`).
- This is a heuristic backstop to a prompt rule. "1e3" in a plan description is unlikely, and the
  large-integer case is a rare false rejection that costs one re-ask.
- Home: no action, or the cleanup slice if Phase 3/4 validation is touched.

**C12. No Phase 3 parameter-count cap: CONFIRMED, minor.**
- `validate.rs:104` checks only n > 0. The root payload uses all parameters
  (`implement.rs:369-381`, D39 b), while `max_function_io` applies to the plan's I/O lists
  (`validate.rs:230`). The 01 handoff asked for this cap (`M4-01-builder-phases.md:44-45`).
- Bounded by `max_reply_bytes` (128 KiB) and the host's D51 payload limits, so it is a mismatch,
  not an exhaustion path.
- Fix: cap n at `max_function_io` (or a new cap), checked in recognition and revalidation.
- Home: cleanup slice.

**C13. A whitespace-only `valid_range` skips the text bounds: CONFIRMED, minor.**
- Scratch test: 1,025 newlines give no problems (`validate.rs:128`). The value is kept in the
  entry and sent to T (`root.rs:280`), so in M5 every T call would carry it.
- Only a misbehaving B would write it. Bounded by `max_reply_bytes`.
- Fix: canonicalise a blank range to `""`.
- Home: cleanup slice (one line).

**C14. Stray-`}}` template scanning is quadratic: CONFIRMED, nit.**
- Scratch test: 128 KiB of `}}` takes 636 ms (release) and records 65,536 problems before
  `summarize` caps them (`validate.rs:138-150`).
- At most 3 replies per phase plus one revalidation in root. Local CPU only, bounded by
  `max_reply_bytes`.
- Home: no action, or a single-pass scan in the cleanup slice.

**C15. Retry list can exceed a tiny `max_reply_bytes`: CONFIRMED, nit.**
- Scratch test: cap 1 gives a 26-byte list. `summarize`'s own doc limits the guarantee to
  `cap >= MORE_LINE_BYTES` (48, `phases.rs:396-404`), but `validate` accepts any cap >= 1
  (`config.rs:330-334`).
- This is a degenerate operator config with no effect on safety.
- Fix: a minimum of 48 (or more realistically 1 KiB) in `BuilderConfig::validate`.
- Home: cleanup slice (one line).

**C16. X1 test fidelity (the variant only changes numbers; helper inputs differ from the transcript): PARTIAL, minor.**
- `VARIANT` differs from `QUERY` only in its numbers (`e2e_build.rs:33-39`). The `add` helper's
  `test_inputs` are 3/4 while the transcript says 24 + 12 (`:114-115`), and J is scripted to
  always pass (`:146-148`).
- The spec's "reworded variant with different numbers" is arguably met in letter. With a fake
  embedder a real paraphrase would not test semantic matching anyway (M5's real embedder does).
- The helper/transcript mismatch is cosmetic, because the J fake ignores the evidence. No
  production bug.
- Fix: use 24/12 and assert the J request carries them, and reword the variant's prose.
- Home: cleanup slice or M5's e2e_mvp.

**C17. Ledger creation `eprintln!` can panic and latch the run: DUPLICATE (06b residual; sec nit-2), minor.**
- Still present at `arc-llm/src/budget/ledger.rs:353`. It fails closed: the latch stops the run
  and nothing is spent. Raw control characters in the path also reach the terminal (a new detail,
  nit).
- Fix: `let _ = writeln!(stderr, …)` with `display_safe`.
- Home: cleanup slice (two lines). It has been carried since 06b.

## Claude integration reviewers (merged)

| # | Finding | Severity | Overlap / note | Home |
|---|---|---|---|---|
| spec m1 | Phase 1 `expected_output` computed but never used as Phase 5 reference (`implement.rs:453-456`; doc at `artifacts.rs:10-11` wrong) | minor | none | cleanup slice: pass it for the root candidate, or record in D41 d and fix the doc |
| spec m2 | Stage 2 rounds with T values == Phase 3 values re-judge byte-identical evidence; p^(1+N) false-fail risk, N×committee extra J calls (`root.rs:287-298`) | minor | none | cleanup slice or D44 d decision (owner-visible: affects spend) |
| spec n1 | D44 h: raw query vs `isolation.input` as second key, undocumented why | nit | none | doc |
| spec n2 | "against the golden label" wording (`lib.rs:35`, `root.rs:127`) | nit | none | doc |
| spec n3 | ARCHITECTURE concepts row lacks D43 / D52 e/h links | nit | none | doc |
| spec n4 | D44 b lacks "amended by D52 g" pointer | nit | none | doc |
| spec n5 | IS1 "exceeds" vs registry ≥ with tolerance (D13/D49) | nit | none | M5 IS1 slice cites D13/D49 |
| sec minor-1 | Nothing refuses a live `arc build` on a bare host before the container slice (`arc-cli/src/build.rs:214-225`) | minor | residual 14 | before first live B run: container slice or an `ARC_ALLOW_HOST_BUILD` refusal |
| sec minor-2 | `#[allow(..)]` arguments unchecked; `#[allow(long_running_const_eval)]` lets a candidate burn the full compile timeout (`arc-host/src/source_gate.rs:226`) | minor | none (Codex missed it) | cleanup slice, before first live run (`-Flong_running_const_eval` or allowlist) |
| sec nit-1 | Build primitive calls skip pipeline call/byte caps and `PipelineUsage` (`cost.rs:432`, `:460`; documented D46 f) | nit | related to Codex C8 | with C8 |
| sec nit-2 | Ledger `eprintln!` severity confirmed minor | nit | = Codex C17 / residual 06b | with C17 |

## Proposed fix-slice grouping

ORCHESTRATION requires a fix slice before close only for confirmed blockers and majors. **There
are none**, so M4 can close on this triage with the minors recorded. PLAN Follow-ups already has
6 open rows, which triggers a cleanup slice (`docs/PLAN.md:51`). I propose one **M4 minors
cleanup slice**, to land before M5's first live B run, in three PR-sized groups:

1. **Builder reply parsing (arc-build `phases.rs`/`prompts.rs`/`config.rs`).**
   - C5: `test_inputs` as a free field.
   - C3: reject duplicate keys.
   - C1: problems inside the data envelope.
   - C15: minimum `max_reply_bytes`.
   - C14: optional single-pass scan.
2. **Phase 3/4 validation and preflight (arc-build `validate.rs`/`prompts.rs`/`driver.rs`).**
   - C10: prompt rule and the slots-only check.
   - C12: parameter-count cap.
   - C13: blank `valid_range`.
   - C9: `ContextConfig` preflight.
   - C8: report `reserved`.
   - Spec m1: expected_output, or a D41 d note.
   - Spec m2: needs a D44 d decision first, so escalate it to the manager or owner (it affects J spend).
   - Optional: C11, C7 clock check.
3. **Live-run prerequisites (arc-host/arc-cli/arc-llm).**
   - Sec minor-2: forbid `long_running_const_eval`.
   - C17: fallible ledger notice.
   - C2: refuse a store containing the key.
   - Sec minor-1: refuse host builds unless the container exists or an opt-in is given (or fold
     this into the M5 container slice spec).

Not in the slice:
- C4 and C6 go with the D52 i(3) staging/cancellation work. **Re-add D52 i(3) to `manager.md`'s
  residual list and the M5 container slice spec**: slice 14 dropped it.
- C16 goes with M5 e2e_mvp, or the cleanup slice if it is touched anyway.
- Spec n1–n5 are one docs PR.
