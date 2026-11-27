# Proposal: Park a dedicated extraction model (Clairic) for T's IS2 extraction until open weights ship

**Status:** proposed
**Date:** 2026-11-27 **From:** discussion session "extraction models (Clairic)"
**Area:** `arc-serve` (`model::extract`), `arc-build` (`Builder::extract_parameters`, root
validation Stage 2), possibly `arc-embed`-style local model loading **Starts from:** discussion
**Size guess:** docs only now (park it); one offline evaluation slice once the trigger fires
**Reserved for the user:** open decision / cross-milestone design: whether to add a second model
provider or a local extraction model at all; downloading any model weights (as for D33).
API spend: none now; a Workers AI trial would be new paid spend outside the Anthropic budget guard.

## Problem
None today: this is a parked idea, not a defect. Cloudflare announced Clairic
(https://blog.cloudflare.com/clairic-extraction-model/, 2026-10-19), a preview "extraction
model": given text (plus up to 4 images) and a map of typed fields (`text` with offsets,
`number`, `date`/`time`/`duration`, `list`, `estimate`, `forecast`), it returns one typed value
per field in one forward pass, each with `p_null` and `confidence`, null when the value is not
in the input, and generates no tokens. It runs only on Workers AI (`@cf/cloudflare/clairic`);
the post says "We intend to release the model open-weights soon" but gives no license, size,
architecture, context limit, per-token price or independent accuracy benchmark. Its own caveats:
multi-step arithmetic is unreliable, calibration is "measured, not guaranteed", every answer is
"well formed, not necessarily correct".

Our T extraction (§2.2.2 IS2) is `arc_serve::model::extract` (`crates/arc-serve/src/model.rs:68`)
calling `Builder::extract_parameters` (`crates/arc-build/src/root.rs:720`) on Haiku 5.5. Why it
does not pay to switch now (evidence from the M5/12 live seed sweep, `docs/handoffs/manager.md`
live-run log (6)):
- **Cost:** a cache hit costs about $0.0002 (T extraction **plus** T's equivalence call, E4) vs
  $0.0047 for a fallback to S. Clairic could replace only the extraction half: at most ~$0.0001
  per hit.
- **Not the bottleneck:** the 28/75 false fallbacks are T not-equivalent 11, answer kind/format
  5 + 3, answer-missing 4 + value-type 1, unchecked condition 4, value-not-in-question 3. Only the
  last 3 are plausibly extraction quality; M5/13 targets the rest. T's equivalence verdict, which
  an extraction model does not provide, is what kept 0 wrong hits in 105 serves.
- **Cost of adding it via API:** a second paid provider means a new secret, a transport behind
  the M2 budget guard, record/replay fixtures, and dependence on a preview model; it also changes
  the paper's T (a small LLM), so the paper's cost comparisons would no longer be like for like.

## Proposal
Park it with a trigger. When Clairic (or a comparable extraction model) is released with open
weights under a license we can use, run an **offline evaluation**: load it locally on CPU (as
EmbeddingGemma runs on `candle`, D33) and run it over the recorded seed-sweep serve queries,
comparing its values with T's recorded extractions and the expected answers. No API spend.

What would make it worth adopting then:
- extraction with no network call at hit time, which fits "the cache runs on the CPU" better than
  a cheaper API does;
- per-field `p_null`/`confidence` as a calibrated "value not in the question" signal for IS2, a
  possible input to the acceptance step (it would not replace T's equivalence check).

If the evaluation looks good, the change (an alternative T-extraction backend behind the existing
trait, configurable, recorded as a Decision with the §2.2.2 citation) goes to the user before any
slice is scheduled.

## User's decisions
- 2026-11-27: raised the idea: "maybe we should consider looking into using 'extraction models'
  like https://blog.cloudflare.com/clairic-extraction-model/ for our extraction needs."
- 2026-11-27: after the session recommended against adopting it now, chose to "file it parked",
  triggered by the open-weights release, rather than propose a Workers AI trial now.

## Considered and rejected
- Trial on Workers AI now: saves ~$0.0001 per hit, adds a provider, secret and spend path
  outside the budget guard, on a preview model with no published accuracy. Not worth it.
- Replacing T's equivalence call with it: Clairic extracts values; it does not judge whether two
  questions are the same, which is our only guard against near misses (15/15 caught).

## Open questions
- Who watches for the trigger? Suggest the manager adds a line to `docs/ideas.md` or its handoff
  rather than polling.
- If the weights ship in a format `candle` cannot load, is a different runtime acceptable
  (dependency and `cargo deny` cost)?

## Draft acceptance criteria
For the later evaluation slice, once the trigger fires and the user OKs the weights download:
- [ ] The model runs locally on CPU from `models/` (gitignored), no network call at extraction.
- [ ] A report compares its extracted values with T's recorded values on every M5/12 sweep serve
      query: agreement rate, per-parameter mismatches, `p_null` on the value-not-in-question
      cases, and latency per query.
- [ ] No live API call; no change to the serve path in this slice.
