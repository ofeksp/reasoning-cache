# Slice 06: `arc-llm` adapter for the primitives (M3)

**Branch:** `m3/06-arc-llm-adapter` **Depends on:** 04, 05b, M2/04 (`LlmClient`), all merged
**Reviewers:** spec (different model from the implementer), rust, tests, **security (mandatory)**

## Goal
`LlmPrimitives`: an implementation of `arc_host::Primitives` over `arc_llm::LlmClient`, so `lm`,
`extract` and `smart-convert`'s fallback can reach the paid API **only through the M2 budget
guard**. Also closes handoff M3-05b Next §1: wasmtime address-space reservation, the M3-04 adapter
notes, and the residual D35 risks.

## Paper reference
§2.1 (`lm`, `extract`, `smart_convert`); §3.4 (T is the small model). D4, D9, D17, D25, D26, D29, D34, D35.

## Design (binding, refined by the lead from the manager's criteria)
- **Placement:** in `arc-host`, module `llm`, behind a cargo feature `llm` (default off; optional
  deps `arc-llm` and `tokio` with `rt`). `arc-llm` must not depend on `arc-host` (wasmtime stays out
  of it). Record in D25. `scripts/gate` already runs with `--all-features`.
- **Only from an existing `LlmClient`.** `LlmPrimitives::new(client: Arc<LlmClient>, handle:
  tokio::runtime::Handle, config: LlmPrimitivesConfig) -> Result<Self, …>`. No API key, no
  transport, no guard construction in `arc-host`; no constructor or feature that skips the guard.
  The guard guarantee is `LlmClient`'s (paid transport ⇒ guard, `PaidWithoutGuard`); the adapter
  adds nothing that sends requests any other way.
- **Test-only paid client:** the guard-refusal test needs a *paid* client over a fake transport.
  Add to `arc-llm` a constructor behind a new `arc-llm` feature `test-support` (default off), e.g.
  `LlmClient::fake_paid(roles, Arc<FakeTransport>, BudgetGuard)`. It **requires** a `BudgetGuard`
  (goes through `Mode::Paid`, the same code path as live), so it is not a bypass. `arc-host`
  enables it only as a dev-dependency feature.
- **Fallbacks off (D17):** `new` rejects a client whose configured role(s) used by the adapter have
  non-empty `fallbacks`.
- **Roles:** T by default for all three primitives, per-primitive role configurable.
- **Sync over async (D25, amended in review round 1):** `invoke` spawns
  `tokio::time::timeout(call_timeout, client.complete(..))` on the handle (`Arc<LlmClient>`),
  sends the result over a std `sync_channel(1)`, and waits with
  `recv_timeout(call_timeout + CALL_GRACE)`; on that timeout it aborts the task and returns the
  timeout error. A disconnected channel (task panicked: runtime without timers or shut down)
  → `PrimitiveError::Llm` with a fixed message, never a panic escaping `invoke`. Works from
  `spawn_blocking` and plain threads; current-thread runtimes are rejected by `new`. Calling
  from a runtime worker (inside a task) is documented misuse: the request never runs (LIFO
  slot), so the call always blocks the worker for `call_timeout` + grace, then times out. (The first version's `Handle::try_current().is_ok()` rejection also rejected
  `spawn_blocking` threads.)
- **Timeout:** each call is wrapped in `tokio::time::timeout(config.call_timeout, …)` (covers
  retries/backoff). Default 60 s (≤ the 120 s `max_primitive_time`), configurable. Cancelling
  leaves the reservation open at its estimate (conservative, D34). So the worst case per
  invocation is `max_primitive_time` + one `call_timeout`. Record in D29.
- **Error mapping (fixed strings, never `Display` of inner errors, never the key or prompt):**
  `LlmError::Budget` and `LlmError::RunStopped` → `PrimitiveError::Budget`; `LlmError::Refused`
  → `PrimitiveError::Refused`; transport/API/timeout/setup/config/record → `PrimitiveError::Llm`
  with a short fixed message (an HTTP status number is OK). A non-text or empty reply → `Llm`.
- **Request shape:** `max_tokens` set per primitive (configurable). Prompt templates for
  `extract` and `smart-convert` as `const`s, stating the expected JSON reply shape; replies are
  validated by the host as in slice 04 (the adapter returns the raw text).
