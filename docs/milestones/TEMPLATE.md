# M<n>: <milestone name> (<YYYY-MM-DD>)

The manager writes this at each milestone end and publishes it as a private Artifact page for
the user (`docs/ORCHESTRATION.md`, Milestone end). Plain words first: the user should know in two
minutes what works, what changed, and what comes next. Link details; don't paste them.

**Page:** <Artifact link> · **PRs:** #<a>–#<b> · **Handoff:** `docs/handoffs/M<n>-end.md`

## In one paragraph
<What the project can do now that it couldn't before, in user terms.>

## Demo
<A real command and its real output, trimmed: an e2e test or the `arc` CLI on replayed fixtures.
Say plainly what is faked (replayed fixtures, scripted models) and what is real.>

```text
$ <command>
<output>
```

## What changed against the plan and the paper
- <scope moved in or out, slices added or split, and why>
- <where we read the paper one way and chose something: D-number, one line>

## Decisions
- Made by the user: <list or none>
- Made provisionally by the manager (user to confirm): <list from owner-questions.md or none>

## Quality
- Integration review: <verdict, what it found, what was fixed, what is left>
- Known gaps and risks: <the honest list, most important first>

## Numbers
| Slices | Feature PRs | Production lines | Review rounds | CI minutes (month) | API spend |
|---|---|---|---|---|---|
| <n> | <n> | <n> | <n> | <n> / 1,500 | $<n> |

## Next: M<n+1>, <name>
- **Goal:** <one sentence, from the PLAN row>
- **Slices (draft):** <short list>
- **What you will see at its end:** <the demo we expect>
- **Needs from you:** <spend, credentials, downloads, decisions, with dates; or nothing>

## Attention
Up to five things to look at before trusting this report, from a Codex read of the committed draft
(`scripts/codex-review attention`) that the manager checked: claims stronger than their evidence,
decisions made without you, deferred risks, skipped verification. Zero is fine. Reviewed by:
<model>, draft commit <sha>.
- <item: the line it concerns, what is wrong or missing>

## Alignment questions
At most three, where the manager wants a direction check. Say for each one whether work waits for
the answer (only must-wait items do) and what the manager will do by default.
1. <question> (default if no answer: <...>; waits: no)
