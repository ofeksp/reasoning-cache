# Manager handoff

Living handoff for the **manager** session (see `docs/ORCHESTRATION.md`). It records what is
in flight and not yet captured by `PLAN.md`, `ARCHITECTURE.md` or the milestone handoffs, so the
manager can be compacted or respawned without losing state. Update it at every natural pause.

Last updated: 2026-11-21 (main at `6c844ef`).

## How this project is run (beyond CLAUDE.md / ORCHESTRATION.md)
- Leads run as **background subagents** of the manager from M3/04 on (`docs/ORCHESTRATION.md`,
  "Running a lead as a subagent"): the M3/03 lead was the last app session (`m3-lead-03`). Earlier leads were app sessions: `m1-lead`, `m2-lead`, `m3-lead-01b`,
  `m3-lead-02`, all archived.
- The manager approves every merge (rules in `CLAUDE.md`). Before approving, verify yourself:
  CI on the PR head, MERGEABLE against `main`, `unwrap`/`expect`/`allow`/`unsafe` outside tests,
  new deps go through `[workspace.dependencies]`, and `ARCHITECTURE.md` diffs are only the
  rows the PR claims.
- Force-push is denied, so branches merge `main` in rather than rebasing. Merge PRs with
  `gh pr merge --merge`.
- **Decision numbers:** claimed in open PRs before they reach `main`. Check `main` *and* open
  PRs. Used so far: D1–D35 on `main` (next free: D36).
- Polling CI with `gh` is avoided. Check once when a lead reports in.

## In flight
| Item | State | Manager's open conditions |
|---|---|---|
| M2 | **done** 2026-11-20 (PRs #27 #36, handoff `docs/handoffs/M2-end.md`) | none (M2 lead session archived) |
| M3 slices 01 → 01b → 02 → 03 → 04 → 05 → 06 | 01 (PR #29), 01b (PR #43/#47), 02 (PR #50/#52) 03 (PR #56/#57) and 04 (PR #60, handoff `docs/handoffs/M3-04-llm-primitives.md`, PR #61) merged. Slice 04 ran with the first **subagent lead**, which worked (one slip: it ended its turn while its implementer was still running in the background). **Slice 05 in progress** with a subagent lead. The slice-03 session lead can't be archived by the manager (live work, probably Remote Control); the user archives it from the sidebar | `reviewer-security` every slice; `reviewer-spec` on a different model. Slice 05 binding: handoff M3-04 Next §1 (handoff-03 Next §3, convert CPU charge, primitive caps, `FakePrimitives` visibility), calibrate all D29 defaults, no paid API and no live recording (fakes or hand-written fixtures only; a real recording waits for the user). Slice 06: handoff M3-04 Next §2. D35 residual risks for slice 06/M4 |
| Embedding-model evaluation | done 2026-11-20; recommended candle + EmbeddingGemma v1, runner-up Qwen3-Embedding-0.6B; the user picked EmbeddingGemma v1 + candle (D33). Implementation is an M5 slice | compare EmbeddingGemma 2 / EmbeddingGemma v1 (the paper's) / 3–4 small alternatives, plus `candle` (pure Rust, safetensors) vs the current ONNX backend. The user prefers the latest model but is open to others. Verify key claims, then give the user a recommendation and a runner-up. If the result was lost, re-run it |

## Lead rotation
One lead session per slice (`docs/ORCHESTRATION.md`, PR #37). M3 rotated to `m3-lead-01b` after
slice 01, to `m3-lead-02` after 01b, and to `m3-lead-03` after 02. The M2 lead session is archived.

## Next after M3 (agreed with the user 2026-11-20)
1. **Orchestration review**, before M4. One lead runs the history review: `docs/orchestration-notes.md`,
   the handoffs, PR review threads and the session transcripts. Subagents read the transcripts and
   return findings, so the lead's own context stays small. Transcripts stay local. Output: a list of
   proposed changes, each with its evidence.
2. **User approves the proposals.** Rule changes count as changing user decisions, so they wait for
   the user (`docs/owner-questions.md`).
3. **Apply them.** One lead, or two if the work splits cleanly (docs/agent files vs hooks/scripts).
   Handoff-style PRs; the manager approves.
4. **Fresh manager context.** Write a final `docs/handoffs/manager.md`, merge it, then the user
   starts a fresh manager. It starts from the repo alone (handoff, owner questions, ORCHESTRATION.md).
   This also tests whether the files really are enough.
5. Then M4.

## Owner's ideas
Parked ideas for later live in `docs/ideas.md` (not in `PLAN.md`). Add new ones there when the user
mentions them.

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
