# Slice <nn>: <name> (<milestone>)

**Branch:** `<milestone>/<nn>-<name>` **Depends on:** <slices or none>
**Classification:** <code | docs>; <paper semantics or money: yes/no>; <sandbox, generated code,
network, secrets, money or `unsafe`: yes/no>
**Reviewers:** tests, rust, codex [, security] [, spec] (from the classification;
`docs/ORCHESTRATION.md`, Reviewers)
**Size:** about <n> production lines, excluding tests and docs (target: about 400; split
hardening into its own slice)

**One-way door:** <yes: trust boundary / WIT or on-disk format / open decision / hard | no>

## Goal
<one or two sentences>

## Paper reference
<section / equation / primitive this implements, or "n/a">

## Acceptance criteria
State the intended **behaviour**, not a mechanism (no "call `Handle::try_current()`"): the
implementer picks the mechanism, the reviewers check the behaviour.
- [ ] <observable, testable statement>

## Bounds
Anything excluded from a budget or limit (time, memory, fuel, bytes, money) names what bounds it
instead, with a test. Write "none" if nothing is excluded.
- <excluded item>: bounded by <limit>, tested by <test>

## Validation rules for model output
Every rule for parsing or accepting model output (shapes, id patterns, character classes, caps,
duplicates, size limits), listed up front so it is in the size estimate and not added in review.
Write "n/a" if the slice parses no model output.
- <rule>: <what is rejected and how it is reported>

## Tests to add first
Binding tests are **mutation-confirmed** by default: the PR shows the test fails when the code
it guards is broken (a `scripts/mutants` survivor it kills, or a hand-made mutant). A fix from
an earlier slice that this slice touches gets a regression test.
- `<crate>::<module>::tests::<name>`: <what it proves>

## Platform-specific tests
Tests that behave differently on Linux and macOS (signals, rlimits, sandboxing) need Linux
evidence before approval: the approval-time CI run, or `scripts/gate-linux <head-sha> test`
(Lima VM, aarch64; the evidence while CI is down), or a Linux container. Write "none" if none.
- `<test>`: <platform>, evidence: <CI run / `scripts/gate-linux` / container>

## Out of scope
- <explicitly not in this slice>

## Alternatives considered
One-way-door slices only (`docs/ORCHESTRATION.md`, Slice cycle step 1): the drafts (Codex and
Claude, from brief `<path>` at `<sha>`), the base chosen and why, what was folded in from the
others, what was rejected and why. Otherwise "n/a".

## Spec review
<spec path and full SHA reviewed; the `reviewer-spec` outcome (and the Codex `spec` outcome on
one-way-door slices): comment URL or summary, and what changed because of it
(`docs/ORCHESTRATION.md`, Slice cycle step 2)>
