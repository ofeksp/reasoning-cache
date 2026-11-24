# Proposal: Deterministic machine with S fallback (no LLM on the hit path)

**Status:** declined: parked by the user (2026-11-24) as `docs/ideas.md` I4, to be decided after M6; its M5 hooks were accepted (`docs/PLAN.md`, M5 spec decisions) and its extractor starts with a no-model baseline
**Date:** 2026-11-24 **From:** discussion session "deterministic machine research"
**Area:** new post-M6 milestone; `arc-build` (training data, compiling), `arc-embed`
(scorer model), invocation pipeline (M5), `arc-eval` (M6) **Starts from:** `I1` and `I2` in
`docs/ideas.md`, plus research in this session
**Size guess:** a milestone
**Reserved for the user:** API spend (build-time paraphrase generation and judging); model
weight downloads (slot-scorer encoder, possibly GLiNER2); cross-milestone design (a new
milestone after M6 adding a mode that departs from the paper, and new B/G outputs). Also: two
user decisions below **replace** decisions recorded in I2 (2026-11-20).

## Problem
After M6 the user's main interest is a cache that answers known problem classes with **no LLM
call at all**, and falls back to S only when it can't answer. Today, and in the paper, a hit
still needs a model in three places:
1. **IS2 extraction by T.** The paper's largest invocation-time role: 5.3K–18K extractor input
   tokens per sample (paper App. C, Tables 3–10; GSM8K 6,458 in / 415 out).
2. **LLM-backed primitives inside functions:** `lm`, `extract`, `smart-convert`
   (`wit/arc-cache.wit:34-37`). GSM8K has the highest converter use (4,174 in / 1,404 out).
3. **Embedding lookups in `do`/`load`.** Allowed by the user (embedding model is fine), and
   removable anyway by static binding.

The paper's own compilation (§2.2.3, App. A Fig. 7) is **not** this: it only turns `do`/`load`
into direct calls. `lm()` and `extract()` "survive compilation unchanged", and IS1/IS2 still
run. The paper reports no extraction error rate and no IS1 threshold value.

I1 (regex fast path) only covers inputs in the exact template format. The paper's phrasal
perturbations are judged "sufficiently different" from the original (§3.2), so a template
regex would miss nearly all of them. No semantic-caching system found (GPTCache, vCache,
Agentic Plan Caching arXiv:2506.14852, AgentReuse arXiv:2512.21309) fills templates
deterministically; they reuse verbatim or call a small LM.

## Proposal
A **deterministic mode**, per entry point: a hit runs only deterministic code plus cheap,
deterministic CPU models (embedding model, small encoders). Anything the machine is not sure
about goes straight to S. Session's suggested design, for the lead to refine:

1. **Routing.** EmbeddingGemma as today, with I1's exact-format match as a shortcut. A
   per-entry-point calibrated threshold (vCache-style, arXiv:2502.03771) and a minimum margin
   over the runner-up entry point.
2. **Extraction**, split into *value* and *slot*:
   - **Normalizer:** a rule-based quantity parser to exact rationals (digits, number words,
     "a dozen", "twice", "half", "three-fifths", percentages, money), giving every mention a
     value and a span. `text2num` can serve as the cardinal sub-parser; Duckling ports are
     immature. Floats never become values.
   - **Slot scorer:** one small CPU encoder scores (slot description, mention in its context),
     so one model serves every entry point. Candidates: an in-house MiniLM/ModernBERT-class
     cross-encoder (22–33M parameters) trained at build time on LLM-generated paraphrases with
     gold values, or GLiNER2 (205M, Apache-2.0, ~130 ms on CPU in its paper, likely over
     budget; Rust crate `gliner2` 0.1.x is young). Must run on `candle` (D33/D49: no ONNX).
   - **Assignment:** slots ↔ mentions as a bipartite assignment, using each slot's type and
     Phase 3 validity range (§2.2.1).
   - Other parameter kinds (formulas, lists, tables: §2.2.1 Phase 3) need their own typed
     parsers when other datasets come in.
3. **Program body.** Compile out `lm`/`extract`/`smart-convert`: B rewrites them as code where
   possible and J re-validates. A **closed-set `lm` call** (the paper's own Fig. 7 example,
   "Reply with exactly one of: C, K") becomes a nearest-label classifier on embeddings.
   Free-form `lm` calls can't be compiled, so that entry point is not served in this mode.
   Bind `do`/`load` statically (§2.2.3). Whether an entry point qualifies is checkable from its
   components' imports (I2 note).
