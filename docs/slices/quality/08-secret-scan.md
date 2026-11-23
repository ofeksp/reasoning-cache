# Slice 08: secret scan covers the reconstructed text (quality)

**Branch:** `quality/08-secret-scan` **Depends on:** quality/02 (#117, merged)
**Classification:** code; paper semantics or money: no; secrets: yes (the recorder's secret
check and the live client's key redaction, D50 b and d)
**Reviewers:** tests, rust, security, codex (`docs/ORCHESTRATION.md`, Reviewers; security is
mandatory for a secrets slice, and every confirmed blocker/major is fixed in this slice)
**Size:** well under 200 production lines (target about 80-120), excluding tests and docs. If it
grows past 200, the implementer stops and reports to the lead.

**One-way door:** no. It adds one more view to an existing check; no format changes (wire JSON,
fixtures v1/v2 and the ledger are byte-for-byte unchanged), no new trust boundary, and nothing
the recorder or redactor accepted before is accepted after (only refusals/redactions are added).

## Goal
Close the split-secret gap left as a known exclusion in D50 (b) after PR #117 (security round 2,
comment 7109878808): a key split across two `text` blocks is recorded, and missed by the live
redactor, when another block between them has its own nested `text` member. Fix it by the
structure-independent route: also check the text the client actually reconstructs from a
response, rather than patching another JSON shape.

## Paper reference
n/a (infrastructure; D50 b, d).

## Definitions
- **Reconstructed text** of a response body: what the crate's readers rebuild from it, today the
  concatenation, in order, of the `text` of every top-level `content` element of type `text`
  (`MessagesResponse::text()`), plus, as a separate view, the concatenation in order of the
  `thinking` text of every `thinking` element (no public accessor joins it today, but a caller
  could; D20).
- **Partly decodable body:** a body whose full `decode_response` fails but that is valid JSON up
  to some point (for example a later block of a known type with bad fields, a bad `usage`, a
  duplicate key, or a body truncated mid-way, as a kept `Decode` body is). For such a body the
  reconstructed text is built from every `content` element that can be read: elements whose
  `type` is `text` (resp. `thinking`) contribute their string `text` (resp. `thinking`) members,
  whatever other elements look like, and an element cut off by the end of readable input
  contributes the members read before the cut, **including the prefix of a string the input
  ends inside** (a kept `Decode` body is truncated, often mid-string; valid escapes in that
  prefix decoded). Non-string members are ignored. Repeated members follow the reader: the last
  `type` member of an element decides its type, and its last `text` (resp. `thinking`) member is
  the one it contributes, even when that last member is not a string (a `null` or other
  non-string last member contributes nothing and drops the earlier ones, as in the reader) (the reader decodes each block through a `Value`, where the last value
  wins; adding every value instead would put a decoy string between a key's halves: security
  round 1, comment 7113076037). If the top level has more than one
  `content` member, each one's elements count, in document order.
- The text (resp. thinking) views of all response bodies of one fixture are also concatenated
  across bodies, in order (as the other per-field views already are), kept apart from the
  original views' buffers.
- An element cut off before its `type` member is read contributes nothing (excluded: the API
  sends `type` first in every block; recorded in D50 b).
- Text and thinking are **separate** views, not interleaved: no reader joins them (D20: `text()`
  never includes thinking), so a key split across a text and a thinking block is out of scope.

## Acceptance criteria
- [ ] **Recorder.** Before every write, the reconstructed text (and the thinking view) of every
  response body in the fixture (any status) is checked against the same markers as every other
  text (`sk-ant-`, `x-api-key` in any case, every given secret); a hit is
  `RecordError::SecretDetected` and nothing is written.
- [ ] **Same views as any decoded string.** The reconstructed text is not only checked
  literally: like every other decoded string it is also decoded as JSON when it is JSON (within
  the existing nesting limit) and gets the leniently unescaped view when it holds a backslash.
  So a key split as `{"k":"sk\u002d` / `ant-api03-X"}` across two text blocks is caught, as it
  is inside one block.
- [ ] **Live redactor.** `may_contain` (and so the kept `Decode` body redaction, D50 d) also
  returns true when the reconstructed text (or the thinking view) of the body contains the key.
- [ ] Both work on partly decodable bodies as defined above. Where a body cannot be read at all,
  or the scan stops at a bound, the existing rules apply unchanged (recorder: `Unscannable`
  when not valid JSON and containing a backslash, too deep or over the bound; redactor:
  conservative `true` in the same cases).
- [ ] **Every existing check is kept**: the literal text, every decoded string, nested JSON, the
  all-strings, per-field and per-level concatenations and the unescaped view still run, and every
  existing test passes unchanged except pinned work charges, whose new values the PR states.
- [ ] **No new false refusals of ordinary replies**: a reply with unknown blocks, thinking blocks
  and several text blocks that hold no marker still records, and `may_contain` stays false for it.
- [ ] **Bound re-derived.** The new view's work and memory are counted in the same scan budget
  (`Unscannable` / conservative redaction when exceeded, never a silent stop), and the bound is
  re-derived and stated in `scan.rs` (`SCAN_WORK_PER_BYTE` and its comment) and in D50 (b): what
  a reconstructed byte costs, at which nesting levels the view applies, and the resulting worst
  case per fixture byte. A test pins the worst case for the new view (as
  `worst_case_scan_shape_is_recorded` does for the existing ones). The recorder overflow test
  uses a `with_scan_limit` value between the fixture's cost without the new view and its cost
  with it (both pinned), so it fails if the view is not charged. `may_contain`'s conservative
  `true` on overflow is tested at whatever level the implementer exposes (a crate-private
  limit parameter is fine).
- [ ] **Agrees with the reader.** For bodies that fully decode, the reconstructed text equals
  `decode_response(..).text()` (a differential test over several bodies: text only, mixed
  known/unknown blocks, a fallback block, escapes and non-ASCII).
- [ ] **Docs.** The "known gap" / "pending a follow-up" exclusion is removed from D50 (b) and
  from the `RecordingTransport` rustdoc, which instead lists the reconstructed-text view among
  the checks; D50 (d) says `may_contain` covers it. Amend D50 in place (no new decision number;
  D61 is reserved if a separate decision turns out to be needed, and then the PR says why).

## Bounds
- The reconstructed-text view: bounded by the scan's work budget `scan_limit(fixture bytes)`
  (D50 b), re-derived in this slice; tested by the new worst-case pin and the overflow tests in
  the bound criterion.
- A key split across a text block and a thinking block: excluded (no reader joins them, D20);
  documented in D50 (b) with that reason.

## Validation rules for model output
The slice reads model output (response bodies) only to check it for secrets; it never accepts or
rejects a reply for the client. Rules:
- A body that is not readable JSON from the start contributes no reconstructed text; the
  existing not-JSON rules decide (above).
- Non-string `text` / `thinking` members, non-object `content` elements and a non-array
  `content` contribute nothing to the view (the other views still see their strings).
- Reconstruction is never used to decide what the client returns; `send` still returns the inner
  result unchanged, and the client's own decode is untouched.

## Tests to add first
Binding tests are mutation-confirmed (the PR shows each fails before the fix, or kills a named
mutant). Names are suggestions; the behaviour is binding.
- `replay::tests::split_secret_around_unknown_block_nested_text_is_refused`: reviewer-security's
  repro from #117 (`zz_poc_split_secret_round2`, last row): content
  `[text "sk-a", {"type":"mystery","data":{"text":"w"}}, text "nt-api03-SECRETVALUE"]` is
  `SecretDetected`, and `may_contain` is true for the body. Fails on `main`.
- `replay::tests::split_secret_around_unknown_tool_result_block_is_refused`: the unknown-type
  variant in a realistic shape, an unknown block whose nested `content` array holds a `text`
  block (`{"type":"server_tool_result","content":[{"type":"text","text":"w"}]}`) between the two
  halves; recorder and `may_contain`. Fails on `main`.
- `replay::tests::split_secret_around_known_block_extra_text_is_refused`: a known non-text block
  (e.g. `thinking`) with an extra nested `{"meta":{"text":"w"}}` member between the halves (it
  decodes; `text()` joins the halves).
- `replay::tests::split_secret_in_partly_decodable_body_is_refused`: the repro plus a later
  element that fails the full decode (a known type with bad fields) still refuses; and
  `scan::tests::may_contain_split_secret_in_truncated_body`: the repro body cut off (no
  backslash anywhere) both after the second half's closing quote and **inside** the second
  half's string, after the key's last character, makes `may_contain` true.
- Duplicate members (security round 1): `{"type":"text","text":"w","text":"<second half>"}`
  after `text "<first half>"`, and a middle block `{"type":"text","type":"mystery","text":"w"}`,
  are refused and `may_contain` is true; the differential test covers duplicate members.
- `replay::tests::escaped_split_secret_across_text_blocks_is_refused`: the
  `{"k":"sk\u002d` / `ant-api03-X"}` split (recorder and `may_contain`).
- The differential test in "Agrees with the reader".
- `replay::tests::split_secret_across_thinking_blocks_is_refused`: the thinking view.
- `replay::tests::ordinary_reply_with_unknown_blocks_still_records`: no false refusal.
- The bound tests above.

## Platform-specific tests
none

## Out of scope
- Request-side reconstruction (the stored request's message texts): requests are built by the
  caller from this crate's own types; the request is still covered by every existing view. A
  follow-up if security disagrees.
- Base64, doubly escaped or otherwise re-encoded keys (unchanged exclusion).
- Changing what the client decodes or returns, the fixture format, or the redaction of other
  error fields (D50 d unchanged otherwise).
- `docs/PLAN.md` (the manager removes the Follow-ups row on merge).

## Alternatives considered
n/a (not a one-way door). Rejected in the brief/handoff: a third per-shape concatenation rule
(two such patches in #117 each left a shape open); keeping the exclusion.

## Spec review
`reviewer-spec` on `docs/slices/quality/08-secret-scan.md` at
`cf8049e418e14dcaa77cd518afae33444d7c1382`: 0 blockers, 3 majors, 3 minors
(https://github.com/ofeksp/reasoning-cache/pull/123#issuecomment-7111779308). All taken:
mid-string truncation now counts (definition, test); the reconstructed text gets the nested-JSON
and unescaped views (criterion, test); the overflow tests are made non-vacuous; duplicate
members specified; differential test against `text()` added; text/thinking interleaving
excluded with its reason; the non-2xx option made binding (every body). Size estimate is likely
low; the 200-line stop rule stands.

Amended after round 1 (security major, comment 7113076037): repeated members follow the reader
(last wins), replacing the spec-review rule "all of them / any `type`", which let a decoy string
split a key.

Amended after round 2 (tests major / security minor, comments 7113773514, 7113622010): the
assumption both repeated-member fixes shared is "the view follows the reader's per-block
semantics"; round 2 found one more place it did not (a non-string last member), so the rule now
says so explicitly. Also: rebuilt views concatenate across bodies of a fixture; a block cut
before its `type` is a recorded exclusion. Size counts code lines (doc comments excluded).
