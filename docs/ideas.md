# Ideas for later

The owner's ideas, parked until there is time for them. Not decisions and not part of
`PLAN.md`. When one is picked up, it gets a milestone/slice and, if it changes behaviour,
a `D` entry in `docs/ARCHITECTURE.md`. Each idea keeps the owner's words first, then the
manager's notes.

---

## I1. Regex fast path for parameter extraction (2026-11-20)

**Owner's idea.** Where possible, extract parameters with a regex instead of calling T
(Haiku), for inputs that are the exact same question in the exact same format. This helps
agentic workflows (for example in the cloud) that send the same question shape many
times.

**Where it fits.** In IS1–IS4 a hit on an entry point calls T to fill the template
`q(•1…•n)` from the input. That call is the main per-hit cost and latency left after
caching. Agent traffic is often machine-generated, so many inputs match the template
character for character apart from the slots, and the T call is avoidable.

**Manager's notes (refinements).**
- **Make the check exact, not just a match.** A regex that matches can still capture the
  wrong span, and a wrong parameter gives a confidently wrong answer. So accept the regex
  result only if re-rendering the template with the captured values reproduces the input
  byte for byte (after one fixed normalisation, e.g. whitespace). That makes the fast path
  provably correct for exact-format inputs. Anything else falls back to T, so quality can
  only stay the same.
- **Derive the extractor, don't hand-write it.** The template is already known when B
  registers the entry point (§2.2.1), so the host can build the regex mechanically: the
  literal text escaped, one capture group per slot. No LLM needed, and no generated code to
  sandbox. Slot types (integer, number, short text) narrow the groups.
- **Use the `regex` crate.** It runs in linear time, so there is no ReDoS from a
  pathological template, and it compiles in the host, not in the wasm guest. Cap template
  and input length.
- **Ambiguity.** Two adjacent text slots, or a slot value that contains the following
  literal text, can split more than one way. Require exactly one way to split (or the
  round-trip check above to pass for the unique split); otherwise use T.
- **Learn formats from traffic (optional, later).** Agents often reuse a format that differs
  from B's template wording. After T extracts successfully, the host could record that
  input's literal skeleton as an extra exact-format pattern for the same entry point, with
  the same round-trip check before it is trusted.
- **Paper fidelity.** This is a deviation from the paper, which always uses T. Put it behind
  a config flag, keep it off for the paper-faithful evaluation (M6), and report it as a
  separate column (T calls avoided, Savings× with and without it).
- **Measure first.** Log how many hits are exact-format before building it. If agent
  workloads rarely repeat the format byte for byte, the learned-format variant matters more
  than the template-derived one.
- **Where it would land.** After M5 (invocation pipeline works end to end), as a small
  slice in M7 (Stretch), or earlier if the M6 numbers show T calls dominate hit cost.

---

## I2. Deterministic compiled mode, no models at serve time (2026-11-20)

**Owner's idea.** Build on the paper's compiled programs with another mode that compiles
caches to deterministic code only. It relies on the regex parameter extraction from I1 and
uses no model at all. Only a cache miss, or parameters that can't be extracted (also a miss,
if extraction is treated as part of the program), falls back to S.

**Why it's attractive.** A hit then costs microseconds of CPU and no API money, gives the
same output every time (reproducible, testable), and works offline. Agentic workflows that
repeat the same question shape are exactly where this pays off.

**Owner's decisions (2026-11-20).**
- The embedding model stays: it runs locally on the CPU, so "no model" means no LLM calls.
  It is used only to search for the right program (routing), never inside the programs.
- A configurable middle fallback tier is wanted: deterministic → normal ARC (embedding + T)
  → S, with the chain set per deployment.

**Manager's notes (refinements).**
- **What "no model" has to cover.** Today a hit can use a model in three places:
  1. routing (IS1): embedding similarity against entry points. Stays (owner's decision):
     EmbeddingGemma is local, cheap and deterministic. The I1 exact-format patterns can still
     be tried first as a shortcut;
  2. extraction: T, replaced by I1's regex with the round-trip check;
  3. inside the program: the LLM-backed primitives (`lm`, `extract`, `convert`/`smart_convert`).
- **Deciding which caches qualify is checkable, not a guess.** Our sandbox already has an
  import allow-list (D25–D28). A cache is deterministic exactly when no component in its
  `do` tree imports an LLM-backed primitive. The host can verify that from the compiled
  components, so the mode is a per-entry-point property, not a global switch.
- **Make more caches qualify.** When compiling, B can be asked to replace `lm`/`extract`
  calls with plain code where the logic allows (parsing, arithmetic, lookups), and J
  verifies the replacement against the same validation set. Entry points that still need a
  model either stay in normal mode or are not served in this mode.
- **Fallback chain (decided: configurable).** Default deterministic → normal ARC
  (embedding + T) → S. The middle tier catches paraphrases of known questions at Haiku cost
  instead of Opus cost; a deployment can drop it to get deterministic → S.
- **Embeddings inside programs.** Today `do` and `load` resolve a callee by its description,
  which uses the embedding at run time. To keep embeddings out of the programs, the compiled
  deterministic form binds every `do`/`load` target at compile time (description → concrete
  function, checked once), which is what the paper's compilation step does anyway. A program
  whose callee can't be bound statically doesn't qualify for this mode.
- **Determinism needs a few guarantees.** No wall clock or randomness (already forbidden by
  the sandbox), a fixed fuel limit, and fixed float behaviour (wasm floats are
  deterministic apart from NaN bit patterns, which we can canonicalise). Same input → same
  bytes out, which allows a test that replays inputs and compares outputs exactly.
- **Correctness.** With no T, the only check at serve time is the I1 round-trip. That is
  enough for extraction; program correctness still rests on build-time validation (Stage 1
  and Stage 2), so this mode should only serve entry points that passed both.
- **Packaging.** This is a natural target for the paper's "compilation" (ARCHITECTURE,
  option 3): the deterministic subset can be linked into one native module or one wasm
  component with no host model dependencies at all.
