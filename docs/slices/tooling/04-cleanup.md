# Slice 04: tooling cleanup (tooling)

**Branch:** `tooling/04-cleanup` **Depends on:** none (M5 mid-milestone cleanup; `docs/PLAN.md`
Follow-ups had well over six open rows on 2026-11-25)
**Classification:** tooling (scripts, hook config, `clippy.toml`, test-only Rust in `arc-host`,
`#[allow]`/`#[expect]` attributes at existing `arc-host` call sites, docs); paper semantics or money:
no; sandbox, generated code, network, secrets, money or `unsafe`: no code in those areas, but A2
changes a gate hook (a control that decides when `gate test` may be skipped) and A1 deletes
directories, so security reviews them.
**Reviewers:** tests, rust, codex, security (A1, A2)
**Size:** about 300 lines of scripts and config (A1 ~60, A2 ~120, A5 split ~0 net, A6 ~20,
A7 ~30), test-only Rust ~30, plus the assessment doc (A8) and script tests. Within the ~400 target.

**One-way door:** no. Every change is a script, a lint or a doc and can be reverted; what the merge
gate proves is unchanged.

## Goal
Close or explicitly re-defer the tooling rows of `docs/PLAN.md` Follow-ups: stale `target/` dirs
that `clean-targets` misses, the pre-push gate dodge, three test gaps, the compile-watch lint, the
cargo-deny version pin, and the crate assessment the user agreed to on 2026-11-25 (a report only;
no crate is adopted here).

## Paper reference
n/a

## Boundaries
- No edits under `crates/arc-llm/` or `crates/arc-build/` (a parallel lead, M5/06, works there).
  A8 may read them. If a criterion turns out to need an edit there, stop and tell the lead.
- No new dependency in any `Cargo.toml` or `Cargo.lock` committed by this slice. A8's measurements
  happen in throwaway copies that are deleted afterwards.
- No `scripts/gate live`, `scripts/live-lite` or anything that calls a paid API. No
  `pkill`/`killall`/pattern kills.
- Nothing writes the installed git hooks of this machine (`.git/hooks`, `core.hooksPath`). If A2
  needs a different hook installation, the slice changes the installer (`scripts/bootstrap.sh`,
  `.pre-commit-config.yaml`), tests it in a throwaway repo, and the handoff names the one command
  the user or manager runs to install it.

## Acceptance criteria
State the intended **behaviour**; the implementer picks the mechanism.

