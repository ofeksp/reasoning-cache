# Owner questions queue

Questions for the user (the project owner), kept here so work does not stall while they are
away. The manager owns this file. Leads add questions through the manager, not directly.

## How it works
- **Decide-and-log (default).** If the decision is reversible and inside the project's rules,
  the manager decides, acts, and logs it below as `decided-provisionally`, with how to undo
  it. The user reviews these when they are back and can overturn any of them.
- **Research first.** If it is hard, have a lead (or a read-only subagent) research it, then
  decide-and-log as above. Record the recommendation and the runner-up.
- **Must wait for the user.** These never get a provisional decision; the manager parks the
  item and works on something else:
  - anything that spends API money or raises a cap (`scripts/gate live`, the $200 budget);
  - accepting terms or licences, creating accounts or tokens, or anything that needs the
    user's credentials;
  - large downloads the rules say need the user's OK (model weights);
  - outward-facing or hard-to-reverse actions (publishing, deleting remote data);
  - weakening a safety rule (`deny.toml` policy, sandbox limits, budget guard);
  - changing what the user has already decided (see "Decided by the user" in
    `docs/handoffs/manager.md`).
- When the user is back, the manager brings the `open` items first, then a short list of
  `decided-provisionally` items to confirm. Answered items move to "Closed" with the answer
  and date; decisions also go to `docs/ARCHITECTURE.md` as usual.

## Open
| # | Question | Blocks | Since | Status |
|---|---|---|---|---|
| Q1 | Accept the Gemma terms on Hugging Face for `google/embeddinggemma-300m` and put a read token in `.env` (D33). | M5 embedding slice (weights download, ~1.2 GB, also needs your OK) | 2026-11-20 | waiting on user |
| Q2 | Did you set a $200/month spend limit in the Anthropic Console as a backstop to the budget guard? | nothing (recommended backstop) | 2026-11-20 | waiting on user |
| Q3 | Claude API credits expected ~2026-11-27. If still missing when M4 is done, buy a small amount? | M5 live MVP run | 2026-11-20 | waiting on user |
| Q4 | Block `git commit --no-verify` mechanically? An implementer used it once locally (M3/02, reset, never pushed). Proposal: a `PreToolUse` hook or a `permissions.deny` entry in `.claude/settings.json`. It only tightens the rules, but it edits agent permission settings, so it waits for you. | nothing (CLAUDE.md already forbids it) | 2026-11-21 | waiting on user |

## Decided provisionally (user to confirm)
| # | Decision | Why | How to undo | Date |
|---|---|---|---|---|

## Closed
| # | Question | Answer | Date |
|---|---|---|---|
| — | Embedding model for M5 | EmbeddingGemma v1 on `candle` (D33) | 2026-11-20 |
