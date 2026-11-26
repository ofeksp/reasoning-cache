# Proposal: Lessons from FOL-Proof for B's feedback, J's weight and verdicts

**Status:** needs-user (owner-questions Q8): parked until after M6, per the user 2026-11-26
**Date:** 2026-11-26 **From:** discussion session "FOL-Proof paper review"
**Area:** `arc-build` (Phase 5 loop D39/D41, judge D38, root validation D44), `docs/ARCHITECTURE.md`
**Starts from:** discussion of Clark & Katz, *FOL-Proof: Verifying LLM Text-to-Logic
Translations via Deterministic Semantics*, arXiv:2611.33078v1 (24 Nov 2026)
**Size guess:** one slice for takeaway 1 (+ a small measurement for 2); 3 is a later discussion
**Reserved for the user:** open decision: which of takeaways 1–3 to build at all. The user asked
to record all four and to discuss the ones not recommended later. Nothing here needs API spend
beyond normal re-recording of fixtures.

## The paper in brief
Not a caching paper; it does not cite CPU-ARC. LLMs translate English sentences to first-order
logic; FOL-Proof certifies a translation deterministically: the English Resource Grammar
enumerates the sentence's admissible readings (MRS + scope resolution), a fixed adapter turns
each into FOL, and Z3 checks equivalence with the LLM's formula. Verdicts: Certified,
NotDerivable, Abstain, InvalidCandidate, each with a certificate or failure report; an optional
repair loop feeds failures back to the LLM. Reported (§6; numbers past §4.3 were read from a
tool summary, check the paper before citing): 99.7–100% agreement with references vs 64–86%
balanced accuracy for the best LLM-judge baseline; round-trip gates also weaker; repair of
rejected candidates rises from 4.8% (blind regeneration) to 22.8% (short diagnostic), 61.6%
(countermodel) and 62.6% (closest licensed reading shown) (Table 4).

## Problem
Our builder relies on two things the paper measures as weak or strong:
- B's repair feedback in the Phase 5 loop is host failures plus J's verbatim critiques
  (D41 d, `docs/ARCHITECTURE.md:76`). Whether a concrete failing case (input, expected,
  actual) reaches B is not a stated rule; a root-validation failure ends the attempt and
  `build_cache` retries it (D44, D46), and it is not stated that the `RootFailure` reaches B.
- J is a single LLM judge by default (`judge_committee_size` 1, D38 a,
  `docs/ARCHITECTURE.md:73`) and its fail verdict decides a candidate's fate the same way an
  executed check does.
- J and root validation are two-valued; any J error ends the loop as `ImplementError::Judge`
  (D41 d). There is no "could not decide" outcome distinct from "wrong".

## Proposal
Four takeaways, with the session's recommendation for each.

1. **Concrete counterexamples in B's feedback. Recommended.** Wherever a failure comes from an
   executed check (a test run, Stage 1 against the golden label, a Stage 2 round trip), B's
   feedback should carry the concrete case: the input, the expected value and the actual value,
   within the existing D39 f caps, ahead of free-text critiques. Why: it is the paper's largest
   effect (about 13× more repairs than blind regeneration, about 3× more than a short
   diagnostic), it costs no new calls, and it plausibly cuts Phase 5 iterations, which are paid.
2. **Executed checks outrank J; measure J. Recommended.** Where a check can be run, its result
   decides and J is an additional gate, not a substitute. Record, per build, the cases where J
   and the executed checks disagree, so J's reliability is measured on our own data before
   anyone raises the committee size or leans on J more. Why: LLM judges were the weakest gate in
   the paper; we have no measurement of ours.
3. **An explicit Abstain outcome. Not recommended now; discuss later.** Let J (and timeouts in
   root validation) return "undecided" as its own counted, reported outcome rather than forcing
   pass/fail or ending the loop. Why not now: it changes D38/D41/D44 verdict types and the
   failure-vs-error split for a benefit we cannot yet size; takeaway 2's measurement would tell
   us whether J's undecided cases are frequent enough to matter.
4. **"LLM drafts once, then freeze it" supports our design. No change.** The paper's per-domain
   adapter is drafted by an LLM once, tested, then frozen as deterministic configuration: the
   same pattern as CPU-ARC's build-once, run-on-CPU. Only worth citing as support.

## User's decisions
- 2026-11-26: "please record all four for now, saying which you recommend and why, and which
  you don't and we'll discuss them later when we get to it."

## Considered and rejected
- **Adopting the English-to-logic parser (ERG/ACE + scope resolver + Z3).** The user asked on
  2026-11-26 whether we would benefit from it a lot; this is the session's view, not a decision,
  and it is open for discussion. Rejected for now because: (a) our pipeline never produces a
  logic formula, it produces code and extracted parameter values, so there is nothing for the
  parser's readings to be compared against without adding a new representation; (b) the one
  plausible use, certifying T's extraction (substitute the values into the template
  `q(•1…•n)` and check the result is equivalent to the query), is already covered by Stage 2's
  executed round trips (D44); (c) coverage: ERG adapters handle a controlled English fragment,
  and even on synthetic ProofWriter sentences only 77.8% of gold cases were certified (§6.2), so
  real queries with numbers, units and formulas would mostly Abstain; (d) cost: ACE is C,
  the tooling around it is Python, Z3 is C++; none is Rust, so it would mean FFI (`unsafe`, a
  security review) or a subprocess, new native dependencies through `cargo deny`, and a concept
  the CPU-ARC paper does not have.

## Open questions
- Does a `RootFailure` from Stage 1/2 reach B on `build_cache`'s retry today, or does the retry
  start blind? If blind, takeaway 1 covers it too.
- For takeaway 2: where should the J-vs-executed disagreement count live (build report, ledger,
  `arc build` output)?

## Draft acceptance criteria
- [ ] Takeaway 1: when a candidate fails an executed check, the next B request contains the
  failing input, expected value and actual value, within D39 f's caps (replay test).
- [ ] Takeaway 1: a root-validation failure's concrete case reaches B on the next attempt
  (or the spec records why not).
- [ ] Takeaway 2: an executed-check failure is never overturned by a J pass, and each build
  reports the number of J/executed-check disagreements.
- [ ] Takeaways 3 and 4: no code; 3 waits for the user's later discussion.
