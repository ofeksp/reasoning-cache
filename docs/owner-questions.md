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
| Q5 | Build environment for M4 entry conditions 2 and 5 (docs/slices/M4/README.md): A = Linux container per build, B = native Linux sandbox and refuse untrusted builds on macOS, C = in-process hardening now (absolute-path cargo, fixed PATH, RSS watchdog + RLIMIT_FSIZE, per-digest target) and a container before untrusted builds. Manager recommends C for M4 plus a container slice that must land before the first live B run in M5. C relaxes condition 2 as written, so it's the user's call. | M4/08 only | 2026-11-21 | waiting on user |

## Decided provisionally (user to confirm)
| # | Decision | Why | How to undo | Date |
|---|---|---|---|---|

## Closed
| # | Question | Answer | Date |
|---|---|---|---|
| Q4 | Block `git commit --no-verify` mechanically? | Yes (orchestration review B4, approved by the user 2026-11-21): a `PreToolUse` hook, `.claude/hooks/no-verify-hook.sh`, refuses `--no-verify` (and abbreviations), `-n` on `git commit`, and other hook-skipping forms (`core.hooksPath`, `SKIP=`, ...); the deny entries stay | 2026-11-21 |
| — | Embedding model for M5 | EmbeddingGemma v1 on `candle` (D33) | 2026-11-20 |
