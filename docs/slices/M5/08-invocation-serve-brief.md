# Brief: M5 slice 08, invocation IS1–IS4 and gated `serve()` with S fallback (for independent design drafts)

Read `CLAUDE.md`; `docs/PLAN.md` (MVP target; M5 row; "M5 spec decisions"; "Post-M4 design
review", especially "Roadmap from the architecture review"; Follow-ups rows targeted at
"IS1–IS4 + `serve()`"); `docs/proposals/2026-11-25-review-gaps-roadmap.md` (items 2, 5, 6, 11, 17);
`docs/proposals/2026-11-25-retrace-lessons.md` (idea 2); `docs/ARCHITECTURE.md` rows D8, D12,
D13, D29, D31, D37, D43, D44, D45, D46, D49, D53, D61, D63 (and the paper, §2.2.2 IS1–IS4 and
Figure 1 `serve()`); `docs/handoffs/M5-05-embedder-wiring.md`, `docs/handoffs/M5-06-q6-spike.md`;
the real Q6 replies in `crates/arc-build/tests/fixtures/q6_spike/*.json` (what B's Phase 3 and T
actually produce). Code: `crates/arc-build/src/{root,store,artifacts,validate,driver,implement,library}.rs`,
`crates/arc-cli/src/{lib,args,build,embedder}.rs`, `crates/arc-llm/src/{lib,config,client}.rs`.

