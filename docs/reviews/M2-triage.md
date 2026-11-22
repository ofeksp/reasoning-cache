# Triage: Codex M2 review @ 0036cc3a9c0a (main)

Source: /Users/ofeks/.cache/reasoning-cache/codex-review/M2-0036cc3a9c0a.md
Method: read cited code at 0036cc3, traced callers on main (arc-build, arc-host = M3/M4), ran scratch tests
in a throwaway detached worktree (removed afterwards). No network, no paid calls.

Totals: CONFIRMED 16 · PARTIAL 6 · REFUTED 0.
Severity after triage: blocker 0 · major 3 (B1, B3, M3) · minor 19.
No finding is a reachable over-cap spend on any default path today. The worst real one is M3: a stop
latch can be lost after a flagged/over-estimate settlement, and the host's normal timeout path reaches it.

## Blockers (as filed)

B1 Raw(ContentBlock::Thinking) skips the D24 allowance. **CONFIRMED · major** (filed as blocker)
- pricing.rs:510-516 counts only typed InputBlock::Thinking/RedactedThinking. wire.rs:247 Raw is public.
- Scratch test: identical wire JSON (asserted equal) priced typed $0.143502 vs Raw $0.002702 (53x lower).
- Not reachable on main: into_input() always yields typed thinking (wire.rs:395-402); only caller
  arc-build/phases.rs:339 uses into_input. But Raw(Unknown) blocks (an unknown future opaque type) are echoed
  by the same re-ask path and priced by bytes only. Overshoot is caught after the fact (EstimateExceeded
  latches), so it is not refused before sending. Downgraded because no constructor exists today.
- Fix: price by serialized type (canonicalize Raw(Thinking/RedactedThinking) to typed before pricing and
  sending); give Raw(Unknown) the opaque allowance, or refuse it in paid mode; add an equal-wire-equal-estimate test.
- Slice: guard pricing.

B2 Role max_tokens override vs opaque_block_tokens. **PARTIAL · minor**
- config.rs:94-101 accepts any NonZeroU32 and nothing checks D24's "opaque_block_tokens ≥ every role's max_tokens".
- But per_opaque = max(opaque_block_tokens, request.max_tokens) (pricing.rs:517) covers any same-role echo.
  The only echo on main is the same-role re-ask (arc-build/phases.rs:283-345, one role per Asker). arc-host
  sends single user turns (arc-host/src/llm.rs:224-229). A cross-role echo does not exist today.
- Fix: in live_from_env, refuse when max role max_tokens > opaque_block_tokens, or use max over all roles.
- Slice: guard pricing.

B3 ONNX loader runs without the D3 external-data gate. **CONFIRMED · major** (filed as blocker)
- gemma/load.rs:441-444 commit_from_memory with no external_data.location check. with_sha256 (gemma/mod.rs:147)
  lets a caller pin any digest. D3 notes / M2-06 handoff:29-32 call this a hard gate before any .onnx is loaded.
- Latent: the `onnx` feature is off in every consumer (root Cargo.toml:20, arc-core/arc-build/arc-host
  depend on arc-embed without it). No .onnx digest is pinned (placeholder in config/embeddinggemma-2.sha256).
- D33: becomes moot when ONNX is removed (M5). Until then the rule still binds the shipped public API. The
  cheapest fix is to make GemmaEmbedder session creation return an error (or pull the removal forward), not
  to build the validator.
- Slice: embedder bounds / ONNX disable.

## Majors (as filed)

M1 ApiErrorBody.kind not required to be "error". **PARTIAL · minor**
- wire.rs:643-653 kind: String unchecked. transport.rs:96-104 → Api. budget.rs:576 releases Api at 0.
- Real, but D34 already says API-shaped errors are trusted only for the real API. A gateway can send
  type:"error" just as easily, so the fix narrows the hole without closing it. Cheap tightening.
- Slice: client latch/retry.

M2 Ledger closing record matched only by reservation_id. **PARTIAL · minor**
- ledger.rs:247-256 ignores run_id/role on close, does not require release cost 0, drops by_model (:108-109).
- The writer cannot produce such a line: ids are r{n} under the exclusive lock (budget.rs:441) and closes reuse
  the reservation's id/run/role (budget.rs:608-617). It takes an outside edit, which D18 lists as a user-level
  limitation. Defense-in-depth for the "corrupt ledger fails closed" promise.
