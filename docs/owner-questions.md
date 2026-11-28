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
| Q1 | Accept the Gemma terms on Hugging Face for `google/embeddinggemma-300m` and put a read token in `.env` (D33). | M5 embedding slice (weights download, ~1.2 GB, also needs your OK) | 2026-11-20 | answered 2026-11-24 (design review): the user accepts the terms and adds `HF_TOKEN` to `.env`; the ~1.2 GB download is approved |
| Q2 | Did you set a $200/month spend limit in the Anthropic Console as a backstop to the budget guard? | nothing (recommended backstop) | 2026-11-20 | answered 2026-11-22: no Console limit; auto-reload off, so the $20 prepaid balance caps spend. Revisit (set ≤ $200/month) when the included $200 arrives; **2026-11-27: the user reports the extra $200 in API credit has arrived**, so a Console monthly limit ≤ $200 is now the recommended backstop (more so under the hardening freeze, which lets the manager drop a blocking budget guard) |
| Q3 | Claude API credits expected ~2026-11-27 (arrived: user, 2026-11-27, $200 extra). If still missing when M4 is done, buy a small amount? | M5 live MVP run | 2026-11-20 | answered 2026-11-22: user bought $20, key in `.env`; included $200 about 2026-11-27 |
| Q6 | Live spike when the credits arrive: run S and B's analysis phases 1–4 plus J once on the seed problem (no generated code is executed, so the Q5 container is not needed), about $2–5 under the budget guard, and record the replies as replay fixtures. Today every B/J prompt and parser is tested only against hand-written fakes. The manager asks again with the exact figure before running. | nothing blocks; de-risks M5 (real model output) | 2026-11-22 | timing decided 2026-11-24 (design review): after the `live-lite` slice and before the IS1–IS4/`serve()` specs are frozen; the manager still asks with the exact figure before running |

| Q7 | Size the M6 evaluation and its cost (builds × seeds × reruns against $200/month), and decide whether to ask for a one-time budget raise (roadmap item 7). The manager brings the sizing with numbers after the MVP run. | M6 start | 2026-11-25 | open |
| Q8 | FOL-Proof proposal (`docs/proposals/2026-11-26-fol-proof-lessons.md`, PR #195): which takeaways to build (1 concrete failing cases in B's feedback, 2 executed checks outrank J + measure J/check disagreements, 3 Abstain verdict). Manager's view: 1 and 2 worth one `arc-build` slice; 3 after 2's data. | nothing | 2026-11-26 | parked: user 2026-11-26 "keep this as ideas for now, and discuss them after we finish M6, with the rest of the ideas" |
| Q9 | **Seed spelling (hard to undo).** A seed that writes `$2.50` or `1,000` can fail to match its own template. Normalising the text would bring back D68 d's wrong hit ("decimal places of 2.50"). Manager recommends option A: each slot keeps the seed's own spelling, as an M6 slice before the GSM8K harness (changes the stored entry and the shared renderer). M5 report https://claude.ai/artifact/PrdPojSZfknBFmF4fUQvFp (`docs/milestones/M5.md`), item 1 | M6 specs | 2026-11-29 | open: user 2026-11-29 "discuss them later" |
| Q10 | **Caches built before 15a** keep wrapping integer arithmetic (since 15a, overflow traps and S answers). Manager recommends accepting this for the showcase caches until Q9's manifest change records the guest build profile and refuses older caches. M5 report https://claude.ai/artifact/PrdPojSZfknBFmF4fUQvFp (`docs/milestones/M5.md`), item 2 | M6 specs | 2026-11-29 | open |
| Q11 | **Held-out near misses.** "0 wrong hits" is in-sample: near misses were written with T's prompt in view, and class N2 (cross-gender rename plus pronoun swap) still gets a wrong answer. Manager recommends a held-out near-miss set written without T's prompt, plus N2, before M6 reports any hit-safety number. M5 report https://claude.ai/artifact/PrdPojSZfknBFmF4fUQvFp (`docs/milestones/M5.md`), item 3 | M6 specs | 2026-11-29 | open |
| Q12 | **M6 order and merge level.** Manager recommends (a) M6 starts with the build-time variant check (run the root on new values, compare with S; the user's E4 answer), and (b) seeds merge at the phase 1–4 analysis, not the raw transcripts (ReTrace idea 1). M5 report https://claude.ai/artifact/PrdPojSZfknBFmF4fUQvFp (`docs/milestones/M5.md`), spec questions A and B. The M6 budget is Q7 (must wait; the $200 standing approval ends 2026-11-30) | M6 specs | 2026-11-29 | open |

## Decided provisionally (user to confirm)
| # | Decision | Why | How to undo | Date |
|---|---|---|---|---|

## Closed
| # | Question | Answer | Date |
|---|---|---|---|
| — | M5/08 serve spec E1–E4 (manager's question card, 2026-11-25) | E1 "B writes types (Recommended)" (typed Phase 3; user re-records Q6 after 08b, cap $4.00); E2 "Numbers + T check (Recommended)" (replaces roadmap item 2's exact re-render match); E3 "Only between entries (Recommended)"; E4 "Accept + label (Recommended)" (witnessed/extrapolated; build-time variant check in M6) | 2026-11-25 |
| — | Roadmap from the architecture review (proposal 2026-11-25): milestone moves, local T, targets, builds without a golden answer | Batch API → M6 and a harder seed class in M6: "Approve both". Local T: "i don't want to train or fine-tune an LLM specifically. other model types are probably fine." Targets: "Accept as starting targets". No golden answer: "I think that no human should be involved in this. And I am pretty sure that one S is enough … it becomes the correct answer, that we want to cache, when S chooses it"; then "One S, optional 2nd" (a second S at build time, disagreement → not cached; M6 measures it) | 2026-11-25 |
| Q5 | Build environment for M4 entry conditions 2 and 5 | C: in-process hardening in M4/08 (absolute-path pinned cargo, fixed minimal PATH, RSS watchdog + RLIMIT_FSIZE, per-digest target dir); a Linux container build environment is a required slice that must merge before the first live B run in M5 (model output is untrusted even on the owner's machine). Relaxes condition 2 for M4 only. | 2026-11-21 |
| Q4 | Block `git commit --no-verify` mechanically? | Yes (orchestration review B4, approved by the user 2026-11-21): a `PreToolUse` hook, `.claude/hooks/no-verify-hook.sh`, refuses `--no-verify` (and abbreviations), `-n` on `git commit`, and other hook-skipping forms (`core.hooksPath`, `SKIP=`, ...); the deny entries stay | 2026-11-21 |
| — | Embedding model for M5 | EmbeddingGemma v1 on `candle` (D33) | 2026-11-20 |
