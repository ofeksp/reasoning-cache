# M<n>: <milestone name> (<YYYY-MM-DD>)

The manager writes this at each milestone end and publishes it as a private Artifact page for
the user (`docs/ORCHESTRATION.md`, Milestone end). The reader is the **owner**, not an agent:
they want decisions, data flow and what comes next, not the process. Plain words, short sentences
(ASD-STE100 style), visual and interactive on the page. Leave out review funnels, slice lists and
process numbers; link them in the footer. Shape agreed with the user on 2026-11-24 (M4 report,
page version 3, is the reference).

**Page:** <Artifact link> · **Status:** <closed | open items>

<Two or three sentences: what the system can do after this milestone, and what it still cannot.>

## Look at these first
At most three things that need the owner **before the next milestone starts**: a change to the
next specs costs less now than after the code exists. For each one, give the item, why it matters,
and my advice.
1. **<item>**
   - Why: <one or two sentences>
   - My advice: <one sentence>

## What you can do now that you could not before
| Before M<n> | After M<n> |
|---|---|
| <capability> | <capability> |

**Still not possible:** <the honest list, each with the milestone that brings it>.

**Try it.** One real command with its real, trimmed output (the CLI or an e2e test on replayed
fixtures). Say what is replayed and what is real, the cost, and the time.

```text
$ <command>
<output>
```

## How the data flows
One concrete example traced through every step, using the real run's artifacts. Each step gives
who acts (and whether it is a paid call), what goes in and out, and the limits that apply there.
End with what lands on disk. On the page this is a click-through stepper. Flag anything in the
example that is a fixture rather than real output.

| # | Step | Who | What happens (example) | Limits |
|---|---|---|---|---|

## Decisions
Tag each decision with **who made it** (the owner, or the manager and leads) and whether it is
**hard to undo** (it shapes data on disk, a trust boundary, or later code) or a setting. Put the
hard-to-undo ones first, under "Look at these"; mark the ones that involve money. On the page,
make the list filterable by who and by hard to undo.
- **Look at these** (hard to undo): <ID, one line, who>
- **Made by you:** <list>
- **Made by me and the leads:** a table of ID and one line each

## Untested bets
Assumptions the design rests on that no test has checked yet, usually because only a paid call
can check them. For each one, say how and when we find out.

| Bet | Found out by | When |
|---|---|---|

## Money
- Spent this milestone and in total.
- Credit available, and the caps in force.
- Expected spend for the next milestone, by run. Every paid run still needs the owner's go.

## Next: M<n+1>, <name>
- **Goal and order:** one line, then the main steps in order (not slice IDs).
- **Spec questions for you, before the specs are written:** at most five. For each, give the
  options and my recommendation. Questions that must wait for the owner say so.

## Risks that change a decision
Only risks that change what the owner decides or when. Everything else stays in the review triage.

---
Details for agents: <review triage, slices, decisions D<a>–D<b>>. The integration review and the
Codex attention read (`scripts/codex-review attention`) still run; their confirmed items are
folded into the sections above, not listed as their own section.
