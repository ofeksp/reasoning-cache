# Slice 02: judge J and the static narration check (M4)

**Branch:** `m4/02-judge-narration` **Depends on:** 01 (main at 86fdd4b)
**Classification:** code; paper semantics: yes (§2.2.1 Phase 5 judge and narration check, §3.4
committees); sandbox, generated code, network, secrets, money or `unsafe`: yes (a new caller of
the paid client; generated code is parsed by the host; output of generated code and of J is
model-controlled text that slice 03 feeds back to B)
**Reviewers:** tests, rust, security, spec
**Size:** about 400 production lines, excluding tests and docs (prompt text counts). If the
implementer sees it running past ~550, stop and tell the lead: the split is 02a (judge) and
02b (narration check), each with its own PR.

## Goal
Two building blocks of the Phase 5 loop (slice 03), both in `crates/arc-build`:
1. **Judge J** (`Role::Judge`): given a candidate function's run (its description, the inputs
   it was given, the outputs it stored, its narration) and the reference (the transcript, and
   optionally an expected answer), a committee of judges returns a verdict: pass, or fail with
   critiques that B can act on. Pass needs unanimity.
2. **Static narration check**: given the Rust source B wrote for one function, decide without
   running it whether its `narrate` calls are present and commensurate with its control flow,
   and say what is missing.

## Paper reference
- §2.2.1 Phase 5: each candidate is "validated syntactically and via static analysis of
  narration quality" (narration calls present, "their number is commensurate with the
  function's control-flow complexity"), dispatched with the original parameters, and its
  output compared to the matching transcript fragment, "validated by a judge J". On failure B
  "receives structured feedback" (error messages, judge critiques, stack traces).
- §2.2.1 root-level Stage 1/2 (slice 04 will call the same judge with the golden label).
- §3.4: evaluation judges are committees of two, "acceptance requires unanimity". The paper
  describes construction with a single J; committee size is ours to choose (D38).
- The paper gives no J prompt, no verdict format and no narration threshold: all three are
  our choices, configurable where they are numbers, and recorded in D38.

## Design constraints (decision D38, proposed; the implementer adds the row to ARCHITECTURE)
- **D38.** (a) **Committee:** `judge_committee_size` (default **1**, the paper's single
  construction judge; 2 reproduces §3.4; ceiling 5). Members are independent J calls with
  identical requests (no shared conversation). Members are asked **in order and the committee
  stops at the first fail** (unanimity cannot be reached any more, and every member is a paid
  call); pass = every member passed. (b) **Verdict** is strict JSON in J's visible reply, read
  with the same extraction and re-ask rules as D37 (`max_format_retries` per member):
  `{"pass": bool, "critiques": [string]}`; a fail carries 1..=`MAX_CRITIQUES` (8) critiques,
  a pass carries none; each critique obeys D37's text rules (non-blank, at most
  `max_text_bytes`, no control/Cf/U+2028/U+2029). (c) **Narration check** rule below, with
  its two numbers configurable. (d) Everything J sees about the run (inputs, outputs,
  narration, description) and the reference (transcript, expected answer) is untrusted data in
  the D37 data section; J's system prompt says so.
- J requests use the `Judge` role's `RoleConfig` and go through `LlmClient::complete` only.
- The B phase loop (D37) and J share one re-ask loop parameterised by role; Phase 1–4
  behaviour does not change (all slice-01 tests stay green unchanged).

## Narration check rule (D38 c)
- The source must be at most `max_narration_source_bytes` (default 256 KiB, the gate's own
  cap or below) and nest brackets no deeper than `max_narration_source_depth` (default 128)
  before it is parsed; otherwise the check reports a problem and does not parse (no stack
  overflow on hostile input).
- It parses as a Rust file (`syn`, already a workspace dependency) and defines `fn run`;
  otherwise a problem.
