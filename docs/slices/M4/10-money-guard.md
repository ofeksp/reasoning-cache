# Slice 10: money-guard fixes from the Codex M2/M3 review (M4)

**Branch:** `m4/10-money-guard` **Depends on:** 05 (touches `arc-llm` only)
**Classification:** code; money: yes; sandbox, generated code, network, secrets, money or
`unsafe`: yes (money)
**Reviewers:** tests, rust, security, spec, codex (round 1)
**Size:** about 250 production lines, excluding tests and docs. One PR; if the implementation
runs well over 400 lines, the lead splits it into 10a (part A) and 10b (part B).

## Goal
Close the money-guard findings of the cross-vendor review that the triage confirmed
(`docs/reviews/M2-triage.md`, binding: verdicts, evidence and fixes; `docs/reviews/M3-codex.md`
blocker). Part A: the pre-send estimate depends only on what goes on the wire, and a paid request
the guard cannot bound is refused before anything is reserved or sent. Part B: a stop-worthy
guard outcome latches the run even when the awaiting `complete` future is dropped, plus four
client fixes. Decision **D48** (proposed) records the choices; the D24 and D34 rows are amended
where behaviour changes.

## Paper reference
n/a (budget guard, PLAN M2 requirement "refuse every over-budget call before sending it").

## Acceptance criteria

### Part A: pricing by wire type (B1, B2, m1, m5, m6, m7)
- [ ] **A1 (B1).** The pre-send estimate (`PriceTable::max_cost`) of a request depends only on its
      serialised JSON: two requests that serialise to identical bytes get identical estimates,
      whichever Rust variants built them. In particular a typed `InputBlock::Thinking`,
      `InputBlock::Raw(ContentBlock::Thinking{..})` and `InputBlock::Raw(ContentBlock::Unknown(v))`
      whose JSON is a `thinking` block all get the D24 opaque allowance; the same holds for
      `redacted_thinking`.
- [ ] **A2 (B1).** Every request content block is classified by its wire `type`. The guard can
      bound exactly these types: `text` (by bytes), `thinking` and `redacted_thinking` (D24
      allowance), `fallback` (by bytes: a marker that carries no hidden billed content; D48 notes
      the source and that the settle-time `EstimateExceeded` latch bounds an error here to one
      call). A paid request (any client mode that reserves through the `BudgetGuard`) containing a block
      of any other `type`, or a block with no string `type` / not a JSON object, is refused with
      a typed error before reserving and before any transport attempt; the error names the
      offending type (or says it is missing) and the message index. It does not latch the run
      and writes nothing to the ledger (nothing was spent); it is counted like other pre-send
      refusals in `RunReport` (D32). **The refusal is on the paid path only:** `PriceTable::max_cost`
      itself keeps returning an estimate for any request, because arc-build's `BuildBudget`
      meters free fake/replay clients through it (D43 e, `crates/arc-build/src/cost.rs:121`).
      Free clients (fake, replay) are unchanged: they still send such blocks.
- [ ] **A3 (B2).** D24's rule "`opaque_block_tokens` ≥ every role's `max_tokens`" is enforced:
      `LlmClient::live_from_env` (and the crate-private paid constructors) fail with a setup or
      config error naming the role and both numbers when any role's `max_tokens` exceeds the
      bundled `opaque_block_tokens`; and a paid request whose own `max_tokens` exceeds it is
      refused before reserving and sending, text-only requests included (reason, written into
      D48: any opaque block that reply produces could later be echoed by a role with a smaller
      `max_tokens`, so every opaque block a run can produce must fit the allowance). Both errors
      name the remedy: lower the role's `max_tokens`, or raise `opaque_block_tokens` in the bundled
      `config/prices.toml` (a code change, D18). Same paid-path-only placement as A2: `max_cost`
      keeps `max(request.max_tokens, opaque_block_tokens)` for free callers (BuildBudget; the test
      at `crates/arc-build/src/root/tests.rs:393` uses `max_tokens` 32000 on a fake and must keep
      passing), so the `max` is not dead code. Free clients are unchanged.
