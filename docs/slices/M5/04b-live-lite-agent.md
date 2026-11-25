# Slice 04b: the manager runs live-lite (M5)

**Branch:** `m5/04b-live-lite-agent` **Depends on:** 04 (D62); PR #163 merged before any
`scripts/` change (it touches `scripts/gate` and `scripts/tests/`)
**Classification:** code (scripts + a small read-only `arc-llm`/`arc-cli` addition); paper
semantics: no; money: yes; secrets: yes
**Reviewers:** tests, rust, security, spec, codex
**Size:** about 250 production lines (wrapper script about 150, ledger read-out about 100)

**One-way door:** no. No WIT, no on-disk format change (the ledger keeps its schema; only the
run id value of live-lite runs changes), no open decision; the wrapper can be deleted to return
to today's state. The trust question (an agent may spend money) was decided by the user
(2026-11-25); this slice only builds the guard rails.

## Goal
Let the manager session run the D62 live-lite check itself, without the API key ever reaching an
agent's shell and with a cumulative cap of $10 per UTC calendar month across live-lite runs, which
ordinary environment settings in the caller cannot move (A4, A9). This guards against accidents and loops, not
against a hostile same-user process (which could read `.env` itself).
Decision **D64**.

## Background
`ARC_LIVE=1 scripts/gate live lite` (D62) makes 19 short Haiku calls, cap $0.25 per run; the
user's first run (2026-11-25) passed at $0.001990. Today only the user runs it, after loading
`.env` into their own shell. The user decided (2026-11-25) that agents may run it under
conditions. The manager's concerns: (a) the key reaching an agent's shell, (b) unbounded repeat
runs.

Facts found while writing this spec (lead, 2026-11-25):
- The budget guard's ledger path is `arc_llm::budget::default_ledger_path()`
  (`crates/arc-llm/src/budget.rs`), not configurable (D18); every read validates the whole file
  and fails closed (`budget/ledger.rs`). Ledger lines carry `run_id` and `role`, nothing else that
  could mark a live-lite run.
- The live-lite test masks `ARC_RUN_ID` (D62), so its run id is the default
  `<UTC timestamp>-<pid>`: live-lite runs cannot be told apart in the ledger today.
- **`scripts/manager-lease check` cannot tell the manager from its subagents.** A lead spawned by
  the manager sees the same `CLAUDE_CODE_SESSION_ID` and `CLAUDE_PID` as the manager (checked from
  this lead: `scripts/manager-lease status` says "held by this session"). The check does refuse
  every other Claude Code session (discussion sessions, a second app session) and any shell that
  is not a Claude Code session.
- `.claude/settings.json` denies `Bash(scripts/gate live:*)`; that rule does not match
  `scripts/live-lite`. This slice does not edit settings (the user adds an allow rule
  `Bash(scripts/live-lite:*)` if they want one).

## Acceptance criteria

### A1 Key handling
- [ ] The wrapper `scripts/live-lite` takes the API key only from the line(s) defining
  `ANTHROPIC_API_KEY` in the `.env` at the top of the working tree that contains the script (no
  fallback to another checkout, no `HOME` file). It never sources, evaluates or expands the file:
  `$(…)`, backticks, `$VAR` and other lines in it have no effect and are not exported. Accepted
  forms: `ANTHROPIC_API_KEY=value`, optional leading `export `, optional matching single or double
  quotes around the whole value, surrounding whitespace and a trailing `\r` ignored, blank lines
  and `#` comment lines skipped.
- [ ] Refused, each with a one-line message that names `ANTHROPIC_API_KEY` (or the file) and never
  the value: `.env` missing or unreadable; no definition; an empty value; more than one definition;
  a value with whitespace, control characters or an unmatched quote inside.
- [ ] The key's value never appears in the wrapper's stdout or stderr on any path, including
  every refusal, a failing run, an inherited `set -x`/`SHELLOPTS=xtrace`, and an inherited
  `BASH_ENV`; it never appears in any process's argument list (it reaches the run only through the
  child's environment); no file the wrapper writes holds it.