**A1 `clean-targets`: finished worktrees without their own PR.** (Follow-up row "skips worktrees
whose branch never had its own PR".)
- [ ] A linked worktree whose HEAD is contained in `origin/main` (ancestor or equal), or contained
  in the head commit of a merged same-repository PR, and whose working tree is clean (no modified,
  staged or untracked files outside ignored ones), counts as finished: its `target/` is deleted like
  a merged one, with a reason line that says which rule matched (`in origin/main`, or `in merged
  PR #<n>`), whatever its branch is called.
- [ ] A worktree with uncommitted or untracked changes, or whose HEAD has a commit that is in
  neither, is not deleted by this rule (the idle and gone rules are unchanged).
- [ ] All existing in-use protections still apply to the new rule (build lock, gate slot, gate-pr
  locks, a process with its cwd inside, a write in the last `CLEAN_RECENT_MIN` minutes), as do the
  "fresh fetch and gh" fail-closed rules; the main checkout's target is never touched; worktrees
  are still only listed, never removed. `--dry-run` reports the new reason.
- [ ] `docs/ORCHESTRATION.md` (Build folders) describes the new rule.

**A2 Pre-push gate covers every pushed ref and every non-docs change.** (Follow-up row "Pre-push
gate can be dodged".) Today prek hands the hook only the first pushed ref, its file filter ignores
files missing from the working tree, and the `gate-test` hook's `files` pattern skips pushes that
change no Rust file (so a scripts-only push is never gated).
- [ ] For every ref in one `git push` (not only the first), the hook decides from the commits being
  pushed for that ref, including deleted and renamed paths: when every changed path is docs-only
  (the same set `merge-pr` treats as docs-only: `docs/**`, `**/*.md`, `.claude/agents/**`), that
  ref needs no `gate test`; otherwise it does. For a new remote branch, "the commits being pushed"
  are those not already in the remote's `main`. A ref deletion needs nothing.
- [ ] A ref that needs `gate test` passes when a pass stamp matches its tree (today's stamp rule);
  else, if its tree is the working tree's, `gate test` runs as today; else the push is refused with
  a message naming the ref and saying to push it from a worktree where it is checked out. A
  multi-ref push where all refs are docs-only or stamped goes through.
- [ ] `merge-pr --update`'s authorised update push keeps its `gate fast` path exactly as specified
  in `docs/ORCHESTRATION.md` (Hooks); `CI` keeps running `gate test` directly.
- [ ] The behaviour is tested in a throwaway repo with a fake gate: a two-ref push whose second ref
  changes only `scripts/` is gated or refused (today it is not); a scripts-only single push is
  gated; a docs-only push is not; a push deleting a `.rs` file is gated; the `--update` path and the
  stamp skip still work. At least one test fails against the current hook config (shown in the PR).
- [ ] `docs/ORCHESTRATION.md` (Hooks) states the rule; if installation changes, the handoff names
  the install command (see Boundaries).

**A3 `git-env-isolation.test.sh` covers the per-test clearing.** (Follow-up row; patch in #113
comment 7103998762.)
- [ ] The isolation test hands each script test the whole hostile environment that `gate-pr`,
  `merge-pr` and the pre-push hook export (at least the variables in the comment's patch), not only
  `GATE_SCRIPT_FAILED_DIR`; deleting the per-file clearing from `gate-hook.test.sh` makes it fail
  (mutant shown in the PR).
- [ ] `gate-hook.test.sh` no longer lets "not skipping" satisfy a "skipping" assertion.

**A4 `opt_profile` policy test: URL-form package ID specs.** (Follow-up row.)
- [ ] A `profile.{dev,test}.package.<spec>` key written as a package ID spec that Cargo resolves to
  a workspace member or to a compiler-stack crate (URL form such as `"path+file:///…#arc-host@0.1.0"`
  or `"registry+https://…#wasmtime@50.0.3"`, and the `name@version` form) is judged like the plain
  name: a member key setting `opt-level`/`debug-assertions`/`overflow-checks` fails the policy, a
  compiler-stack crate optimised only through such a key counts as optimised. Unit tests cover each
  form against a synthetic manifest.

**A5 Script-test phase within its 150 s budget.** (Follow-up row.)
- [ ] The script-test phase of a cold `gate-pr full` on the slice's final head takes at most 150 s
  (the time is in the merge-gate comment); if it does not, or if the PR's measurements show it
  within 10% of the budget, `clean-targets.test.sh` is split so that no single script test takes
  more than about 60 s, with the same cases. The PR states the before and after per-test times.

**A6 Every Wasm compile goes through the compile watchdog, enforced by lint.** (Follow-up row
"`HostEngine::engine()` is public".)
- [ ] `gate fast` fails when code in the workspace compiles Wasm (a `wasmtime` component or module
  from bytes or a file) or takes the raw `wasmtime::Engine` out of `HostEngine` anywhere except the
  existing watched call sites; each allowed site carries an allow attribute with a one-line reason.
  Which methods to list (the `HostEngine::engine()` accessor, the `wasmtime` compile entry points,
  or both) is the implementer's call; the PR shows a deliberately unwatched compile added in a
  scratch commit fails `gate fast`.
- [ ] Test code may be exempted as a whole; no production call site in `arc-build` or `arc-llm` needs
  an edit (if one does, stop: Boundaries).

**A7 The local gate checks the cargo-deny version CI pins.** (Follow-up row.)
- [ ] `gate full` (where cargo-deny runs) refuses, before running it, a local `cargo deny` whose
  version differs from the one `.github/workflows/ci.yml` pins, with a message naming both versions
  and how to install the pinned one; the pin is read from the workflow file (one source), and a
  missing or unparsable pin fails closed. `scripts/bootstrap.sh` installs the pinned version. A
  script test covers match, mismatch and unparsable pin with a fake `cargo deny`. In `CI` the check
  is the same.

**A8 Crate assessment (report only).** (Follow-up row "Crate assessment", user 2026-11-25.)
- [ ] `docs/reviews/crate-assessment-2026-11.md` covers **tracing** (first, with the most depth:
  the roadmap wants per-phase timings and tries per function before the first live B build),
  **proptest** and cargo-fuzz, **schemars**, **sysinfo** and **insta**. For each: what it would
  replace or add and where (file paths), the exact version and license, the `cargo deny check`
  result with it added, the number of new crates in `Cargo.lock` (direct plus transitive, counted,
  not estimated), the clean build-time delta (method stated: which crate is built, profile,
  `CARGO_BUILD_JOBS`, cold `target/`, at least two runs), the cost/benefit, and a recommendation
  (adopt now, adopt later with a trigger, or don't). Also: for tracing, the subscriber/output crate
  needed and where spans would go; for schemars, whether its output fits the JSON Schema subset
  Anthropic's structured outputs accept for the reply schemas in `crates/arc-llm/src/schema.rs`
  (cited from the docs it relies on); for sysinfo, whether it replaces `/bin/ps` without the 2 s
  timeout residual (02c row) and what it pulls in on macOS and Linux; for cargo-fuzz, the nightly
  requirement and how it would run outside the gate.
- [ ] Nothing is adopted: no committed `Cargo.toml`/`Cargo.lock` change. The manager reads the doc
  and schedules adoption one crate per change.

## Bounds
- A1's new rule runs `git status` per worktree and at most one gh lookup per distinct HEAD:
  bounded by the number of worktrees; no new unbounded query.
- A2's hook reads at most the refs of one push and computes one diff per ref; `git ls-remote`
  (if used) runs under the existing `PRE_PUSH_LS_REMOTE_TIMEOUT` rule.
- A8's measurements: bounded by the slot cap (`CARGO_BUILD_JOBS` = the slot share); throwaway
  copies and their `target/` deleted afterwards.

## Validation rules for model output
n/a

## Tests to add first
Binding tests are mutation-confirmed (hand mutants for shell scripts, shown in the PR).
- `scripts/tests/clean-targets*.test.sh`: a clean worktree at an `origin/main` ancestor on a branch
  with no PR is cleaned with the new reason; one with an untracked file, one with an unpushed
  commit, and one in use are not.
- `scripts/tests/gate-hook.test.sh` (or a new hook test): the A2 cases above.
- `scripts/tests/git-env-isolation.test.sh`: A3.
- `arc_host::tests::opt_profile`: URL-form and `name@version` keys (A4).
- A script test for A7's version check.

## Platform-specific tests
none (all of this runs on macOS; the A6 lint also runs in `gate fast`'s Linux cross-clippy).

## Out of scope (re-deferred, rows stay in Follow-ups)
- arc-build/arc-host size cuts (02b row), the capped-reader leaf crate, Phase 3/4 byte cap, D52
  residuals, payload embedding, embedder manifest fields: other crates' slices.
- candle `gemm-f16` on aarch64 Linux: upstream.
- `.env.example` and the `cargo --config` env-injection row: the user's.
- Adopting any assessed crate (A8 recommends only).
- clap switch: IS1–IS4 slice.

## Alternatives considered
n/a

## Spec review
<filled after review>