## Goal (manager, 2026-11-25; decision number D67)
Serve a question from a built, signed cache as the paper's §2.2.2 does: IS1 entry-point search,
IS2 parameter extraction by T, IS3 dispatch of the root in a fresh Context, IS4 the named results
plus the narration trace, inside a gated `serve()` (paper Figure 1) that falls back to S on a
miss or on any failed or uncertain step. This is what the MVP e2e (next slice) runs on replayed
fixtures: 2–3 variants of the seed (reworded, different numbers, both) must **hit with the right
answer**, an unrelated question and 1–2 **near misses** must fall back to S ("0 of the near misses
served", user 2026-11-25).

## Binding inputs (user decisions, quoted in PLAN.md)
- Any failed or uncertain step (no match, extraction fails its checks, cache error, failed answer
  check) falls back to S. **An unchecked cache answer is never served.**
- IS1 threshold calibrated on a ~10-question dev set with the real embedder (a later slice); **no
  guessed default for the MVP**; every match score is logged; IS1 logs the top two scores and
  their margin.
- Roadmap item 2, the serve-time answer check: extracted values have the right type and fit
  their range; the template re-rendered with them matches the question ("exact or normalised" is
  ours to pick); the top score beats the runner-up by a margin (value from the dev set). Any
  failure → S.
- Roadmap item 5: S/B/J/T model ids and the embedder profile in the signed manifest, **one**
  manifest version bump; a load under another embedder profile is refused (M5/05 handoff).
- Roadmap item 6: a miss log that is local, size-capped, and keeps raw question text only when a
  setting enables it. Misses and fallbacks are logged for offline review; **nothing changes the
  cache at run time**.
- ReTrace idea 2: record the parameter region each cache was tested on; outside it, lower
  confidence or a miss.
- Follow-ups due here: switch `arc`'s parser from lexopt to **clap** (keep D53's properties:
  OS-string values, a flag never taken as a separated value, clap's error text never printed raw);
  a shared `From<&Parameter> for ParameterSpec`; **a machine-checkable range form** (Q6: B wrote
  `valid_range` "non-negative number such that the morning count times the multiplier is a whole
  number", a free-text cross-parameter constraint); embedder settings in the signed manifest.
- "Correct" for caches without a golden answer means agreeing with S (later milestones; note it).
- Cache sharing stays per-user (D45 C); serving another user's cache is out of scope.

## Hard constraints
- No paid API call anywhere in tests; every model call through `LlmClient` (M2 guard). A live
  `arc serve` spends money (T on a hit, S on a miss): it needs the same live gating as `arc build`
  and a per-serve cost cap. Tests use replay fixtures or scripted fakes, free.
- Changing B's Phase 3 or T's request bytes invalidates the **real** recorded Q6 fixtures
  (`q6_spike_replay` in `gate test` would fail with a replay miss); re-recording costs about
  $0.06 and needs the user's go. Scripted fixtures (`arc-cli` build fixtures) regenerate free.
- No `unsafe`; `thiserror` in libraries, `anyhow` only in `arc-cli`; no `unwrap`/`expect`/`panic!`.
- Don't resolve an "open" decision; D8's threshold, margin and N are calibrated later.
- A parallel lead (M5/07, tracing, D66) is changing `arc-cli`, `arc-build`, `arc-llm` (maybe
  `arc-host`); it merges first. Name every file the design touches.
- About 400 production lines per slice: split into sub-slices (08a, 08b, …), each mergeable.

## Facts about the code (`main` at ba0d971)
- `arc_build::CacheStore::load(&LoadEnv)` returns `LoadedCache { library, entry_points }`;
  `EntryPoints` wraps `DescriptionRegistry<Arc<EntryRecord>>` (min score validated);
  `EntryRecord { root, component, digest, template, parameters: Vec<ParameterSpec { description,
  format_example, valid_range }> }`. Two keys per record: the template (`{{k}}` slots) and the raw
  seed query. Manifest v2, strict JSON, HMAC-signed (D45).
- `Builder::extract_parameters(query, specs, round)` is public (T, schema-enforced reply
  `{"values": [...]}` mapped to `{description: value}`, D44 f / D61); it needs a `Builder` (B's
  client, config, `BuildBudget`).
- `implement::run_function` (crate-private) dispatches a root with Phase 5's checks (fresh
  `Context`, the library's registry, narration at depth 0, planned outputs).
- Phase 3's `Parameter { description, value, format_example, valid_range }`: no type field; the
  PLAN's "explicit type next to the valid range" hook is not built. In the Q6 run B wrote values
  `"Maya"`, `24`, `0.5` and ranges "any person's first name …", "non-negative integer", the
  cross-parameter text above; T replied `{"values":["Maya",24,0.5]}`.
- No production S prompt exists (the live tests' `S_SYSTEM` is test code). `Role::Source` exists.
- `arc build` does not call S: the transcript is a file, so S's model id is not known to it.
- `arc` today: lexopt; subcommands `build`, `container-context`, no-arg role table. Embedder setup
  in `crates/arc-cli/src/embedder.rs` (gemma live, recorded vectors on replay, D63).
- Thresholds: `entry_min_score` and `do_min_score` 0.5 placeholders (D12, D49).

## Questions for the draft
1. **Placement and API.** A new crate (`arc-serve`, as the ARCHITECTURE table suggests) or a
   module in `arc-build`? The `serve()` signature, its outcome type (hit with answer and trace vs
   fallback with reason vs error), and what it needs from the caller (loaded cache, client,
   embedder, config, budget). What stays crate-private in `arc-build` and what must become public.
2. **IS1.** Threshold and margin configuration with no default (how does `arc serve` refuse to run
   without them, or where do they live?); what "runner-up" means when both keys of one record
   match (distinct records? and with a one-record cache?); what is logged.
3. **The answer check (the crux).** (a) The machine-checkable type and range form: does B's Phase 3
   produce it (schema change; Q6 fixtures go stale) or is it derived on the host (from what)? How
   are free-text cross-parameter constraints handled? (b) **Conflict:** an exact or normalised
   re-render of the template cannot match a *reworded* variant, which the MVP requires to hit.
   Propose what the re-render check compares (or what replaces it) so reworded variants can hit
   and near misses cannot; give options with trade-offs. (c) The tested parameter region
   (ReTrace idea 2): what is recorded (the seed values and Stage 2's rounds are the same
   question, so the region is one point today), and does leaving it lower confidence or miss,
   given that "different numbers" variants must hit? (d) Checks on the root's output (shape,
   planned outputs, narration) before an answer is served.
4. **IS3/IS4.** Dispatch path (reuse `run_function` or a new public entry), limits (D29), `lm()`
   and other primitives on serve (metered how?), the per-serve cost cap, what is returned (named
   results, which one is "the answer", narration trace) and how it is printed safely.
5. **S fallback.** S's prompt and reply handling (free text, caps), cost cap, how a fallback is
   reported. Replay fixtures for S in tests.
6. **Manifest v3.** Exact new fields (model ids per role and how S's id gets there; embedder
   profile id and dim; typed parameter specs; tested region; anything else), what a load checks
   and refuses, and v2 handling.
7. **Serve log.** Location, record format, size cap and rotation, what is kept without the raw
   text (hash? salted?), the setting that enables raw text, what is logged on hits too.
8. **CLI.** The clap switch and `arc serve`'s flags, live vs replay, exit codes, output.
9. **Split and files.** Sub-slices in merge order with a production-line estimate each, the files
   each touches, and which can start before the tracing slice merges.
10. **Tests and fixtures.** How the hit, miss and near-miss paths are proven free (scripted T and S
    replies, recorded embeddings), and the validation rules for every model reply (T, S).
Also list the alternatives you rejected and why.
