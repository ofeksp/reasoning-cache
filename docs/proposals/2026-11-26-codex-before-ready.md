# Proposal: Run Codex before `ready` and in round 2

**Status:** accepted 2026-11-26 as slice tooling/06 (`docs/PLAN.md` M5 row), queued until tooling/05 merges (shared rules files)
**Date:** 2026-11-26 **From:** discussion session "orchestration review since the /manager update"
**Area:** `docs/ORCHESTRATION.md` (Slice cycle steps 3–5, Reviewers table and the "Codex is
evidence" bullet), `.claude/agents/implementer.md`, `.claude/agents/lead.md`
**Starts from:** a measurement of the code PRs merged since 2026-11-23 (below)
**Size guess:** docs only (maybe a small `scripts/codex-review` tweak, see Open questions)
**Reserved for the user:** none for API spend: Codex runs on the user's ChatGPT plan quota, not
the API budget (`scripts/codex-review` header). It uses more of that quota, so the manager
should tell the user and watch exit 75.

## Problem
Codex finds most of the issues that get fixed, but it runs only once per slice, after the
implementer is done, and never in round 2.

- **Codex is the top source of fixed findings.** From the lead triage tables of 22 code PRs merged
  since 2026-11-23 (64 rows parsed; tables in other formats were skipped): Codex raised 36
  findings and was the only source for 25. reviewer-rust raised 17 (10 only-source),
  reviewer-tests 11 (9), reviewer-spec 5 (3), reviewer-security 5 (3), the implementer itself 3.
  61 of the 64 were fixed. Example: PR #180 round 1, where Codex raised 9 of 15 rows, 6 found by
  no one else.
- **Codex is fast.** On the 29 PRs where it ran, its report was posted a median 5 minutes
  after the `ready` marker (reviewer-tests 14, reviewer-rust 5, reviewer-security 7).
- **Rounds are the main time cost.** `ready` markers per code PR: median 3 (2, 2, 2, 2, then 20
  PRs with 3, 4 PRs with 4, 2 with 5). Each fix round is a new implementer stretch, a new review
  round (median 12 min) and a triage. An implementer stretch between markers is typically
  30–80 min (e.g. #180: 14:32 → 15:58 → 16:38; #186: 18:37 → 19:36 → 20:20).
- **Round-2 majors still happen without Codex there.** Example: #186 round 2, a reviewer-rust major
  (`i64::MIN`) and a reviewer-tests major, which forced a third push. Codex is excluded from
  round 2 by rule: "it is not a round-2 reviewer" (`docs/ORCHESTRATION.md:399`).

## Proposal
1. **Implementer self-check before `ready`.** Once its `gate test` passes and it has pushed, the
   implementer runs `scripts/codex-review pr <n> --head <sha> --comment` on its own head, fixes
   the findings it agrees with, and lists every finding with a disposition (fixed, or rejected
   with a concrete reason) in the PR description. Only then does it post `ready`. Codex stays
   evidence: the lead checks the rejected ones during triage like any other finding.
2. **Codex in round 2.** The lead runs Codex on the round-2 head next to the targeted reviewers,
   at least on the slices that get round 2 today (any blocker or major in round 1), and
   triages it the same way.
3. **Round 1 stays as today.** The lead still runs Codex on the `ready` head next to the
   reviewers. That catches what the implementer's fixes introduced, and a saved report is reused
   when the head did not change (reports are keyed on the SHA).
4. **Quota guard unchanged.** Exit 75 means "say so in the PR and go on without it". If the
   extra runs make it frequent, the manager uses the existing limit (money, sandbox,
   generated-code and secrets slices, plus slices over ~300 production lines) for the
   pre-`ready` run first.

Expected effect: issues found before `ready` instead of after a review round. That means fewer
rounds per slice (target: median 2 `ready` markers instead of 3) and fewer round-2 majors. Both
can be measured (see the agent-stats proposal of the same date).

## User's decisions
- 2026-11-26: asked "is there anything else worth improving/changing/implementing to make the
  orchestration of higher quality and faster?", then chose to write this idea up as a proposal.

## Considered and rejected
- **Replace a Claude reviewer with Codex**: the reviewers find different things (reviewer-rust 10
  and reviewer-tests 9 only-source findings), and Codex is evidence, not a reviewer of record.
- **Only the implementer runs Codex (drop the lead's round-1 run)**: the implementer's fixes
  are themselves unreviewed code, and the implementer judges its own findings. The lead's run
  on the `ready` head keeps an independent read.

## Open questions
- Quota: how many Codex runs per day does the plan allow? Today it is about 1 run per slice plus
  milestone runs; this makes it 3–4.
- Should the implementer's run use `--comment` (visible on the PR) or keep the report local and
  summarise it in the PR description? Posting keeps the record; it adds a PR comment per run.
- Does round 2 run Codex on the full diff or only on the changes since round 1? That may need a
  `--base` option in `scripts/codex-review`.

## Draft acceptance criteria
- [ ] `implementer.md` and Slice cycle step 3 require the pre-`ready` Codex run and the
      findings/dispositions list in the PR description, and say what to do on exit 75.
- [ ] The Reviewers table and the "Codex is evidence" bullet allow Codex in round 2 and say when
      the lead runs it.
- [ ] The lead's triage covers the implementer's rejected Codex findings.
- [ ] After the next 5 code slices, the manager compares `ready` markers per PR and round-2
      majors with the numbers above and notes the result in `docs/orchestration-notes.md`.