- **Paper fidelity and measurement.** Separate mode, off for the paper-faithful evaluation.
  Report coverage (share of traffic served deterministically), Savings× and accuracy
  against normal mode on the same inputs.
- **Where it would land.** M7 (Stretch, next to the existing "Compilation mode" item), after
  I1. It depends on I1, on M5's invocation pipeline, and on M6's numbers.

---

## I3. Cheap `live-lite` gate on cheaper models (2026-11-22)

**Status: accepted (user, 2026-11-24)** as an M5 slice: all roles on Haiku, about $0.25 cap per
run, run only when the user asks. See `docs/PLAN.md`, Post-M4 design review.

**Owner's idea.** For live tests, use cheaper models than Opus (Sonnet or even Haiku), maybe
as a `live-lite` gate. **Agenda item for the design review after M4** (the owner wants no
live runs before M4 is finished and that review is done).

**Manager's notes.** Defaults today: S/B/G/J on `claude-opus-5-5` ($4 in / $20 out per MTok),
T on `claude-haiku-5-5` ($0.10 / $0.50); `claude-sonnet-5-5` is $2 / $10. Prices as of
2026-11-22. A live test checks one of three things, and only the first can move to a cheaper model:
- **Plumbing** (auth, wire format, streaming, retries, usage accounting, budget-guard
  reconciliation against billed usage): model-independent, so Haiku fits. About 10 small
  calls cost under a cent. Limits: the config refuses fallbacks on `claude-haiku-*`
  (`crates/arc-llm/src/config.rs`), so the server-side fallback path needs one Sonnet call; a
  Haiku run checks only Haiku's price row.
- **Prompt/parser contracts against real output** (B's analysis, J's verdicts): needs the
  configured models. Haiku formats and phrases differently, so a Haiku pass doesn't prove Opus
  output parses, Haiku failures on B's harder tasks are noise, and fixtures recorded from Haiku
  would make replay tests unrepresentative. This is Q6 (about $2–5, once).
- **Quality / paper results** (M6): configured models only. Moving a production role off
  Opus is a paper-fidelity and cross-milestone design question, not a test choice.

**Proposal.** `scripts/gate live-lite`: all roles on Haiku via the role model override,
small `max_tokens`, hard cap about $0.25 under the M2 budget guard and the D43 cap; on
demand, perhaps at each milestone end. It still spends money, so the CLAUDE.md rule for
`live` applies (only when the owner asks; a standing approval under the cap is the owner's
call). Where it would land: a small slice after M4, next to the Q6 spike.

## I4. Deterministic machine with S fallback (2026-11-24)
Parked by the user on 2026-11-24, to be decided after M6 numbers exist. The full design is in
`docs/proposals/2026-11-24-deterministic-machine.md`: a cache hit makes no LLM call, and
anything the machine is unsure about goes straight to S. It updates I2 (fallback straight to S,
and any cheap deterministic CPU model allowed).
- **Decided now (user, 2026-11-24):** if it is picked up, the first step is a **no-model
  baseline**: a rule-based quantity parser, slot assignment by type and range, and abstention to
  S. A trained CPU slot scorer comes only if that baseline's coverage is too low.
- **Hooks already in M5** (user, 2026-11-24): see `docs/PLAN.md`, M5 spec decisions.

## I5. Dedicated extraction model for T's IS2 extraction (2026-11-27)
Parked (proposal `docs/proposals/2026-11-27-extraction-model-for-t.md`, #257, from a discussion session). Nothing to build now.
- **Trigger:** Cloudflare releases Clairic's open weights (with a license, size and context limit). Then one offline evaluation slice against the M5/12 sweep queries (`demo/seeds/`), compared with T's extraction after M5/13.
- **Reserved for the user:** adding a second model provider or a local extraction model at all, and any weights download (as for D33).
