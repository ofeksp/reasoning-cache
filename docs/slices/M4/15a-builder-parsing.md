# Slice 15a: builder reply parsing (M4 cleanup)

**Branch:** `m4/15a-builder-parsing` **Depends on:** M4 closed (main at `8f5ce39`)
**Classification:** code; paper semantics or money: no (D37 parsing rules only); sandbox,
generated code, network, secrets, money or `unsafe`: yes in the sense of the matrix (it parses
untrusted model output for B, J and T, and decides what model text is echoed back to a model)
**Reviewers:** tests, rust, spec, security, codex (round 1)
**Size:** about 150 production lines, excluding tests and docs (estimate: A 5, B 60, C 35, D 10,
E 40). Crate: `arc-build` only. Slice 16 (another lead) edits `arc-host`, `arc-cli` and
`arc-llm` in parallel: this slice must not edit those crates. Slice 15b follows on its own PR.

**One-way door:** no (no trust boundary moves, no WIT or on-disk format; the re-ask message is
prompt text, which M5 live runs will re-tune).

## Goal
Fix group 1 of the M4 integration review triage (`docs/reviews/M4-triage.md`, "Proposed
fix-slice grouping", items C5, C3, C1, C15, C14). The triage entries are binding: each names the
evidence (file:line, scratch test) and the fix. Decision **D57** (reserved for this slice and
15b) records the choices; this slice writes its parts (a)–(e), 15b appends the rest.

## Paper reference
n/a. The paper gives no reply format for B, J or T; D22, D37, D41 c, D44 f are this project's.
Item A keeps §2.2.1 Phase 5's helper testing ("B writes test inputs") usable for list- or
tree-shaped data.

## Acceptance criteria

**A. Helper `test_inputs` are free JSON (C5, the cheapest real bug).**
- [ ] A Phase 5 reply (the `source` form and the `reuse` form, D39 a, D41 c) whose `test_inputs`
  hold any JSON, at any depth, is not refused by the positional-artifact check: in particular
  `{"children": [3, 4]}`, `{"tree": {"children": [2]}}` and keys named `operations`,
  `parameters`, `functions` or `value` with array values. It then goes on to the usual
  `test_inputs` checks (D39 a) and is accepted or refused by those alone.
- [ ] Every other place keeps the check: an artifact struct written as an array in B's Phase 1–4
  replies, in the rest of a Phase 5 reply, in J's verdict, and in T's reply outside its own free
  `parameters` field (D44 f) is still refused with `<key>[<i>] must be a JSON object`.

**B. Duplicate JSON member names are refused (C3).**
- [ ] A reply whose JSON artifact has an object with a member name that occurs more than once,
  at any depth (top level, nested artifact structs, T's free `parameters` object, parameter
  `value`s, helper `test_inputs`), is invalid and re-asked per D37, in the bare form and in the
  fenced form. Today the last member silently wins (`{"pass":false,"pass":true,"critiques":[]}`
  is read as a pass).
- [ ] The problem names the repeated name, quoted the way other problems quote model text
  (`validate::quote`: escaped, bounded), and says it is a duplicate. One problem is reported:
  the first repeated name in document order. Two names that are equal
  only after JSON unescaping (`"pass"` and `"p\u0061ss"`) are duplicates.
- [ ] Order of checks: D37's extraction rules first (no JSON, syntax error, trailing data, second
  block, non-object), so a reply that breaks one of them gets that problem as today, even if it
  also has a duplicate; then the duplicate check on the extracted object; then the positional
  check; then typed deserialisation. So the duplicate check happens before typed
  deserialisation and before the positional check, for every role
  that uses the shared re-ask loop (B in Phases 1–5, J, T), so no typed artifact is ever built
  from a reply with duplicates.
- [ ] Everything D37 rejected before is still rejected with the same problem text (syntax error,
  trailing data, second block, arrays where an object is expected, unknown or missing fields,
  wrong types), and the nesting limit (`serde_json`'s 128) still applies.

**C. The re-ask keeps model text inside the data envelope (C1).**
- [ ] The user turn that answers an invalid reply has two parts: a fixed instruction text that is
  identical for every re-ask of every phase and role (no problem, count, phase or model text in
  it), and the problem list as a JSON value inside the same `<untrusted-data>` …
  `</untrusted-data>` section and with the same escaping as D37's first user message (every `<`
  written as `\u003c`), so a problem quoting model text can never close the section or read as
  host instructions.
- [ ] The fixed text tells the model that the data section lists the problems with its previous
  reply and that it must reply again with one corrected JSON object only.
