# Seed sweep seeds (M5/12 B1)

Each directory is one seed in the showcase layout (`docs/slices/M5/10-showcase.md` B2):
`query.txt`, `caps.env`, `variants.tsv`, `dev.tsv` and `variants/NN-<kind>.txt`, the question
bytes exactly as `arc serve` reads them (no trailing newline). `scripts/showcase --demo-dir
demo/seeds/<name>` runs one; `scripts/seed-sweep` runs them all under a budget.

There is **no `golden.txt`** and no answer anywhere in a seed: S's answer to the seed is its
golden, and S's answer to each variant is the reference a hit is compared with (D71; M5/12 B3,
B4c). Every variant row's `answer` is `-`.

Rules every question follows (M5/12 B1c; `scripts/tests/seeds.test.sh` checks those a regular
expression can decide): numbers are plain decimal numerals in shortest form (`2.5`, never
`2.50`; no separators, clock times, fractions or ordinals), no number words (`twice`, `half`,
`dozen`), percent is the word `percent` and no currency sign is glued to a numeral, no numeral
repeats within a question, values are scalars, and no question needs a relation between its
quantities to stay valid (so Phase 3 has no reason to set `other_conditions`). The variant
numbers give answers that are terminating decimals of at most 4 places (checked when the seeds
were written; no answer is committed).

The seven variants of every seed, in this order: `same` (byte-equal to the query), `new
numbers` (every number changed, wording kept), `reworded`, `both`, `subject` (only the subject's
pronoun, or its name and pronoun, changed), `near miss` (same numbers, a different quantity
asked) and `unrelated` (another domain). One seed differs (M5/13 B1a): `book-payment`'s near
miss keeps the same unknown and moves an action between people (Ben pays Ana instead of Ana
paying Ben), the negative case for T's name rule and its role guard (D72 b), and its subject
variant renames both people with their pronouns, word for word in place (the rule's positive
case with two names). `lunch-payment` (M5/13c C5) is the adversarial seed for T's pronoun rules
(D72 c): only its pronouns say who gives ("Leo and Mia meet for lunch. Leo has 30 dollars. She gives
him ...", the giver's money not stated, review r2); its subject variant renames both people, swapping their genders, with the pronouns
changed in place so the same person gives (expected hit), and its near miss keeps the names and
swaps the pronouns ("He gives her"), reversing the gift (expected `not-equivalent`). `dev.tsv` has 6 `pass` rows (the seed's question type
with other numbers and wording) and 4 `miss` rows (other domains), none equal to a variant.

| seed | shape | 3 or more functions expected (named intermediate quantities) | subject variant changes |
|---|---|---|---|
| `bike-rental` | multi-step arithmetic (income minus costs over days) | yes: daily bike income, daily helmet income, daily profit, total profit | Maya and she to Tom and he |
| `jacket-discount` | percentages (discounts, then a sales tax) | yes: discounted jacket, discounted boots, discounted total, total with tax | Leo and he to Ana and she |
| `fuel-trip` | unit conversion (miles per gallon, litres, price per litre) | yes: gallons used, litres used, fuel cost | Priya, her and she to Sam, his and he |
| `journey-minutes` | durations (hours and minutes to total minutes) | not claimed | his to her |
| `outfit-count` | simple combinatorics (a product of counts, a jacket or none) | not claimed | Lena and she to Omar and he |
| `painting-rooms` | rates or work (combined painting rate) | not claimed | Ana and her to Ben and his |
| `test-average` | averages (the mean of named scores) | not claimed | Jun and his to Mia and her |
| `lake-cycle` | rates (speed, distance and time both ways) | not claimed | her to his |
| `savings-interest` | percentages (simple interest over years) | not claimed | she to he |
| `soup-lentils` | multi-step scaling (a recipe scaled up, then priced per weight) | yes: scale factor, grams of lentils, cost of the lentils | Omar and his to Grace and her |
| `phone-bill` | multi-step arithmetic (a base fee plus per-unit charges) | yes: text charges, call charges, the bill | Grace, she and her to Ravi, he and his |
| `bakery-queue` | small logic puzzle (people in a queue, the counter included) | not claimed | Sam and him to Rosa and her |
| `garden-fence` | multi-step arithmetic (a perimeter, fencing priced per metre, a gate) | yes: perimeter, fencing cost, total cost | he to she |
| `nurse-shifts` | rates or work (pay for two kinds of shifts) | yes: weekday hours, weekday pay, weekend pay, total pay | she to he |
| `coffee-blend` | percentages (the share of a mixture) | not claimed | her to his |
| `book-payment` | multi-step arithmetic between two people (who pays whom); its near miss moves an action between people (M5/13 B1a) | not claimed | Ben, him and Ana to Rosa, her and Omar |
| `lunch-payment` | multi-step arithmetic between two people (who gives whom, said only by pronouns); its near miss swaps the pronouns, reversing the gift (M5/13c C5) | not claimed | Leo, Mia, She and him to Rosa, Omar, He and her |
