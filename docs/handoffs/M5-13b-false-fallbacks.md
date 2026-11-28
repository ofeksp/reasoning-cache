# Handoff: M5 / 13b reduce false fallbacks, prompt changes (2026-11-28)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 13b (spec `docs/slices/M5/13-false-fallbacks.md`, criteria B1, B1a, B4-B6; B2 not
taken by the manager, B3 dropped in review), PR #259 (merged with this handoff). Decisions:
D72 (b).

**Peak context:** implementer r1 206k, r2 128k, r3 98k, r3a 98k; lead about 175k.

## Next
1. **13c (manager, 2026-11-28): T's subject refusals.** In live sweep 2
   (`/private/tmp/claude-501/seed-sweep-2/summary.md`, 16 seeds, $3.80), 0 wrong hits in 59
   hits, book-payment 06 (role swap) fell back, and the match hit rate rose to 73.8% from
   62.7%. But B1 did not land: subject variants hit only 5 of 16 (6 of 15 before). Even a
   pronoun-only change (nurse-shifts 05, "she" to "he", no name) gets `different`. Scope for 13c:
   - pronoun-only subject changes;
   - the new `equivalence-uncertain` reason (4 serves: bakery-queue, bike-rental,
     savings-interest subject variants);
   - first, put T's short reason (its `differences`) in the serve trace, which is cheap. T's
     reply carried only the verdict (16 output tokens), so the sweep could not show why.
   - The recorded showcase's variant 03 (reworded) now falls back `not-equivalent`. T reads the
     supply cost as a one-time expense, although its slot says "daily supply cost in dollars"
     (Codex r3a). `e2e_mvp`'s table follows the recording.
2. Follow-ups:
   - **Codex r3a major (confirmed by r3a, not fixed):** the guest in the new `e2e_mvp`
     recording rounds each day's revenue to cents before multiplying, so an untested price of
     1.125 over 8 days answers 565.04, not 565. The class is the M5/10c precision follow-up: it
     needs a Phase 5 precision rule or M6's build-time variant check. Stage 2 and J only run
     the seed's values.
   - B3 (a rate's reference amount as a parameter) waits for M6's build-time variant check
     (spec B3).
   - B2 (iii): "serve fallback for untested values at a bound", After MVP.
   - After MVP (hardening freeze): T is not told the answer kind (security m2), alias claims in
     a question (security m4), and a near miss that renames and swaps together (security m3).
   - The pre-existing hard-coded text-slot name (Codex r1 B1) goes to M6's variant check.
   - soup-lentils 04 hit 6.1425 against S's $6.14 (the report's rounding row).

## Gotchas
- Worktree-isolated leads: shell commands that chain git with `;` or `&&` get refused. Run each
  git command on its own.
- B1's prompt wording moved three times in review: "could name a person", then "must state a
  name", then "may contain a name". Keep the conservative wording: Codex found a wrong-hit
  walk for each narrower version.
- The seeds test caps the seed count at 16 now; a 17th seed needs that bound and the
  sweep-report total changed.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-serve -E 'test(equivalence)' && cargo nextest run -p arc-build -E 'test(answer_contract) | test(one_output) | test(exactly_four)'
cargo nextest run -p arc-cli --test e2e_mvp && scripts/tests/seeds.test.sh
```