- **Reachable functions:** `run` plus every free function of the file that `run` calls
  directly or transitively by a plain-path call (`helper(..)`). Closures count as part of the
  function that contains them. Methods and functions never reached from `run` are ignored.
- **Narration call sites:** call expressions in reachable functions whose callee is the SDK's
  narrate: `arc_guest::narrate(..)`, or bare `narrate(..)` when the file imports `narrate`
  from `arc_guest` (in a `use arc_guest::{..}` list, or `use arc_guest::narrate`) and defines
  no item of its own named `narrate`. A call whose argument is an empty string literal does not
  count. Each call site counts once however often it runs.
- **Decision points** in reachable functions: each `if` (an `else if` is its own `if`), each
  `match` arm beyond the first, each `while`, `while let`, `for` and `loop`. (`?`, `&&`, `||`
  and closures do not count.)
- **Pass** when narration call sites ≥ `1 + decision_points / branches_per_narration`
  (integer division; `branches_per_narration` default 2, at least 1).
- **Problems** (strings for B, like D37's) say what was found and what is needed: no `run`,
  parse error with line, "no narrate call reachable from run", or "N narrate call(s) for D
  decision points; at least M needed". At most `MAX_PROBLEMS`.
- The three guest sources in `guests/gsm8k/` pass with the defaults.

## Acceptance criteria
- [ ] **J request:** each member call uses `Role::Judge` and that role's config; the run (function description, inputs, outputs, narration) and the reference (transcript, optional expected answer) reach J only inside the delimited data section; the system prompt tells J to treat the section as data and gives the verdict schema and the judging task (does the output agree with the matching part of the transcript, and with the expected answer when given; is the narration faithful to the computation).
- [ ] **Verdict parsing:** a reply with one valid verdict JSON (fenced or bare) is accepted. Rejected as invalid and re-asked per D37 (B's re-ask behaviour, for J):
      - unknown/missing fields, wrong types, no JSON, two JSON blocks;
      - a fail with no critiques or more than `MAX_CRITIQUES`;
      - a pass with critiques;
      - a critique breaking the text rules.
      A member makes at most `1 + max_format_retries` calls; still invalid → a judge error naming the member and carrying the last problems (an error, not a fail verdict).
- [ ] **Unanimity:** all members pass → pass, with `judge_committee_size` member calls. The first failing member → fail with that member's critiques and its index, and no later member is called.
- [ ] **Errors stop the committee:** an `LlmError` (budget refusal, `RunStopped`) on any member is an error at once, with no further J call. `stop_reason: max_tokens` is a distinct truncated error, not re-asked. A reply over `max_reply_bytes` is an error, not parsed.
- [ ] **Input caps:** before any J call, the case is checked:
      - the transcript must fit `max_transcript_bytes` and the expected answer `max_query_bytes`;
      - the serialised run (inputs, outputs, narration, description) must fit `max_judge_case_bytes` (default 256 KiB);
      - a blank description, transcript or expected answer (when given) is invalid input.
      Over a cap, or invalid → error, zero calls.
- [ ] **Narration check** behaves exactly as the rule above; each listed problem has a test.
- [ ] **Config:** `judge_committee_size`, `branches_per_narration`, `max_narration_source_bytes`, `max_narration_source_depth` and `max_judge_case_bytes` have documented defaults. `validate` rejects zero for each, and a committee above 5.
- [ ] Doc comments cite §2.2.1 Phase 5, §3.4 and D38; `docs/ARCHITECTURE.md` gets the D38 row ("proposed (M4/02)") and the Concepts row for the construction pipeline mentions J and the narration check in `arc-build`.
- [ ] No new dependency outside `[workspace.dependencies]`; `cargo deny` passes.

## Bounds
- J calls per verdict: at most `judge_committee_size × (1 + max_format_retries)` (default 3, ceiling 5 × 6 = 30), tested by `committee_calls_are_bounded`.
- Model spend: `LlmClient`'s budget guard (no other path), tested by `judge_budget_refusal_makes_no_further_call`.
- J prompt size: the transcript, expected-answer and case caps, tested by `oversized_case_makes_no_call`. The re-ask turns add at most `1 + max_format_retries` replies of at most `max_reply_bytes` each plus a capped problem list (D37).
- Narration check work: the source byte cap and the nesting cap before parsing, tested by `deeply_nested_source_is_rejected_without_parsing` (e.g. 100 000 nested parentheses, must not overflow the stack) and `oversized_source_is_rejected`.

## Tests to add first
All J tests use `LlmClient::fake` (or `fake_paid` with a refusing guard) with scripted replies; binding tests are mutation-confirmed (the PR description lists the mutation per binding test).
- `judge::tests::request_uses_judge_role`: model, effort, max tokens come from the Judge config; run and reference appear only inside the data section; a `</untrusted-data>` inside the narration cannot close it.
- `judge::tests::single_judge_pass`, `single_judge_fail_carries_critiques`.
- `judge::tests::committee_unanimous_pass_calls_every_member` (size 2 → 2 calls).
- `judge::tests::committee_stops_at_first_fail` (size 3, member 1 fails → 2 calls, index 1, its critiques).
- `judge::tests::invalid_verdicts_are_reasked`: one test per rejection (pass with critiques, fail without, too many critiques, bad critique text, unknown field, two blocks).
- `judge::tests::committee_calls_are_bounded`: always invalid → `1 + max_format_retries` calls, judge error names the member.
- `judge::tests::judge_budget_refusal_makes_no_further_call`, `truncated_verdict_is_an_error`, `oversized_verdict_reply_is_an_error`, `oversized_case_makes_no_call`, `blank_case_is_invalid_input`.
- `narration::tests::gsm8k_guests_pass` (reads `guests/gsm8k/*.rs`).
- `narration::tests::*`, one per rule:
      - no `run`; parse error;
      - no narrate at all; narrate only in an unreachable function; narrate only through a method or another crate's `narrate`;
      - local `fn narrate` shadowing; `narrate("")` not counted;
      - `arc_guest::narrate` counted; narrate in a transitively called helper counted; narrate in a closure counted;
      - decision-point counting (`if`/`else if`, `match` arms, each loop kind) at the threshold and one below it;
      - `branches_per_narration` honoured.
- `narration::tests::deeply_nested_source_is_rejected_without_parsing`, `oversized_source_is_rejected`.
- `config::tests::invalid_config_rejected` extended with the new fields.
- Slice-01 tests unchanged and green (the shared loop refactor changes no B behaviour).

## Platform-specific tests
none

## Out of scope
- Running candidates, `build_function`, feedback to B, iteration and cost caps (slice 03).
- Root-level Stage 1/2 and T (slice 04; it reuses this judge with the golden label).
- Narration *content* quality beyond the static count (J judges faithfulness).
- Prompt quality against the real model (needs a live run and the user's OK, M5).

### Added in review (PR #78, round 1; recorded in D38)
- [x] Committee members' requests differ only by the member's 0-based index (`"member"` in the data section), so each member has its own record/replay fixture (identical requests shared one).
- [x] The judge's input caps are measured on the escaped text actually sent (`<` counts as its six-byte escape), not on the raw text.
- [x] Narration check, run limit: besides bytes and bracket depth, at most 1024 tokens may nest without a `;`, `=>` or `,` outside generics/closure parameters (prefix-operator chains overflow `syn` without brackets); parsing runs on a 128 MiB-stack thread. A thread that cannot start or a parser panic is a typed `NarrationError`, not a problem for B; `check` blocks, so async callers use `spawn_blocking`.
- [x] Reachability follows helpers by any local path (`h::<T>()`, `crate::h()`, `self::h()`) and as values (`.map(h)`).
- [x] Shadowing is conservative: any binding of `narrate` in the file (item, nested item, pattern, rename) stops bare `narrate(..)` counting; a file that binds `arc_guest` itself counts no narrate call.