- [ ] The echoed assistant turn is unchanged (B's reply, all content blocks, or the
  `(empty reply)` placeholder).
- [ ] The data section of the re-ask holds one JSON object with exactly one member,
  `"problems"`: an array of strings, in order.
- [ ] The problem list in the re-ask is the same list as in `PhaseError::Invalid` after the last
  attempt (at most `MAX_PROBLEMS` (20) problems plus the line counting the rest), and it is
  bounded: the problem list as sent (its JSON text after the `<` escape) is at most
  `max_reply_bytes` bytes, for every problem text (quotes, backslashes, control characters, `<`,
  multibyte), counted including the line counting the rest. (As today, a single problem longer
  than the room left is dropped and counted rather than cut; at the 1 KiB minimum the counting
  line always fits.)

**D. Minimum reply cap (C15).**
- [ ] `BuilderConfig::validate` refuses `max_reply_bytes` below 1 KiB (1024) with a config error
  that names the field and the minimum, so the guarantee in C (the list fits the cap) holds for
  every accepted config. The default (128 KiB) and the other caps are unchanged.

**E. Linear template scan with bounded problems (C14).**
- [ ] Phase 3's template check takes time linear in the template's length for every template:
  4 MiB made only of `}}`, only of `{{`, of `{{}}` repeated, or of `{{99}}` repeated is checked
  within a few seconds in a debug build (today `}}` × 65,536 takes 636 ms in release, and both
  the `}}`-only and the `{{`-only cases rescan the remainder on every step, quadratic).
- [ ] The memory it uses for problems is bounded: a template with stray `}}` gets the
  stray-`}}` problem once, however many there are; and the template check records at most
  `MAX_PROBLEMS` (20) problems, followed by one line that counts the further template problems
  exactly (wording the implementer's, the count required). The texts of the problems it does
  record are unchanged (missing slot, out-of-range slot, leading zero, unclosed or stray `{{`),
  with the same results on every existing template test.

**F. Records.**
- [ ] `docs/ARCHITECTURE.md`: D57 (a)–(e) record the choices above (status `proposed (M4/15a)`);
  D37's text is amended where it describes the re-ask (problems now in the data section, the
  bound measured as sent), the zero-cap rule (now a 1 KiB minimum for `max_reply_bytes`) and the
  duplicate-member rejection; D44 f's free-field sentence names `test_inputs` as Phase 5's free
  field.
- [ ] Doc comments of the changed functions cite D37/D57.

## Bounds
- Duplicate detection memory and time: bounded by `max_reply_bytes` (the reply is refused
  before parsing when larger, D37) and the nesting limit; tested by a reply near the default
  cap made of many small objects and nested to the limit: with one duplicate at the end it is
  refused naming that duplicate, without it it passes the duplicate check (no stack overflow
  either way).
- The re-ask problem list: bounded by `MAX_PROBLEMS` and `max_reply_bytes` as sent (C); tested
  by problem lists made of escape-heavy text at the minimum cap (1 KiB) and at the default.
- Template scan: linear in the template, which is bounded by `max_reply_bytes`; problems
  recorded capped at `MAX_PROBLEMS` plus one counting line; tested by E.