4. **Abstain → S** if: assignment margin below threshold; a numeric mention in the input is
   left unassigned (guards GSM-NoOp-style distractors, arXiv:2410.05229); a value fails type or
   range; any score lies within an epsilon band around its threshold. Calibrate thresholds
   with selective conformal risk control (arXiv:2512.12844) to a target such as ≤ 0.5% wrong
   among accepted answers. The band means CPU float drift can only cause an abstention, never
   a wrong answer. Re-render-and-re-embed similarity is a weak secondary signal only
   (embeddings barely react to numbers).
5. **Determinism.** Single-threaded inference, pinned instruction set (or recorded), no
   MKL/Accelerate. A CI test that the same input gives the same bytes out. ORT/candle give no
   CPU determinism guarantee; outputs vary with thread count (ORT issue 23396).
6. **Offline learning only.** Misses and abstentions are logged. The machine changes only on a
   rebuild a user triggers.
7. **Evaluation.** Coverage vs. selective error rate on phrasal, parametric and combined
   perturbations, side by side with T mode. Off for the paper-faithful M6 numbers.

The session's view on the user's regex idea: keep regex **only** as I1's exact-format fast
path with the byte-exact round-trip check. It is not the general extractor.

## User's decisions
- 2026-11-24: After milestones up to and including M6, the focus is how to "compile" a
  deterministic machine that falls back to an LLM when a request arrives that the machine
  does not know how to answer.
- 2026-11-24: Using the embedding model is fine, but not an LLM.
- 2026-11-24: Fallback goes "straight to S" (replaces I2's 2026-11-20 decision of a
  configurable deterministic → T → S chain).
- 2026-11-24: "maybe in the future we'll want to collect all of these cases to improve the
  machine, but not in runtime - we'll want a user to decide when to actually modify the
  machine - this is why we're using code."
- 2026-11-24: "we can use any model as long as it is cheap to run on a CPU and is
  deterministic" (widens I2's "embedding model only, for routing").
- 2026-11-24: GSM8K "is fine to start with, but we'll want more, different datasets later".
- 2026-11-24: The user suggested regex for parameter extraction but is unsure it's the best way
  and asked for the session's opinion (given above under Proposal).

## Considered and rejected
- **Regex or synthesized regexes as the general extractor:** brittle to rewording and
  reordering by design (ReSyn, IJCAI 2026; PROSE is closed-source, non-commercial).
- **Generative small extractors (NuExtract 2.0, a fine-tuned 1B T as in paper §2.2.4):**
  they're LLMs; excluded by the user.
- **One BIO tagger or CRF per entry point (snips-nlu-rs style):** deterministic, but doesn't
  scale across entry points; snips-nlu-rs is unmaintained since 2022.
- **gline-rs (GLiNER v1 in Rust):** needs ONNX Runtime, against D49.
- **Round-trip embedding similarity as the main check:** weak for numeric values.
- **Learning at run time:** user decision above.

## Open questions
- Slot scorer: train an in-house cross-encoder vs. adopt GLiNER2. Needs a latency and accuracy
  benchmark (target < 50 ms per request on CPU).
- Target selective error rate, and whether thresholds are per entry point or global (depends
  on how many paraphrases per entry point the budget allows).
- How implicit quantities ("the rest", "each of her 3 friends") are handled beyond abstaining.
- Where the extractor runs: in the host (like I1) or as part of the compiled program.
- Order against I1 and the M7 "Compilation mode" item, which this subsumes in part.

## Draft acceptance criteria
- [ ] An entry point is served deterministically only if no component in its `do` tree imports
      `lm`, `extract` or `smart-convert`, checked from the components.
- [ ] A deterministic hit makes no LLM call (asserted with a client that fails on any call).
- [ ] The same input gives byte-identical output across 100 runs and across thread settings.
- [ ] On held-out phrasal, parametric and combined perturbations of the seed set, the
      selective error rate is at or below the configured target, with coverage reported.
- [ ] Every abstention reason (routing margin, assignment margin, unassigned mention,
      type/range, epsilon band) has a test that triggers it and checks the request goes to S.
- [ ] Misses and abstentions are logged for offline review; nothing modifies the cache at
      run time.
- [ ] Build-time paraphrase generation goes through the budget guard and has a per-entry-point
      cost cap.