- **Response cap in the adapter:** reply text longer than `config.max_response_bytes` (default
  1 MiB for extract/smart-convert, `lm` the same unless the implementer justifies otherwise) →
  `PrimitiveError::Llm("response too large")` before it is handed to the host.
- **Prompt cap decision:** `smart_convert_fallback` serialises the value; if the full prompt
  exceeds `config.max_prompt_bytes` (default 64 KiB, the `lm` text cap) return
  `PrimitiveError::Llm("prompt too large")` with zero transport calls. Same cap applies to every
  primitive's assembled prompt. An unknown `smart-convert` target is allowed (it is no more than an
  `lm` call under the same cap). Record as **D36**.
- **`invoke_tool`:** the adapter has no tools → `PrimitiveError::Unsupported`, zero transport calls.

### Also in this slice (handoff M3-05b Next §1)
- **Address-space reservation (§1.1):** set wasmtime `memory_reservation` (and
  `memory_reservation_for_growth`, `memory_guard_size`) from `HostConfig::max_memory_bytes`, or use
  the pooling allocator, so one invocation no longer reserves ~520 GiB (128 memories × default
  4 GiB+guard). Prove it: a test asserting the engine config values derived from `HostConfig`, plus
  either a Linux test that runs an invocation with `max_memories` memories under a lowered
  `RLIMIT_AS` (subprocess), or a recorded measurement (before/after virtual size) in D29 and the
  PR description. Existing memory-limit tests must still pass (memory cap still enforced).
- **Residual D35 risks (§1.3):** inherited `PATH`/`HOME`/`RUSTUP_HOME`; index dependency metadata;
  trusted target directory; no macOS memory limit; `kill(-pgid)` vs `setsid()` grandchild. Fix the
  cheap ones with a test, or record each in D35 with a one-line reason and who owns it (M4 or later).
  Do not weaken any existing isolation.

## Acceptance criteria
- [ ] AC1: With `LlmClient::fake` over `FakeTransport`: `lm`, `extract`, `smart-convert` send the
      expected requests (role's model, effort, `max_tokens`, prompt contains the inputs, no
      fallbacks) and map replies.
- [ ] AC2: Guard refusal (paid fake client, guard cap 0 or already spent) → `PrimitiveError::Budget`,
      seen by a guest as `llm("budget")`; **zero transport calls** (fake call count). Also
      `RunStopped` → `Budget`.
- [ ] AC3: Refusal → `Refused`; API/transport error → `Llm(fixed message)`; no key, prompt text or
      inner error text in any error or `Debug` output (test with a sentinel key/prompt).
- [ ] AC4: `new` rejects fallbacks on a used role; there is no adapter constructor without an
      `LlmClient`, and the only paid test constructor in `arc-llm` requires a `BudgetGuard`.
- [ ] AC5: Works from `spawn_blocking` on a multi-thread runtime and from a plain thread; a
      runtime without timers or a dropped runtime → error, no panic; called from a runtime
      worker → no panic, returns within `call_timeout` + grace (tests with a timeout).
- [ ] AC6: `call_timeout` fires on a slow fake transport → `Llm("timed out")`-style error.
- [ ] AC7: Oversized reply → error before return; oversized prompt (incl. smart-convert value) →
      error with zero transport calls; `invoke_tool` → `Unsupported` with zero calls.
- [ ] AC8: Address-space reservation bounded by `max_memory_bytes`, proven by test or measurement;
      memory-cap tests still pass.
- [ ] AC9: Each residual D35 risk is fixed (with a test) or recorded in D35 with a reason.
- [ ] AC10: D25 (placement), D29 (timeout, reservation), D36 (prompt/response caps) recorded.
      No live calls, no new recorded fixtures, `arc-host` default features unchanged.

## Tests to add first
- `arc_host::llm::tests::*`: one or more per AC1–AC7, using `FakeTransport` /
  `LlmClient::fake` / the `test-support` paid constructor with a temp-dir ledger.
- One end-to-end test through `Executor::with_primitives(.., Arc::new(LlmPrimitives))` with an
  existing test guest calling `lm`, showing the guest sees `llm("budget")` on a guard refusal.
- `arc_host` engine test for AC8.

## Out of scope
- Recording replay fixtures, any live call, `scripts/gate live` (needs the user's OK).
- Host-registered tools for `invoke-tool` (M4+). Async host / concurrency (M4).