## Validation rules for model output
All in the shared re-ask loop (`phases.rs`), applied to B, J and T replies:
- Duplicate member name in any JSON object of the artifact: refused before typed parsing,
  problem `duplicate key <quoted name> in the JSON artifact` (exact wording is the
  implementer's, the quoted name is required), re-asked per D37.
- Positional-artifact check: skipped for T's top-level `parameters` (D44 f, unchanged) and for
  Phase 5's top-level `test_inputs` (new); applies everywhere else, unchanged.
- Re-ask: the problem list (model text included) goes only into the escaped data section; the
  instruction text is a constant.
- `max_reply_bytes` ≥ 1024 (config, not model output; listed because it bounds the re-ask list).
- Template: stray `}}` reported once; at most 20 template problems plus an exact count of the
  rest; scan linear.

## Tests to add first
Binding tests are mutation-confirmed (`scripts/mutants`, or a hand-made mutant noted in the PR).
- `phases::tests::test_inputs_with_struct_list_keys_are_free_json`: the C5 scratch replies
  (`{"children":[3,4]}`, nested `{"tree":{"children":[2]}}`, `operations`/`parameters`/
  `functions` keys) pass the parse of a Phase 5 reply in both forms, and a `children` array of
  numbers in a Phase 2 reply is still refused.
- `implement::tests::helper_with_list_shaped_test_inputs_is_accepted`: a helper whose
  `test_inputs` hold `{"children": [3, 4]}` gets past parsing to dispatch on the first reply (no
  re-ask).
- `phases::tests::duplicate_member_is_refused_bare_and_fenced`: `{"pass":false,"pass":true,
  "critiques":[]}` bare and fenced is refused with the duplicate problem naming `pass`; so are a
  duplicate in a nested object, in T's free `parameters` object, in a parameter `value`, in
  `test_inputs`, and the escaped-equal pair `"pass"`/`"p\u0061ss"`.
- `judge::tests::duplicate_pass_member_is_reasked_not_passed`: a J reply with duplicate `pass`
  members is re-asked, and if J repeats it until the retries run out the judge errors (never a
  pass).
- `phases::tests::existing_rejections_keep_their_problems`: one case per D37 rejection
  (syntax error, trailing text, second block, top-level array, unknown field, missing field)
  keeps its problem text.
- `phases::tests::reask_text_is_fixed_and_problems_are_in_the_data_section`: a re-ask after a
  reply that makes a problem quote `</untrusted-data>` and other model text: the user turn's
  text outside the data section equals the fixed text for two different problem lists and two
  roles; the problem list appears only inside the section, with every `<` escaped; the section
  parses as JSON and holds exactly the problems of the error.
- `phases::tests::reask_problem_list_fits_the_cap_as_sent`: for caps 1024 and 128 KiB and
  problems made of `<`, `"`, `\`, control characters and multibyte text, the list as sent is at
  most the cap and the counting line is present when something was cut.
- `config::tests::max_reply_bytes_below_one_kib_is_refused`: 1023 refused naming the field,
  1024 accepted.
- Existing tests that set `max_reply_bytes` below 1 KiB (values 8, 64 and 700 in the phase,
  implement and root tests; the zero case in `config.rs`'s table) are moved to caps ≥ 1024 with
  inputs scaled so they still test what they tested (the zero case becomes a below-minimum
  case).
- `validate::tests::template_scan_is_linear_and_its_problems_bounded`: 4 MiB of `}}` gives
  exactly one stray problem; 4 MiB of `{{`, of `{{}}` and of `{{99}}` give at most 20 problems
  plus a counting line with the exact remainder. Each case runs on a helper thread and the test
  fails (does not hang) if it has not finished within a generous bound (e.g. 10 s,
  `recv_timeout`); a quadratic scan takes minutes.
- `phases::tests::duplicate_check_is_bounded`: the Bounds case above.
- `phases::tests::extraction_errors_win_over_duplicates`: a reply with a duplicate and trailing
  text, and one with a duplicate and a second block, get the extraction problem.

## Platform-specific tests
none.

## Out of scope
- Group 2 (Phase 3/4 checks, preflight, D56): slice 15b.
- C4, C6, D52 i(3) (M5 container slice); group 3 and C17 (slice 16, other crates).
- Changing D37's JSON extraction rules other than duplicates (e.g. the "JSON next to the block"
  heuristic).
- Phase 5 feedback caps (`max_feedback_bytes`, D39 f), which are not re-ask problem lists.

## Alternatives considered
n/a (not a one-way door). Choices the triage left open, recorded in D57:
- C3 scope: every object at every depth, not only J's verdict (a duplicate is ambiguous
  anywhere, and T's `parameters` keys are descriptions where a duplicate would silently drop a
  value).
- C15 minimum: 1 KiB rather than the 48-byte `MORE_LINE_BYTES` floor (no useful artifact fits
  in less, and the counting line always fits; a single huge problem is still dropped and
  counted, as today).
- C14: cap the template problems at the scan (20 plus a count) rather than only deduplicating
  stray `}}`, so no template makes the check collect millions of strings.
- C1 bound measured as sent (escaped) rather than as listed, since the list is now sent inside
  the escaped section.

## Spec review
`reviewer-spec` on `792693f8c87cf1e1607869b98fc97abd43be8e32`
(https://github.com/ofeksp/reasoning-cache/pull/134#issuecomment-7125207643): 0 blockers,
1 major, 6 minors, all fixed in the next commit. Major: `{{`-only templates were a second
quadratic path and the template problems were unbounded (E now caps them at 20 plus an exact
count and requires linear time for every template). Minors: lost `\u` escapes restored; the
re-ask data shape named (`{"problems": [...]}`); the 1 KiB claim corrected (a single huge
problem is dropped and counted); check order and "first duplicate" stated; timing test fails
on a helper-thread timeout instead of hanging, the duplicate bound test has outcomes; existing
tests with caps below 1 KiB listed.
