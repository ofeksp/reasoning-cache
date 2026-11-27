# Proposal: Simplify overbuilt guardrails, starting with the secret scan on prose

**Status:** proposed
**Date:** 2026-11-27 **From:** discussion session "understanding the project (owner view)"
**Area:** `arc-llm` (`scan.rs`, `client.rs`), `arc-build` (`driver.rs`, `store.rs`, `phases.rs`),
`arc-serve` (`log`, `model.rs`); then any guardrail the review finds **Starts from:** discussion;
companion to `docs/proposals/2026-11-27-hardening-freeze.md` (accepted)
**Size guess:** one slice for the secret scan; a read-only review, then slices the user picks
**Reserved for the user:** security rules. Simplifying a secret, budget or sandbox check that isn't
blocking anything is not covered by the freeze's "drop any blocker" decision. The review's list
goes to the user, who picks what is simplified.

## Problem
Some guardrails were built for one threat, then reused where the threat is different. They then
grew to handle the mismatch.

**The concrete case: the secret scan.**
- `arc_llm::scan` (`crates/arc-llm/src/scan.rs`, 503 lines) is a bounded JSON-string scanner. It
  was built for **recorded API response bodies** (D50 b, d), where an escaped key (`sk-ant…`)
  can really hide inside JSON. If the text isn't valid JSON and contains a backslash, it can't be
  sure it saw everything, so it answers "may contain the key" (`scan.rs:47-50`).
- The same check (`LlmClient::may_contain_secret`, `client.rs:708`) is now called on text that is
  not a response body:
  - build inputs (question, S transcript, golden answer; `arc-build/src/driver.rs:982-988`);
  - templates and Phase 3 text (`phases.rs:151`);
  - the manifest and provenance (`store.rs:213`, `235`, `268`, `779`);
  - the serve log (`arc-serve/src/session.rs:277`);
  - serve-time model text (`arc-serve/src/model.rs:348`).
- On prose the conservative rule misfires. Any LaTeX (`\frac{1}{2}`) was read as a possible key, so
  every showcase math question was refused before any call (`docs/PLAN.md` Follow-ups, "Must fix
  before the M5/10c live run").
- The fix on the 08g branch (`ddf9e55`, PR #227) adds a second, prose mode to the scanner: +284
  lines, 239 of them tests. The mismatch is patched by adding more.
- For these texts the realistic threat is small. The key can only reach a build input if someone
  pastes it there, and B, T and J never see the key (D67 b). A literal check gives the same
  protection: the two markers plus the exact live key (and `hf_` where relevant) on the raw text.

**More likely exist.** The guardrails map compiled in this session lists 88 checks, built and
planned. Sources: `docs/ARCHITECTURE.md` D14–D69, the `docs/PLAN.md` Follow-ups,
`.claude/settings.json`, the hooks and the code. Page: https://claude.ai/artifact/8JHjHczp1yAZcs2SSgPY6F,
private to the owner. Nobody has yet asked which of them are overbuilt for their threat.

## Proposal
1. **Secret scan: use the simple check on prose.** For any text that isn't a recorded API body
   (build inputs, templates, Phase 3 text, manifest, provenance, serve log, serve model text), check
   the raw text literally: the markers, the exact live key, and `hf_` where the serve log already
   does. Keep the bounded JSON scan only for recorded fixtures and response bodies. Remove the
   prose mode added in `ddf9e55` once nothing uses it. The protection stays the same, with fewer
   false refusals and less code.
2. **A simplification review of all guardrails.** Go through the guardrail list and the code, and
   ask for each check:
   - What realistic threat does it stop, and who could trigger it: only the owner, a model, or an
     outsider?
   - Is there a simpler check that gives the same protection?
   - Has it refused legitimate work, or is it likely to?
   - How much code and test weight does it carry?

   The output is a ranked list of candidates (lines removed, friction removed, protection lost:
   ideally none). The user picks from it.
3. **Timing.** The freeze is accepted, so this does not jump ahead of 10c. Run the review after
   10c, using 10c's data on which checks actually fired. Run the simplification slices after the
   MVP passes. Exception, per the freeze: a check that blocks 10c is dropped or simplified now.

## User's decisions
- 2026-11-27 (on the session's view that the run-time secret scan is overbuilt for build inputs, and
  a literal check would do): "add the simplification to the proposal, we should look for more
  similar opportunities to simplify".

## Considered and rejected
- **Editing the accepted freeze proposal.** That was the user's wording. The session made a
  separate proposal because changing an accepted proposal sends it back to `proposed` and would
  pause the freeze.
- **Running gitleaks at run time instead.** It is an outside binary, and its pattern rules give
  false positives (`.gitleaks.toml` already needs an allowlist for SHA-256 hashes). The exact-key
  check is more precise.
- **Removing the run-time secret check entirely.** Fixtures and caches are committed or kept on
  disk, so a cheap literal check is worth keeping.

## Open questions
- Does 08g (#227) merge with its prose mode, to unblock 10c now, with item 1 simplifying it after
  the MVP? The session suggests yes: don't delay 10c for this.
- Who runs the review (a read-only reviewer agent, or a lead), and does it start right after 10c or
  after the MVP? The manager decides.

## Draft acceptance criteria
- [ ] Item 1: every non-response-body call site uses the literal check; the bounded JSON scan is
      used only for recorded fixtures and response bodies; the prose mode is removed.
- [ ] Item 1: tests show a key, the markers and `hf_` are still caught in each place, and LaTeX
      prose passes.
- [ ] Item 2: a ranked candidate list exists in `docs/reviews/`, one row per guardrail looked at,
      giving the threat, who can trigger it, the simpler alternative (or "none"), the code weight
      and the protection lost.
- [ ] The user has picked from the list before any simplification slice starts (except blockers
      under the freeze).
