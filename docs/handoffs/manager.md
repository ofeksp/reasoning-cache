# Manager handoff

Living handoff for the **manager** session (see `docs/ORCHESTRATION.md`). It records what is
in flight and not yet captured by `PLAN.md`, `ARCHITECTURE.md` or the milestone handoffs, so the
manager can be compacted or respawned without losing state. Update it at every natural pause.

Last updated: 2026-11-20 (main at `24c698d`).

## How this project is run (beyond CLAUDE.md / ORCHESTRATION.md)
- In the Claude desktop app, leads are **separate app sessions** (one per milestone, own
  worktree), not agent-team teammates. The manager starts them and talks to them by session
  message. Lead sessions so far: `m1-lead` (done), `m2-lead`, `m3-lead`.
- The manager approves every merge (rules in `CLAUDE.md`). Before approving, verify yourself:
  CI on the PR head, MERGEABLE against `main`, `unwrap`/`expect`/`allow`/`unsafe` outside tests,
  new deps go through `[workspace.dependencies]`, and `ARCHITECTURE.md` diffs are only the
  rows the PR claims.
- Force-push is denied, so branches merge `main` in rather than rebasing. Merge PRs with
  `gh pr merge --merge`.
- **Decision numbers:** claimed in open PRs before they reach `main`. Check `main` *and* open
  PRs. Used so far: D1–D31 on `main`; **D32** (per-user ledger) is claimed by PR #27; **D33** (EmbeddingGemma v1 on candle) by the D33 docs PR.
- Polling CI with `gh` is avoided. Check once when a lead reports in.

## In flight
| Item | State | Manager's open conditions |
|---|---|---|
| M2/03 budget guard, PR #27 | round-1 fixes in progress | D32: one per-user ledger at an absolute path via `dirs` (macOS `~/Library/Application Support/reasoning-cache/ledger.jsonl`), no `ARC_LEDGER_PATH` env override (removed in round 2; tests use the crate-private constructor); the guard uses only the bundled price table (`ARC_PRICES_PATH` unreachable from the guard), 0600/0700 + `O_NOFOLLOW` + owner check, a notice on creation; process-wide default run id; `ARC_MONTHLY_BUDGET_USD` hard-capped at 200, with an error saying raising it needs a code change and the user's OK; `reserve`/`settle`/`new`/clock `pub(crate)` or test-only, plus a `compile_fail` test that no caller-chosen settle cost is possible; `ARCHITECTURE.md` budget section and spec 03 updated to the new path |
| M2/04 HTTP client | not started | `HttpTransport` constructible only inside the crate (`compile_fail` doctest); a single public reserve → send → settle method on `LlmClient`; manual `Debug` that never prints the key (test on `RecordingTransport<HttpTransport>`); the ledger lock off async threads (`spawn_blocking`); a test that a refused reservation makes zero transport calls. The handoff must tell the user to set a $200/month spend limit in the Anthropic Console |
| M2 final handoff | after 04 | must list the `arc-llm` API for M4/M5 |
| M3 slices 01 → 01b → 02 → 03 → 04 → 05 → 06 | 01 in review (PR #29); four missing tests required: offline/locked flags, env scrub, each `run` signature rejection, all 32 disabled proposals | `reviewer-security` on every slice; `reviewer-spec` on a different model; 01b source gate: add tests for `#[doc = include_str!(…)]` and for no false positive on `include_str!(` inside strings or comments; `wasmtime` must pass `cargo deny` with `deny.toml` unchanged |
| Embedding-model evaluation | done 2026-11-20; recommended candle + EmbeddingGemma v1, runner-up Qwen3-Embedding-0.6B; the user picked EmbeddingGemma v1 + candle (D33). Implementation is an M5 slice | compare EmbeddingGemma 2 / EmbeddingGemma v1 (the paper's) / 3–4 small alternatives, plus `candle` (pure Rust, safetensors) vs the current ONNX backend. The user prefers the latest model but is open to others. Verify key claims, then give the user a recommendation and a runner-up. If the result was lost, re-run it |

## Waiting on the user
The queue of record is `docs/owner-questions.md`; this list is a summary.
- **API credits:** the user expects Claude API credits about 7 days after 2026-11-20 (Ultra
  plan). Nothing needs them before M5. Don't use OpenAI credits (decided). If credits are still
  missing when M4 is done, suggest buying a small amount then.
- **Console spend limit:** recommended to the user as an independent $200/month backstop.
- **M5: embedding weights.** D33: official `google/embeddinggemma-300m` safetensors (~1.2 GB).
  The user must accept the Gemma terms on Hugging Face and put a read token in `.env`; the
  download itself still needs their OK.

## Decided by the user so far
D5 = wasm components in `wasmtime`; D33 = EmbeddingGemma v1 on `candle`; D17 = refusal fallbacks off; merges gated on CI plus manager
approval (no GitHub Pro); the manager owns code and PRs; project knowledge lives in the repo, not
in memory; the Gemma `tokenizer.json` download (done, pinned); git identity set globally.

## cargo-deny version drift (fix with M5)
cargo-deny 0.22.0 changed `advisories.unmaintained` to default to workspace scope; CI `gate full`
installs 0.21.0 via `taiki-e/install-action`. Plan: pin the version in CI, set
`unmaintained = "all"` explicitly in `deny.toml`, and add one reviewed ignore for `paste`
(RUSTSEC-2024-0436), in the candle backend slice (D33 notes).