- Slice: ledger hardening.

M3 Cancel during settlement loses the mandatory stop. **CONFIRMED · major**
- client.rs:507-510: settle runs in spawn_blocking (client.rs:597), and budget_failure (the only latch setter
  for Flagged/EstimateExceeded, :566-570) runs only in the awaiting future. If the future is dropped, the
  detached task still writes the flagged settle, but nothing latches. Reserve does not read flags back from
  the ledger (ledger.rs:110-113 IgnoredAny).
- Reachable: arc-host/src/llm.rs:236 tokio::time::timeout(call_timeout, client.complete(..)) plus task.abort()
  (:244). The window is narrow (lock+fsync, up to lock_timeout under contention).
- Spend is still recorded, so the caps hold for recorded spend. What is lost is the stop-after-one-call bound
  for an under-estimating guard.
- Fix: run `stops_run → latch.set` inside the blocking closure (pass the latch in), for reserve/settle/release.
  Test: cancel while settle waits on a held ledger lock.
- Slice: client latch/retry.

M4 Record failure not shared with other same-run clients. **PARTIAL · minor**
- replay.rs:364-369 queues per recorder; client.rs:210-214 Stop::reason checks only its own recorder.
- Record mode only (user-run live job). The result is a missing/refused fixture that surfaces later as
  ReplayMiss. No money or secret impact.
- Fix: give RecordingTransport the run latch and set it on failure.
- Slice: client latch/retry.

M5 Server-echoed credentials in errors/ledger. **PARTIAL · minor**
- transport.rs:46-47/100 Display prints the server's message verbatim. budget.rs:167-174 `clean` allows
  [A-Za-z0-9._:@-]{1,128}.
- The ledger path needs a gateway to echo the key as `model`, and a key with no `_` (base64url body, about
  23% of keys). The error path needs a gateway to echo the key in a message. The endpoint already holds the
  key, and arc-host map_error (arc-host/src/llm.rs:263-279) keeps these strings away from guests.
- Fix: redact HttpTransport's key from Api.message/request_id and from response-derived ledger fields.
- Slice: replay recorder / secret hygiene.

M6 Duplicate JSON members hide an escaped secret from the scan. **CONFIRMED · minor**
- replay.rs:266 Value keeps the last duplicate. :286-289 the literal scans miss the \u-escaped form.
- Scratch test: body `"x":"test-secret-value-42","x":"ok"` → no RecordError, fixture written with the
  escaped secret. Control (unescaped) → SecretDetected.
- Minor: the source must be the API or a gateway response containing the key. Model text cannot get the key
  (never in prompts).
- Fix: reject duplicate members (custom visitor) in the body and in nested JSON before writing.
- Slice: replay recorder.

M7 collect_strings memory blowup. **CONFIRMED · minor**
- replay.rs:315-316 clones `field` per string, :325 array items inherit the field. About (n/2)*(n/8) bytes
  for an n-byte nested-JSON text block: roughly 256 MB at a 64 KB reply, quadratic in ARC_MAX_TOKENS.
- Record mode only. An OOM abort leaves the reservation open (conservative).
- Fix: borrow field names (&str / indices), plus a total scan budget → RecordError::Unscannable.
- Slice: replay recorder.

M8 Repeated identical requests overwrite the fixture. **CONFIRMED · minor**
- replay.rs:344 rename to key path. replay/tests.rs:374-387 asserts last-wins. arc-build/root.rs:381-397
  judge may repeat a request.
- A fidelity issue, not safety: divergence shows up as a different path or ReplayMiss on replay.
- Fix: fail recording on a conflicting response for an existing key within a session (simplest), or an
  ordered list per key.
- Slice: replay recorder.

M9 Embedding prefix copy before the byte cap. **CONFIRMED · minor**
- gemma/mod.rs:193-196 allocates prefix+full text per row. tokenize.rs:83-87 caps only afterwards.
- Up to 256x amplification needs one string aliased 256 times by an in-process caller. Otherwise it is
  a 1x copy. Guest descriptions reach it one at a time under host JSON caps.