- [ ] No other variable from `.env` reaches the run's environment. A caller-set
  `ANTHROPIC_API_KEY` is ignored (the `.env` value wins), so the run never uses a key from the
  agent's shell.
- [ ] The wrapper's own output never echoes the run's output through a filter: the run's report
  is printed as the run prints it, and its key safety rests on D62 (the client redacts the key
  from every string it records; no model text is printed). The wrapper adds no redaction pass
  (a filter process would have to hold the key).

### A9 What code and environment receive the key (spec review M1, M2)
- [ ] The run's environment is built from an allowlist, not inherited: `PATH`, `TERM`, `LANG`/
  `LC_ALL`, `TMPDIR`, `USER`/`LOGNAME`, `HOME` (pinned, below), `CARGO_HOME`/`RUSTUP_HOME`/
  `RUSTUP_TOOLCHAIN` only at their defaults under the pinned home, `GATE_SLOTS`/`GATE_SLOT_WAIT`/
  `GATE_MIN_FREE_GB`, plus the fixed `ANTHROPIC_API_KEY`, `ARC_LIVE=1`, `ARC_BUDGET_USD=0.25`. In
  particular a caller-set `RUSTC_WRAPPER`, `CARGO_BUILD_*`, `CARGO_TARGET_*_RUNNER`,
  `CARGO_TARGET_DIR`, `NEXTEST_*`, `RUSTFLAGS`, `LD_PRELOAD`/`DYLD_*`, `BASH_ENV`/`ENV`/
  `SHELLOPTS`/`BASHOPTS`, `ARC_MONTHLY_BUDGET_USD`, `ARC_LEDGER_LOCK_TIMEOUT_SECS`, `ARC_RUN_ID`
  and `XDG_*` never reach the run (the last three keep their defaults). The implementer lists the
  final allowlist in the script header and D64.
- [ ] `HOME` is the caller's home from the user database (passwd / directory service), not the
  caller's `HOME`; the wrapper's own ledger read-out, lock and the run all use it, with `XDG_*`
  cleared, so changing `HOME`/`XDG_STATE_HOME`/`XDG_CACHE_HOME` cannot point any of them at a fresh
  ledger or lock. (The lease check keeps the caller's environment: it must find the manager's
  lease where `/manager` wrote it.)
- [ ] The key reaches the code of the working tree that contains the script (build scripts, tests,
  `.config/nextest.toml` run with it). The wrapper refuses unless that tree is clean
  (`git status --porcelain` empty: no modified, staged or untracked files; ignored files allowed)
  and its `HEAD` is `origin/main` or an ancestor of it (the local ref; no fetch). The manager runs
  it from the main checkout. Round-1 triage (items 1, 2): git runs with the pinned home, no
  system or global git config and none of the caller's `GIT_*` variables, `--untracked-files=all`;
  assume-unchanged or skip-worktree index entries and ignored files under `<root>/.cargo/` or at
  `<root>/rust-toolchain[.toml]` (round 2) are refused too; the check runs again right before the paid run (after the read-out build). Exit 8.
- [ ] Round-1 triage (item 3): the read-out and the run use the pinned home's ledger, so the
  wrapper refuses (exit 6, naming both locations) when the caller's own paid runs would use
  another one: a `HOME` that resolves elsewhere, or on Linux an absolute `XDG_STATE_HOME`
  elsewhere. Known gap, in D64: cargo config files in the checkout's parent
  directories and in the default `CARGO_HOME` are the user's own and are read.

### A2 The run
- [ ] With every check passed, the wrapper runs the existing live-lite path (D62, the same cargo
  invocation `scripts/gate live lite` runs, with its gate slot, `--retries 0` and runner timeout)
  with `ARC_LIVE=1` and `ARC_BUDGET_USD=0.25` set by the wrapper; caller-set values of those two are
  ignored. Reuse `scripts/gate`'s `run_live_lite` path, not a copy of its cargo line.