- [ ] **A4 (m1).** A `fallback` response block keeps unmodelled **outer** fields (siblings of
      `from` / `to` / `trigger`) and re-serialises them unchanged through `into_input` /
      `to_input`, as nested fields already do.
- [ ] **A5 (m7).** A settled reply whose top-level `model` is valid-looking but not in the price
      table is flagged (so it stops the run) even when `usage.iterations` priced every attempt at
      known models; each iteration is still priced exactly once (cost unchanged).
- [ ] **A6 (m5).** The price-bound test no longer derives its inputs from the answer: it checks
      `max_cost(request) ≥ cost(response)` on every stored replay request/response pair in
      `crates/arc-llm/tests/fixtures/replay/`, plus an equal-wire case (A1) and a cross-role case
      whose usage is specified independently of the request (a producer turn at the allowance,
      echoed into a request with a small `max_tokens`, billed `opaque_block_tokens` hidden prompt
      tokens per echoed block).
- [ ] **A7 (m6).** `tests/e2e_replay.rs` asserts that the S fixture's visible text carries a known
      intermediate step (`340 + 51`), on the existing fixture. **No fixture is re-recorded.**

### Part B: latch and client (M3, M4, M11, M1, m2)
- [ ] **B1 (M3, M3-review blocker).** A stop-worthy guard outcome (`stops_run`: `Flagged`,
      `EstimateExceeded`, ledger/lock/IO errors, at reserve, settle or release) latches the run
      even if the `complete` future is dropped or cancelled at any point after the guard work
      started. Scenario test (paid fake): settlement is held (e.g. on a held ledger lock) while
      `tokio::time::timeout(.., client.complete(..))` expires; the settlement is then released
      and returns a flagged result; the test waits until the guard work has finished (the settle
      line is in the ledger, or the latch is observable) without awaiting the dropped future;
      the next `complete` on any client of the same run returns `RunStopped` with **zero**
      transport attempts. Mutation check: moving the latch back into the awaiting future fails it. The D34 window stays as documented: a call
      already past the latch check before the outcome was written may still send under its own
      reservation.
- [ ] **B2 (M4).** In record mode, a fixture that could not be written stops the run for every
      client of that run before its next attempt, even if the client whose recorder failed is
      dropped without `finish`. The paid reply that triggered the failure is still settled and
      returned as today.
- [ ] **B3 (M11).** `complete` on a Tokio runtime without the time driver returns
      `SetupError::NoRuntime` (or a new setup variant saying the timer is missing) before
      reserving, for every client that uses the production backoff sleep (every public
      constructor, free or paid), instead of panicking at the first retry backoff. A test-only
      injected sleep need not be probed. Test: a current-thread runtime built without
      `enable_time`, a retryable fake reply, a client built through a public constructor.
- [ ] **B4 (M1).** A non-2xx body is an API error (`TransportError::Api`, retryable/releasable per
      D34) only if its top-level `type` is exactly `"error"` and it carries an `error` object
      with string `type` and `message`; any other body, JSON or not (e.g.
      `{"type":"gateway_error","error":{"type":"x","message":"y"}}` on a 500), is a non-API body:
      `Network { sent: true }` with the message `HTTP <status> with non-API body` (replacing
      "non-JSON body"; D34 amended), not retried, reservation left open.
- [ ] **B5 (m2).** `LlmError::is_retryable()` returns `true` exactly for the error class the
      client's retry loop treats as retry-eligible (status/sent rule **and** an acceptable
      `retry-after`; independent of `max_retries`, the latch and jitter): a 429 whose `retry-after`
      exceeds the 60 s cap, or a 429 without one, is `false`. The helper and the retry loop use
      one predicate; a table test covers 429 (none, ≤ cap, > cap), 500, 529, 400,
      `Network { sent: false/true }`.
- [ ] **D.** `docs/ARCHITECTURE.md`: new row **D48** (proposed) with the choices above (wire-type
      classification and the boundable set, refusal of unboundable paid blocks and of paid
      `max_tokens` above the allowance, latch set by the guard task, recorder publishes to the run
      latch, timer precondition, strict API-error shape, one retry predicate, the residuals);
      D14, D17, D24 and D34 rows amended to point at D48 where behaviour changed.