- Not ONNX-specific (prefix + kitoken path carries into candle per D33). Still binding.
- Fix: cap text to max_bytes - prefix.len() on a char boundary before format!.
- Slice: embedder bounds.

M10 ORT runtime identity if another consumer inits ort first. **PARTIAL · minor**
- load.rs:353-358 records path/digest after init_from. No second ort consumer exists in the workspace.
  The ort first-init semantics are unverified here.
- Moot after D33 removal. Covered by "disable ONNX" in B3.
- Slice: embedder bounds / ONNX disable.

M11 Timerless runtime panics on retry backoff. **CONFIRMED · minor**
- client.rs:299 tokio::time::sleep. :481 checks only Handle::try_current. A retryable reply on a runtime
  without enable_time panics (tokio behavior).
- Documented precondition (client.rs:254). The reservation stays open (conservative). arc-host rejects
  current-thread handles (D25), but not a multi-thread runtime without time.
- Fix: before reserving, probe the timer (e.g. poll a zero-length tokio::time::sleep inside
  catch_unwind, or spawn it and map a JoinError panic) and return SetupError::NoRuntime.
- Slice: client latch/retry.

M12 Predictable temp paths in ONNX dylib tests. **CONFIRMED · minor**
- load.rs:419-426/453 temp_dir()+pid, create_dir_all, write+chmod follow symlinks.
- Shared-/tmp Linux hosts only (macOS $TMPDIR is per-user). Test-only. Moot after ONNX removal.
- Fix: tempfile::tempdir().
- Slice: embedder bounds / ONNX disable.

## Minors (as filed)

m1 Fallback outer extension fields dropped. **CONFIRMED · minor**. wire.rs:348-355 has no flatten extra.
  Fallbacks are off by default (D17). Slice: guard pricing (wire).
m2 is_retryable vs backoff_for disagree (429 + retry-after > 60 s). **CONFIRMED · minor**. client.rs:164,648-655
  vs :663-668. Slice: client latch/retry.
m3 Replay reads unbounded / FIFO. **CONFIRMED · minor**. replay.rs:131. Fixtures are repo files, test path.
  Slice: replay recorder.
m4 Pinned-model reader blocks on FIFO. **CONFIRMED · minor**. load.rs:93. Moot after ONNX removal, but the
  candle loader must open O_NONBLOCK and check the handle (D33 carry-over rule). Slice: embedder bounds.
m5 Price-bound test derives inputs from the answer. **CONFIRMED · minor**. pricing/tests.rs:289-313. It
  missed B1. Slice: guard pricing.
m6 S replay test does not assert visible working. **CONFIRMED · minor**. tests/e2e_replay.rs:35-47. A fix that
  changes the prompt needs a re-record (live spend, user decision). Asserting on the existing fixture text is free.
  Slice: guard pricing (tests) or defer.
m7 Valid-looking unknown top-level model unflagged when iterations exist. **CONFIRMED · minor**. pricing.rs:409-414,
  budget.rs:627-629. Each iteration is still priced at its own model, so the cost is right. Only the handoff's
  promised stop is missing. Slice: guard pricing.

## Proposed fix slices

1. guard pricing (B1, B2, m1, m5, m7, m6-assert): canonicalize/price Raw blocks, refuse or allow Raw(Unknown),
   validate role max_tokens ≤ opaque_block_tokens at live setup, flag unknown top-level model, independent
   equal-wire and cross-role tests. ~200-300 LOC incl tests. Do first.
2. client latch/retry (M3, M4, M11, M1, m2): latch inside the blocking task, recorder publishes to the run latch,
   timer precondition → SetupError, one retry predicate, require type=="error". ~150-250 LOC.
3. replay recorder / secret hygiene (M6, M7, M8, m3, M5): duplicate-member rejection, borrowed field names +
   scan budget, conflicting-response detection, bounded regular-file reads, key redaction in Api errors and
   ledger fields. ~250-350 LOC.
4. ledger hardening (M2): validate run/role on close, release cost 0, by_model sum. ~60-100 LOC.
5. embedder bounds / ONNX disable (B3, M10, M12, m4, M9): disable ONNX session creation until removal (or pull
   the D33 removal forward), cap before allocating the prefix, TempDir in tests. Record the FIFO/nonblocking
   rule for the candle loader. ~50-120 LOC if disabling.