- [ ] Non-interactive (no prompt, no read from the terminal); takes no arguments except `--help`
  (any other is a usage error).
- [ ] Before the paid run it prints one line with this month's live-lite spend and what remains of the
  $10; after the run, the same line again (or, if the ledger can't be read then, a line saying so;
  the run's own exit code is kept).

### A3 Tagging live-lite runs in the ledger
- [ ] Every live-lite run (whoever starts it: the wrapper, the user's `ARC_LIVE=1 scripts/gate live
  lite`, or plain `gate live`) writes its ledger lines under a run id that marks it as live-lite,
  set by the live-lite test itself (not taken from the caller's environment; `ARC_RUN_ID` stays
  masked, D62), still unique per process. No other code path can produce a run id with that mark
  by default (a hand-set `ARC_RUN_ID` with the mark is the only way, and it only makes the cap
  stricter). The mark is recorded in D64.
- [ ] The ledger schema (`v`, fields) is unchanged; old ledgers read as before.

### A4 Cumulative cap ($10 per UTC calendar month)
- [ ] The wrapper refuses to start when this month's live-lite spend plus $0.25 would exceed
  $10.00, in exact micro-dollars: $9.750000 spent starts, $9.750001 refuses.
- [ ] "This month's live-lite spend" is what the budget guard itself would count for the
  live-lite runs: same ledger file (`default_ledger_path`, one definition, no second copy of the
  path logic), same reading and validation, same month rule (UTC month of each reservation; open
  reservations at their estimate, released ones at 0, settled ones at cost), restricted to run ids
  with the live-lite mark. Spend of other runs does not count toward the $10 (the guard's own $200
  monthly cap still covers everything).
- [ ] Fail closed: a ledger the guard would refuse (bad line, unsafe file or directory, lock not
  obtained within the guard's default lock timeout) refuses the run. A ledger file that does not exist yet counts as $0 spent (as
  the guard treats it). No per-user state directory refuses.
- [ ] The check runs while the wrapper holds its lock (A5), so two wrapper runs can't both pass it
  on the same spend. Known gap, recorded in D64: a by-hand user run started at the same moment is
  not covered by the lock; at most one such run ($0.25) can land on top.
- [ ] Counted from this slice's merge on: earlier live-lite runs (the user's first run, $0.001990)
  carry no mark and are not counted (D64 says so). A killed run's open reservation counts at its
  estimate (at most $0.25 each) for the rest of its month, as the guard counts it; fail-safe,
  cleared only by the user editing the ledger (D18).
- [ ] The ledger read-out is the Rust accounting (A4), so it needs a build: the wrapper builds it
  after the cheap refusals and before anything is sent; a failed build is exit 1 and nothing is
  sent.
- [ ] No variable, flag or file raises the $10 or $0.25, or skips the ledger check, the lock or
  the lease check (A6).

### A5 Lock
- [ ] A second `scripts/live-lite` started while one runs (any worktree on the machine) refuses at
  once with a one-line message naming the holder's pid; it doesn't wait.
- [ ] A lock left by a dead run (including `kill -9`, and a pid since reused by an unrelated
  process) does not block the next run. The wrapper never kills anything. Either an OS file lock
  released by the kernel on exit or a pid + process-start-time record (as `scripts/manager-lease`
  does) meets this; the implementer says which.
- [ ] The lock is held from before the ledger check until after the post-run read-out, and
  released on every exit path.

### A6 Manager only
- [ ] The wrapper refuses unless `scripts/manager-lease check` succeeds for the caller (exit 0).
  This refuses discussion sessions, other app sessions and plain shells. It does not refuse the
  manager's own subagents (shared session id and pid, Background); leads, implementers and
  reviewers are excluded by rule only, recorded as `[none]` in `docs/ORCHESTRATION.md` and in D64.
  The lease check must not acquire a lease (exit 5 "nobody holds it" refuses).

### A7 Exit codes (documented in `--help` and the script header)
| Code | Meaning |
|---|---|
| 0 | run passed (or `--help`) |
| 1 | run failed (every child exit other than 0 and 75 maps to 1, so 3-8 and 64 never come from the run), read-out build failed, or another error |
| 3 | monthly cap would be exceeded |
| 4 | another live-lite run holds the lock |
| 5 | not the manager (lease check failed) |
| 6 | ledger unreadable or invalid, or the caller's own ledger location (`HOME`, and `XDG_STATE_HOME` on Linux) differs from the pinned home's (round-1 triage item 3) |
| 7 | `.env` or key problem |
| 8 | working tree not clean or `HEAD` not on `origin/main` (A9), checked before the lock and again right before the run |
| 64 | usage, or not started through its shebang (`bash scripts/live-lite`: no privileged mode; round-1 triage item 10) |
| 75 | the gate found no free slot within `GATE_SLOT_WAIT` (passed through) |

Order: usage (`--help` first, exit 0), lease, tree (A9), lock, key: before anything is built.
Then the read-out build, ledger location, ledger, cap, the tree again: before anything is sent.

### A8 Rules and docs
- [ ] `CLAUDE.md` Commands: the manager may run `scripts/live-lite` (cap $0.25 per run, $10 per
  UTC month across live-lite runs, D64); full `scripts/gate live` and any other paid run (for
  example the Q6 spike) still need the user's explicit go in that session; leads, implementers and
  reviewers never run it. The `scripts/gate live lite` line stays (the user's by-hand path).
- [ ] The same in `docs/ORCHESTRATION.md` (Principle 5 and the Gates table: a row for
  `scripts/live-lite`, enforced by `[script]` for caps/lock/lease and `[none]` for the
  subagent exclusion) and in `.claude/skills/manager/SKILL.md` (the "Never run `scripts/gate
  live`…" line gets the exception).
- [ ] D64 in `docs/ARCHITECTURE.md` Decisions: the wrapper, the key rule, the run-id mark, the cap
  and its source of truth, the lock, the lease limit and both known gaps.
- [ ] The D62 static check (`scripts/tests/gate-live-lite.test.sh`: nothing else names the
  live-lite run) is updated to allow exactly `scripts/live-lite` and still fails for any hook,
  `gate-pr`, `merge-pr`, `gate-linux` or CI workflow that names either.

## Bounds
- Wrapper wait time: none (lock refuses at once; the gate's own slot wait is bounded by
  `GATE_SLOT_WAIT` if set, as for any gate). The ledger read is bounded by the guard's default
  ledger lock timeout (the caller's `ARC_LEDGER_LOCK_TIMEOUT_SECS` is not passed, A9).
- Money: $0.25 per run (D62 clamp) and $10 per UTC month across live-lite runs (A4), on top of the
  guard's $200 monthly cap. Nothing excluded.

## Validation rules for model output
n/a (no model output is parsed).

## Tests to add first
Script tests in `scripts/tests/live-lite.test.sh` (temp repo copy or temp dir with a fake `.env`,
a temp `HOME`/`XDG_*` so the ledger and lock live in the temp dir, a stub for the run and for the
lease check; never the real `.env`, never the network):
- the key (a distinctive fake value) never appears in stdout/stderr on: success, every refusal
  (exit 3–7, 64), a failing stubbed run, with `SHELLOPTS=xtrace` and with a `BASH_ENV` file
  inherited; and never in the stub's argv (the stub records its argv and environment);
- the stub sees `ANTHROPIC_API_KEY` = the `.env` value, `ARC_LIVE=1`, `ARC_BUDGET_USD=0.25`, even
  when the caller set other values; it does not see another `.env` variable; a `.env` line like
  `X=$(touch marker)` creates no file;
- each malformed `.env` case of A1 gives exit 7 naming the variable;
- cap: $9.750000 spent starts, $9.750001 refuses with exit 3; spend under a non-live-lite run id
  doesn't count; a last-month live-lite spend of $50 doesn't count (month rollover, with an
  injected or real clock as the implementer chooses, but no wall-clock dependence that can flake at
  a month boundary);
- an invalid ledger line refuses with exit 6; an unreadable ledger refuses with exit 6; no ledger
  file starts;
- lock: a live holder gives exit 4 at once; a dead holder's lock (pid gone, and pid reused) does
  not block; the wrapper sends no signal;
- lease: check exit 4 or 5 gives exit 5 and nothing runs; the check is called with `check`, never
  `acquire`;
- usage: any argument other than `--help` gives 64.
- environment (A9): a caller-set `RUSTC_WRAPPER`, `BASH_ENV`, `LD_PRELOAD`/`DYLD_INSERT_LIBRARIES`
  and `CARGO_TARGET_<triple>_RUNNER` pointing at a marker program: the marker never runs and the
  stub's recorded environment has none of them; `HOME`, `XDG_STATE_HOME`, `XDG_CACHE_HOME` set to a
  fresh dir by the caller do not change the ledger or lock used (the test stubs the
  user-database lookup, e.g. with a stub tool first on `PATH`; D64 records that a deliberately
  faked lookup is out of scope, as this is an accident guard, Goal);
- tree (A9): a modified, a staged and an untracked file each give exit 8; `HEAD` ahead of
  `origin/main` gives exit 8;
- the "never in argv" and "sends no signal" checks are observed on the stubs (the stub records its
  argv; `kill` is stubbed on `PATH` and records calls) — the wrapper's own argv is fixed by
  construction (it takes no arguments).
Rust tests:
- the live-lite month read-out equals the guard's own accounting on the same ledger (settled,
  open, released, months, other runs), and refuses every ledger the guard refuses (shared code or a
  parity test over the guard's existing invalid-ledger cases);
- the live-lite test's run id carries the mark, is unique per process, and ignores `ARC_RUN_ID` in
  the caller's environment.
Binding tests are mutation-confirmed (the PR names the hand-made mutants for the shell checks:
cap comparison off by one, lease check skipped, `.env` sourced).

## Platform-specific tests
None beyond the ledger path, which `default_ledger_path` already handles per platform; the script
tests run on macOS (gate) and must not assume a macOS-only path.

## Out of scope
- Any `.claude/settings.json` or hook change (the user's).
- Running `scripts/live-lite` or `scripts/gate live` for real (the manager does the first run
  after merge).
- Changing D62's per-run behaviour, the guard's caps or the ledger schema.
- A cap on full `scripts/gate live` or the Q6 spike (they stay user-only).

## Alternatives considered
n/a (not a one-way door). Choices made in the spec, for the record: tag runs by run-id mark
rather than counting all ledger spend (would let unrelated live builds starve the check) or a
side log (a second source of truth); lease check plus rule rather than rule alone (it refuses
every other session at no cost).

## Spec review
`reviewer-spec` on `docs/slices/M5/04b-live-lite-agent.md` at
`4ea5d313e597ad52e779447a33ec20b0749a47f0`: 0 blockers, 3 majors, 5 minors
(https://github.com/ofeksp/reasoning-cache/pull/165#issuecomment-7155172453). All fixed in the
spec: M1 (child environment inherited, so `RUSTC_WRAPPER` etc. get the key) → A9 allowlist and the
clean-tree rule, exit 8; M2 (`HOME`/`XDG_*` give a fresh ledger and lock) → A9 pinned home, Goal
reworded as an accident guard; M3 (the Rust read-out needs a build before "nothing built") → order
split into before-build and before-send, build failure exit 1; minors 4 (lock timeout pinned), 5
(exit mapping), 6 (pre-mark spend, killed runs' open reservations), 7 (observation method, no
redaction pass), 8 (lock class, held through the post-run read-out). No Codex spec review (not a
one-way door).
