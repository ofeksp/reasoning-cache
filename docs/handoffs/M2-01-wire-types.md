# Handoff: M2 / 01-wire-types (2026-11-20)

**From:** M2 lead (app session, worktree `m2-model-clients-c62161`) **To:** next lead (via manager)

## Done
- Specs `docs/slices/M2/01..06` and decisions D14–D19 (PR #4, merged). D17 is now decided:
  fallbacks off by default (PR #6).
- 01-wire-types: Messages API types, role config and the sealed `Transport` trait in `crates/arc-llm`
  (PR #7, merged, manager-approved). Two review rounds; triage is recorded in the PR thread and
  in the approval message.

## In flight
- 06-onnx-embedder: PR #14, branch `m2/06-onnx-embedder`. CI fails at `cargo deny` on
  RUSTSEC-2024-0436 (`paste`, unmaintained, pulled in by `tokenizers`). The implementer is
  trying alternatives first. The manager pre-approved one narrow `ignore` entry as a last resort.
  Model checksums are placeholders: pinning them needs a multi-GB download, which needs the user's OK.

## Next
1. `02-pricing.md` and `05-record-replay.md` in parallel. Both depend only on 01.
2. `03-budget-guard.md` after 02, then `04-http-client.md`.
   Keep each one near ~400 production lines (manager); split if needed.

## Public API added (`arc_llm`)
- `Role` (S/B/T/G/J): `env_suffix()`, `env_name(setting)`, `resolve_model(lookup)`.
- `RoleConfig { model, effort, max_tokens: NonZeroU32, thinking_display, cache_ttl, fallbacks }`.
  `default_for(role)` follows D4/D9: S/B/G/J Opus 5.5 `high`; T Haiku 5.5 `low`; B gets a 5m cache TTL.
  `resolve(role, lookup)` reads `ARC_{MODEL,EFFORT,MAX_TOKENS}_<ROLE>`.
  `request(system, messages) -> Result<MessagesRequest, ConfigError>` errors when a Haiku model
  has fallbacks.
- `wire::MessagesRequest`. Adaptive thinking only; `output_config.effort`; no sampling fields can be set.
- `wire::MessagesResponse`. Lossless `Serialize`/`Deserialize` via `Unknown(Value)` and `extra` maps.
  Exception: unmodelled fields inside known text/thinking blocks are dropped. Helpers: `text()`
  (text blocks only, per D20) and `is_refusal()` (`stop_reason == Refusal`).
- `wire::decode_response(&RawReply)` and `wire::usage_from_body(&str) -> Option<ServedUsage { model, usage }>`.
  Pass the full `RawReply.body` to `usage_from_body`, never `Decode.body`: the latter is truncated and
  `usage` comes after `content`.
- `Usage` / `UsageIteration`: `cache_write_tokens()`, `cache_read_tokens()`,
  `cache_write_split() -> (5m, 1h)`. A missing breakdown, or any remainder it doesn't account for, counts as 1h.
- `ContentBlock::{into_input, to_input}` → `InputBlock`. `InputBlock::Raw(ContentBlock)` echoes
  fallback and unknown blocks exactly as received.
- `transport::Transport` is sealed: `is_paid()` and
  `send(&MessagesRequest) -> BoxFuture<Result<RawReply, TransportError>>`.
  `TransportError::{Api { status, error_type, message, request_id, retry_after }, Network { message, sent },
  Decode { message, body }, ReplayMiss { key }, Io(String)}`.

## Spec changes later slices must apply (fold into each slice's PR, spec file included)
- 02: read cache tokens through the accessors and `cache_write_split()`; `Usage.extra` may hold
  `service_tier` etc., so assert nothing price-relevant is untyped.
- 03: settle a decode-failed paid call via `usage_from_body(&raw.body)`. If that returns `None`, the
  reservation stays open. Release only on an API error status or `Network { sent: false }`.
- 04: `HttpTransport` returns `RawReply`; decoding happens in `LlmClient`. A refusal is settled
  and then returned as `LlmError::Refused { category, explanation, served_model, cost }` (manager, D17).
- 05: record the raw `RawReply.body` (faithful). `FakeTransport` serialises typed responses to a body.

## Decisions made (and why)
- D17: fallbacks off by default. The user decided. Recorded? yes (PR #6).
- D22: wire types are hand-written. Recorded? yes. The evaluation, done read-only on 2026-11-20 by reading crate source (Y = pass, P = partial, N = fail):

  | crate | version / date | API fields | raw / serde | rustls / deny | maintained | types-only |
  |---|---|---|---|---|---|---|
  | threatflux-anthropic-sdk | 0.6.0 / 2026-11-18 | P: version `2023-06-01` hard-coded, `iterations` untyped, request has `temperature` | P: `Usage` Deserialize-only | P: native-tls default | Y | N: reqwest not optional |
  | adk-anthropic | 2.3.0 / 2026-10-09 | N: no 5m/1h cache split, no `recommended_model` | P: lossy `Usage` | Y | Y | N |
  | claudius | 0.33.0 / 2026-06-10 | N: no `iterations` / `stop_details` | – | P: native-tls, `serde_yaml` | N | N |

  Dropped as stale: `anthropic` 0.0.8, `anthropic-sdk-rust` 0.1.1, `anthropic-ai-sdk` 0.2.27.
  Re-evaluate if an official Rust SDK ships.

## Gotchas
- Force-push is denied. To update a PR branch from `main`, merge `main` into it instead of rebasing.
- `serde_json`'s `preserve_order` must stay off (D6). Replay keys rely on sorted maps.
- Merges need the manager's "approved". PRs that only touch `docs/handoffs/` may be merged on green CI.
- No live API calls, no `/v1/models` call, and no fixture recording without the user's OK via the manager.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-llm
```
