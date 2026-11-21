# Manager handoff

Living handoff for the **manager** session (see `docs/ORCHESTRATION.md`). It records what is
in flight and not yet captured by `PLAN.md`, `ARCHITECTURE.md` or the milestone handoffs, so the
manager can be compacted or respawned without losing state. Update it once per milestone and at
compaction checkpoints (`docs/ORCHESTRATION.md`, Manager).

Last updated: 2026-11-21 (main at `2bf1394`).

**CI is down (Actions minutes used up, 2026-11-21).** The user decided: run the gates locally on the PR head with `scripts/gate-pr` and merge without CI (`docs/ORCHESTRATION.md`, Gates). When CI is back, code PRs get one approval-time CI run (`workflow_dispatch`, #73), docs-only PRs `gate docs`; cap 1,500 min/month, warning at 1,200.

## How this project is run (beyond CLAUDE.md / ORCHESTRATION.md)
- Leads run as **background subagents** of the manager from M3/04 on (`docs/ORCHESTRATION.md`,
  "Running a lead as a subagent"): the M3/03 lead was the last app session (`m3-lead-03`). Earlier leads were app sessions: `m1-lead`, `m2-lead`, `m3-lead-01b`,
  `m3-lead-02`, all archived.
- The manager approves every merge (rules in `CLAUDE.md`). `scripts/pr-check <n>` gathers the
  evidence (it is not an approval); re-run `scripts/gate-pr <n> <level>` yourself on the exact
  head, and merge with `scripts/merge-pr <n> <full-sha>`. Before approving, verify yourself:
  the gate on the PR head, MERGEABLE against `main`, `unwrap`/`expect`/`allow`/`unsafe` outside tests,
  new deps go through `[workspace.dependencies]`, and `ARCHITECTURE.md` diffs are only the
  rows the PR claims.
- Force-push is denied, so branches merge `main` in rather than rebasing. Merge PRs with
  `gh pr merge --merge`.
- **Decision numbers:** claimed in open PRs before they reach `main`. Check `main` *and* open
  PRs; `scripts/next-decision` prints the highest and the next free one.
- Long CI or gate waits run in the background (`run_in_background`, or a background job with
  a done-file), and leads poll in short foreground loops; don't spend manager turns polling.
  Check once when a lead reports in. Measure Actions use with `scripts/ci-usage` at each
  checkpoint (cap 1,500 min/month, warning at 1,200).
- Update this file once per milestone and at compaction checkpoints, not after every merge.

## In flight
| Item | State | Manager's open conditions |
|---|---|---|
| M2 | **done** 2026-11-20 (PRs #27 #36, handoff `docs/handoffs/M2-end.md`) | none (M2 lead session archived) |
| M3 | **done** 2026-11-21. Slices 01–06 merged (06 = PR #68). Milestone handoff `docs/handoffs/M3-end.md` (PR #70) has the single list of open items and the **M4 entry conditions**; M3→M4 contract `docs/caches/README.md`. D36 used (`scripts/next-decision` for the next free one). | Next: the orchestration review (below), then M4 |
| Embedding-model evaluation | done 2026-11-20; recommended candle + EmbeddingGemma v1, runner-up Qwen3-Embedding-0.6B; the user picked EmbeddingGemma v1 + candle (D33). Implementation is an M5 slice | compare EmbeddingGemma 2 / EmbeddingGemma v1 (the paper's) / 3–4 small alternatives, plus `candle` (pure Rust, safetensors) vs the current ONNX backend. The user prefers the latest model but is open to others. Verify key claims, then give the user a recommendation and a runner-up. If the result was lost, re-run it |

## Lead rotation
One lead per slice, as a background subagent (`docs/ORCHESTRATION.md`; app sessions only when
the user asks). History: M3 rotated to `m3-lead-01b` after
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
D5 = wasm components in `wasmtime`; D33 = EmbeddingGemma v1 on `candle`; D17 = refusal fallbacks off; merges gated on `gate-pr` evidence plus one approval-time CI run (#73) plus manager
approval (no GitHub Pro); the manager owns code and PRs; project knowledge lives in the repo, not
in memory; the Gemma `tokenizer.json` download (done, pinned); git identity set globally.

## cargo-deny version drift (fix with M5)
cargo-deny 0.22.0 changed `advisories.unmaintained` to default to workspace scope; CI `gate full`
installs 0.21.0 via `taiki-e/install-action`. Plan: pin the version in CI, set
`unmaintained = "all"` explicitly in `deny.toml`, and add one reviewed ignore for `paste`
(RUSTSEC-2024-0436), in the candle backend slice (D33 notes).
