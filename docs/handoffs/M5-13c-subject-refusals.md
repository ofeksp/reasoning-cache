# Handoff: M5 / 13c T's subject refusals (2026-11-28)

Only what the next lead needs and can't get from the spec, the PR or ARCHITECTURE.md. Design
belongs in the D-number, review details in the PR comments: don't repeat them here.

**Done:** 13c (spec `docs/slices/M5/13c-subject-refusals.md`, criteria C1-C5), PR #262 (merged
with this handoff). Decisions: D72 (c), amending D67 f's "differences never printed" for stdout.

**Peak context:** implementer r1 274k, r2 184k, r3 150k, r4 105k (stopped: stale binary), r4a 112k; lead about 240k.

## Next
1. **Done before merge:** the manager re-recorded the showcase at 14360a7 with a fresh release
   build (`/private/tmp/claude-501/showcase-13c-r2`, about $0.32); r4a copied it into
   `crates/arc-cli/tests/fixtures/mvp/` (03 reworded now hits; 06 prints T's differences). The
   first re-record (`showcase-13c-stalebin`) ran a binary built before 13c and was discarded.
   Codex r4a #2 (the recorded root's `1e9` rounding loses exact totals near 1e9 dollars) goes to
   M5/14's precision work: fixing it means changing `arc-build` or hand-editing B's output.
2. **Live sweep 3** (after 13c and M5/14 merge; 17 seeds now): any hit on a near miss
   (book-payment 06, lunch-payment 06) or a wrong hit reopens 13c. Read the report's new T column
   for every remaining refusal: the 4 sweep-1 rewording refusals, soup-lentils 03 and showcase 03
   ("daily supply cost" read as one-time; dropped from 13c in spec review, M3) are waiting on it.
   lunch-payment 05 (two-person, pronoun-only roles) may fall back under C3's fifth point: a false
   fallback by design, not a regression.
3. **Known wrong-hit class, not fixed (N2; security m2 r1, spec m1 r2):** a gender-swapped rename
   plus a pronoun swap can make the rendering byte-equal to the question ("Nora has 30 dollars
   and Sam has 20 dollars. She gives him ..." against a Leo/Mia "She gives him" cache). 13b
   accepts it too; only role-naming slot descriptions (check 1) refuse it. No seed covers it (one
   near miss per seed). Two ways to close it, for the pronoun-slot work: Phase 3 makes the
   template's pronouns slots (`arc-build`), or T's data carries the entry's original question
   (`StoredEntry::query`; a T request change, so a re-record). Record it in PLAN Follow-ups.
4. Deferred, After MVP (hardening freeze): visual line wrap by long space runs in a `difference`
   line (security h2 r1); a credential the user puts in the question echoed by T to stdout and
   the sweep summaries (Codex B2 r1; S's text has the same exposure); a literal Cf character in a
   hand-made sweep directory (Codex B3 r1; `arc serve` escapes them).

## Gotchas
- The template keeps the seed's literal pronouns; most subject refusals came from that, not from
  T being strict. Any pronoun rule must say which slot a template's fixed pronoun belongs to, or
  refuse when the template cannot tell (C3's fifth point): review found a wrong-hit walk for
  every looser version (positional referents, undetermined slots).
- An adversarial seed must hit the widened path: a near miss that swaps a name for a pronoun is
  already check 2's case and tests nothing new (security M1 r1).
- A seed must not state the giver's own money: "both amounts fit the giver's balance" is a
  three-quantity condition, so Phase 3 may set `other_conditions` and the subject variant falls
  back `unchecked-condition` before T (Codex r2).
- **Rebuild before every live run.** `scripts/showcase --live` records the head of the source
  tree in `run.json`, not the binary's: a stale `target/release/arc` records the old prompts.
  Check a fresh recording's T system prompt for the slice's new text before copying it in.
- `gate test` refuses below 30 GB free; an implementer that hits it waits (the manager freed
  space once during r3).
- Worktree-isolated leads: run each git command on its own (chains with `;`/`&&` are refused).

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-serve -E 'test(equivalence) | test(pronoun)' && cargo nextest run -p arc-cli -E 'test(difference)'
scripts/tests/seeds.test.sh && scripts/tests/sweep-report.test.sh
```
