# Handoff: M2 / end: model clients + budget (2026-11-20)

**From:** M2 lead (app session, worktree `m2-model-clients-c62161`) **To:** M4/M5 leads (via manager)

## Done (all merged, manager-approved)
| Slice | PR | What |
|---|---|---|
| specs | #4 | `docs/slices/M2/01..06`, decisions D14–D19 |
| 01 wire types | #7 | Messages API types, `RoleConfig`, sealed `Transport` (D22: hand-written, no crate fits) |
| 02 pricing | #18 | `PriceTable`, true upper-bound `max_cost`, per-attempt `cost` (D14–D16, D24) |
| 05 record/replay | #19 | `ReplayTransport`, `RecordingTransport`, `FakeTransport`, 5 hand-written fixtures, `e2e_replay` |
| 06 ONNX embedder | #14 | `GemmaEmbedder` (feature `onnx`), **superseded by D33** (candle, EmbeddingGemma v1, M5) |
| 03 budget guard | #27 | per-user ledger, reserve/settle, caps (D18, D32) |
| 04 HTTP client | #36 | `HttpTransport` (crate-private) + `LlmClient`, the only paid path (D34) |

Per-slice handoffs: `docs/handoffs/M2-0{1,2,3,4,5,6}-*.md`.

## What M4/M5 call (`arc_llm`)
```rust
use arc_llm::{LlmClient, LlmError, RoleConfigs, Role, FakeTransport, wire::{Message, SystemBlock}};

// Tests (free, no network): scripted fake or replayed fixtures.
let fake = std::sync::Arc::new(FakeTransport::new());
fake.push_response(&resp);                 // or push_raw / push_error / push_api_error(status, body)
let llm = LlmClient::fake(RoleConfigs::defaults(), fake.clone());
let llm = LlmClient::replay(RoleConfigs::defaults(), "crates/<crate>/tests/fixtures/replay");

// Live (costs money; only via `scripts/gate live`, user-approved): needs ARC_LIVE=1,
// ANTHROPIC_API_KEY, ARC_BUDGET_USD. ARC_RECORD=1 + ARC_FIXTURES_DIR records fixtures.
let llm = LlmClient::live_from_env(|k| std::env::var(k).ok())?;

let req = llm.roles().get(Role::Builder).request(system_blocks, messages)?; // adaptive thinking + effort per role
let resp = llm.complete(Role::Builder, req).await?;   // needs a tokio runtime (time enabled)
let text = resp.text();                                // text blocks only (D20: thinking is empty)
let report = llm.finish().await?;                      // Option<RunReport>: cost per role (Build×/Savings×)
```
- **Errors to handle** (`LlmError`): `Refused { category, explanation, served_model, cost }` (a policy
  refusal; cost already recorded: retry differently or fall back), `RunStopped { .. }` (the run is over:
  the budget can no longer be trusted; stop), `Budget(WouldExceed { cap, .. })` (cap reached before any
  spend), `Transport(..)` (`status()`, `is_retryable()` helpers; retries already happened inside),
  `Setup(..)`, `Config(..)`, `Record { errors, report }`.
- **Roles** (D4, D9): S/B/G/J `claude-opus-5-5` effort `high`, T `claude-haiku-5-5` effort `low`; override
  per role with `ARC_MODEL_<ROLE>`, `ARC_EFFORT_<ROLE>`, `ARC_MAX_TOKENS_<ROLE>`. No temperature, no
  `budget_tokens`. B caches (5-min TTL); mark a stable system prefix with `SystemBlock::with_cache_control`.
- **Multi-turn:** echo assistant content with `ContentBlock::into_input()` (thinking, redacted_thinking,
  fallback and unknown blocks round-trip unchanged). Never edit earlier turns (preserved thinking).
- **Fallbacks** (D17): off by default. Before enabling, add the fallback model's rates to
  `config/prices.toml` (else `UnknownModel` refuses the call).
- **Determinism:** from record/replay, not temperature (D9). Fixture key = SHA-256 of the canonical request JSON;
  any request change → `ReplayMiss`. Record new fixtures only in a user-approved live run.

## Money rules M4/M5 inherit
- Every paid call is `LlmClient::complete`; `Transport` is sealed, `HttpTransport` is crate-private, the
  guard reserve/settle API is crate-private. There is no other way to spend.
- Caps: `ARC_BUDGET_USD` per run (required), `ARC_MONTHLY_BUDGET_USD` ≤ $200 (hard ceiling). One per-user
  ledger (`~/Library/Application Support/reasoning-cache/ledger.jsonl` on macOS); not configurable.
- Estimates are deliberately high (D14, D24: request bytes + 16k tokens per re-sent thinking block); B's
  long loops need a run cap that covers the largest single estimate, not just actual spend.
- **Reminder for the user:** set a $200 monthly spend limit in the Anthropic Console as an independent backstop (owner question Q2 in `docs/owner-questions.md`).

## Open items / follow-ups
- Embeddings: D33 (EmbeddingGemma v1 on candle) is an M5 slice; the merged ONNX backend is superseded and
  can be removed then. Hard gate in "D3 notes" no longer applies to candle but its spirit (validate model
  files before loading) does.
- `.env.example`: add `ARC_HTTP_TIMEOUT_SECS`, `ARC_RECORD`, `ARC_FIXTURES_DIR`, `ARC_LEDGER_LOCK_TIMEOUT_SECS`.
- Streaming (if B needs > 16k output, D19), Batch API for eval (M7), tighter estimates (`count_tokens`,
  D24 follow-up: use the producing turn's `output_tokens`).
- First live run: needs the user's OK and API credits (owner question Q3).

## Gotchas
- CI runs cargo-deny 0.21 (stricter than local 0.22 on deep unmaintained crates).
- Force-push is denied; merge `main` into PR branches.
- Decision numbers: check `main` and open PRs before claiming one.
