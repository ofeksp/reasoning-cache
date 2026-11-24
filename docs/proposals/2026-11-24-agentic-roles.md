# Proposal: Give each role the interaction it needs (B as a tool-using agent)

**Status:** accepted in part (user, 2026-11-24): schema-enforced replies are an M5 slice before
`live-lite` (`docs/PLAN.md`, Post-M4 design review). B as an agent is decided after the M5 live run.
**Date:** 2026-11-24 **From:** discussion session "agent loop and tool calls per role"
**Area:** `arc-llm` (wire types: tools, tool_use/tool_result, `output_config.format`),
`arc-build` (phases, implement loop, judge, root validation), later M6 (G) **Starts from:**
discussion
**Size guess:** several slices
**Reserved for the user:** cross-milestone design (replaces M4 decisions D37 reply format,
D39e "no growing conversation", D41b pushed reuse hits; changes the Q6 spike's "strict JSON"
bet); API spend (a multi-turn B loop changes the per-build cost profile and needs a live
measurement before the $10 cap (D43) is re-set).

## Problem
The user, 2026-11-24: "we're building an agent", and each LLM should get what it needs to
do its best work. Today no role does: every model call is one request and one reply.

- **No tool use exists.** `MessagesRequest` (`crates/arc-llm/src/wire.rs:17`) has no `tools`
  or `tool_choice` field, and `InputBlock`/`ContentBlock` have no `tool_use`/`tool_result`
  variants. Every artifact, verdict and extraction is JSON read out of free text, with
  hand-written extraction rules and re-asks (D37; reused by J in D38b, B in D39a, T in D44e).
- **B forgets between attempts.** In Phase 5 "each candidate is a fresh B request (no growing
  conversation)" (D39e). B sees only its latest candidate and that candidate's feedback. Its
  thinking from earlier attempts is lost, and so are attempts before the last one, so it
  can repeat a fix that already failed.
- **B cannot look things up.** The top 3 registry hits are pushed into the prompt (D41b).
  B cannot search with its own query, read a callee's source, or run code on inputs before
  submitting a candidate.
- **Phases 1–4 are four cold calls** (D37). Each gets the earlier artifacts as data, not the
  understanding that produced them.
- **The paper's B is an agent.** §2.2.1 Phase 5: B "enters an agentic loop", searches the
  registry, inspects source and tests candidates by dispatching them. §3.5 calls it a
  "multi-turn implementation loop" that is prompt-cached. D39e is a departure from the paper.
- **Two API constraints:** Opus 5.5 returns 400 on forced `tool_choice` (`any`/`tool`), so
  a loop must use `auto` with `strict: true` tools or structured outputs. Thinking blocks
  must be passed back unchanged in an append-only history (preserved thinking), and today's
  fresh-request design discards them on every attempt.

## Proposal
Decide per role whether it needs to be an **agent** (turns plus tools) or a **model call**
(one request, schema-enforced reply). S is out of scope: it is the client's agent (user
decision below). The session's assessment, for the manager and leads to refine:

| Role | Shape | Why |
|---|---|---|
| **B** (builder) | **Agent.** One conversation per function across all attempts, prompt-cached, append-only. Phases 1–4 also become turns of one conversation. | Open-ended: write code, see errors, test, revise. The paper describes it this way. |
| **J** (judge) | **Model call**, schema-enforced verdict. Optional later: a short bounded loop with read-only tools (run the function on inputs J chooses, read a callee's source). | Independence from B matters more than turns. One seed run cannot show that a function works only for the seed values; probe runs could. |
| **T** (target) | **Model call**, schema-enforced. Never an agent. | Hot path. Turns would eat the 16–291× invocation saving. |
| **G** (generator, M6) | **Model call**, schema-enforced. Optional later: a tool to compute the perturbed problem's answer before proposing it. | Fewer perturbations rejected by the 2-judge committee. |
| `lm` / `extract` / `smart-convert` primitives | Model call, unchanged. | Cache runtime; the deterministic-machine proposal removes them anyway. |

**B's tools** (host-implemented, every result is untrusted data as today):
`search_functions(query, k)`, `read_function(description)`, `compile(source)` (source gate,
narration check, build), `run(source or description, inputs)` (sandboxed dispatch, outputs
and narration), `submit(...)` (the D39 checks, then J; a fail returns J's critiques as the
tool result). The conversation ends on an accepted `submit` or when a cap is reached.

**What stays:** every call goes through `LlmClient::complete` and the budget guard;
record/replay fixtures (one per request, multi-turn included); the sandbox and build
hardening; caps on calls, compiles and spend (D43, D52), now counted per conversation.
Rust has no official SDK (D22), so this is a hand-written manual loop over our wire types.

## User's decisions
- 2026-11-24: "it took me a while but i am starting to recognize that we're building an
  agent. and i want to make sure that each LLM get's what it's needed to do the best work.
  probably work in turns and have tool calls."
- 2026-11-24: S is out of our control: in a real-world scenario it is "some other agent of
  the client and we'll only have API access to it". (The user first wrote "B", then
  confirmed "I meant S".) Focus on the other roles and "see which of them needs to be an
  agent and not just a model call".
- 2026-11-24: Timing is the manager's decision, but the user suggests deciding it after M6.

## Considered and rejected
- **Every role as an agent:** T is the hot path and its cost is the paper's main result;
  J's value is independence from B; G is a generation task.
- **Managed Agents or another hosted agent harness:** each call must go through our budget
  guard and record/replay, and B's tools must run our sandboxed host. A hosted loop bypasses
  both.
- **Keeping fresh requests and adding more history to the prompt:** discards thinking
  blocks and pays to resend the context every time, where an append-only conversation reads
  it from the prompt cache.
- **Keeping hand-parsed JSON:** structured outputs and strict tools give schema-valid
  replies, so most of D37's extraction rules and format re-asks go away.

## Open questions
- Order against the M5 Q6 spike. The spike tests "real replies fit our strict JSON formats",
  and this proposal removes that format. Spend on the current format, or switch first? The
  user leans towards deciding after M6.
- Cost per build: a growing conversation versus fresh requests, with prompt caching on.
  This needs a measurement (live spend, the user's OK) before D43's $10 cap is re-set.
- What S's interface becomes now that S is the client's agent. D20 already takes only S's
  visible solution, but a miss falls back to S: through what API, and who pays?
- Whether J gets probe tools in the first version or later, and how to keep a probing J
  from being steered by B's code.
- Whether Phases 1–4 share B's implementation conversation or have their own.
- Use of the API's task budgets (beta) as the in-loop pacing signal, in addition to our
  hard caps.

## Draft acceptance criteria
- [ ] The wire types express tools, `tool_use`/`tool_result` blocks and `output_config.format`;
      the budget guard estimates and settles them (tool definitions and tool results count
      as prompt bytes).
- [ ] B implements one function in one append-only conversation: thinking blocks and every
      earlier attempt are passed back unchanged (test: request N+1 starts with request N's
      messages, byte for byte).
- [ ] B can search the registry, read a function's source, compile and run before
      submitting; each tool has a test with a fake transport, and every tool result reaches
      B only as data.
- [ ] A conversation stops at its call, compile and cost caps with a typed error; no path
      calls the API outside `LlmClient::complete`.
- [ ] T, J and G replies are schema-enforced; a reply that does not match the schema is an
      error, not a re-ask on free text.
- [ ] Record/replay covers multi-turn conversations: a replayed build makes the same
      requests in the same order.
- [ ] A live comparison (user's OK) of build success and cost: fresh requests versus one
      conversation, on the seed problem.
