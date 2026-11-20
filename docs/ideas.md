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