## Bounds
- Raw blocks of unknown wire type: not bounded by the estimate, so paid mode refuses them (A2),
  tested by the A2 refusal test.
- Opaque blocks produced outside this process (another run with other limits): bounded by the
  bundled `opaque_block_tokens` only if the producer respected it; any overshoot is caught at
  settlement (`EstimateExceeded`, which latches; B1 makes that latch cancellation-proof), so the
  overshoot is one call; worst case a request near the model's context limit at the dearest
  prompt rate. D48 records this residual.

## Validation rules for model output
- Request block `type` (A2): only `text`, `thinking`, `redacted_thinking`, `fallback` are
  boundable in paid mode; anything else, a missing/non-string `type`, or a non-object block is a
  typed pre-send refusal naming the message index.
- API error body (B4): top-level `type == "error"` and an `error` object with string `type` and
  `message`; anything else is a non-API body (`Network { sent: true }`).
- Served model (A5): the top-level `model` must be in the price table, independently of
  `iterations`; otherwise flagged.

## Tests to add first
All mutation-confirmed (a `scripts/mutants` survivor killed or a hand-made mutant shown in the PR).
- `pricing::tests::equal_wire_equal_estimate` (A1): typed, `Raw(Thinking)`, `Raw(Unknown)` thinking
  and redacted variants; serialised bytes asserted equal, estimates asserted equal and ≥ the
  allowance.
- `client::tests::paid_unknown_block_type_refused_before_reserve` (A2; or the `budget` equivalent): zero ledger lines, zero transport attempts, run not latched; a fake client still sends it and `max_cost` still returns an estimate for it.
- `client::tests::live_setup_refuses_role_max_tokens_above_allowance` and a paid-request
  `max_tokens` refusal test (A3).
- `wire::tests::fallback_outer_extension_round_trips` (A4).
- `pricing`/`budget` test: unknown top-level model with known iterations is flagged, cost equal to
  the iteration sum (A5).
- `pricing::tests::fixtures_price_bound`, `cross_role_echo_bound` (A6). The fixtures are tiny, so
  `fixtures_price_bound` is a regression guard only; the prompt-term evidence is the equal-wire
  and cross-role cases.
- `e2e_replay` assertion (A7).
- `client::tests::timeout_during_settlement_still_latches` (B1).
- `client::tests::record_failure_stops_other_client_after_drop` (B2).
- `client::tests::timerless_runtime_is_setup_error` (B3).
- `transport`/`http` test: JSON gateway 500 with a non-`error` `type` is `Network { sent: true }`, not retried, reservation open (B4).
- `client::tests::is_retryable_matches_retry_decision` (B5).

## Platform-specific tests
none (arc-llm has no Linux-only paths; `scripts/gate-linux` optional). Temp dirs in tests are
created 0700 so tests pass under umask 002.

## Out of scope
- Replay recorder and ledger hardening (triage M2, M5, M6, M7, M8, m3): slice 11.
- Re-recording any replay fixture (m6 prompt change): costs money, needs the user.
- Tighter estimates (`count_tokens`, producing turn's `output_tokens`): D24 follow-up.
- Anything outside `crates/arc-llm` except tests that need it; `arc-host`, `arc-build`,
  `arc-embed`, `arc-core` belong to slices running in parallel.
- A guard task that panics after its `complete` future was dropped (the panic already latches
  when the future is alive; the dropped case is recorded as a residual in D48).

## Spec review
`reviewer-spec`, https://github.com/ofeksp/reasoning-cache/pull/90#issuecomment-7077262225:
0 blockers, 1 major, 6 minor. Changed: A2/A3 refusals placed on the paid (guard) path only, with
`max_cost` kept total for arc-build's BuildBudget (major); A3 reason and remedy stated, `max`
kept for free callers (minors 2, 3); B4 message and shape aligned (4); B5 defined as the
retry-eligible class (5); B1 test waits for the guard work, B3 scoped to the production sleep (6);
A6 evidence note (7); D14/D17 added to the amended rows, worst case and fallback source in D48
(notes).
