# M4 integration security review (main b3d6dabd6f11c061b786bcf4887da5cf939cd9ed)

**Headline severity: minor** (0 blocker, 0 major, 2 minor, 2 nit).
Scope: the whole milestone's code at that commit, read in a detached worktree. No network calls, no API calls, `.env` not read. Nothing was built or run, so every finding below is *walked* or *cited*.

## What I checked and found sound (walked)
- **Generated-code build path** (`crates/arc-host/src/function_build.rs`, `source_gate.rs`, `guest_build.rs`, `toolchain.rs`, `parse_limits.rs`):
  - The source gate runs before anything touches the filesystem. Its token pass and AST pass both forbid `include*`/`env`/`option_env`/`asm`, `extern`, `unsafe`, macro definitions, inner attributes, `mod x;` and `#[path]`. Identifiers must be ASCII. Nesting depth and run length are capped before `syn` parses, on a thread with a large stack.
  - The template is host-owned: `build = false`, a committed lock, `--offline --locked`. `.crate` files are SHA-256-checked against the lock, and `CARGO_HOME` is recreated per build behind an ownership marker. cargo runs from `/`, and the build refuses to start if `/.cargo/config*` exists.
  - The cargo environment is cleared with `env_clear` (guest_build.rs:333), so `ANTHROPIC_API_KEY` never reaches cargo, rustc or build scripts. The toolchain is pinned with absolute paths, and the `cc` dirs are checked for owner and mode.
  - Control characters are refused in the program, its arguments and its environment values. Host paths are remapped and redacted in logs.
  - Resource limits are in place: RLIMIT_CPU and RLIMIT_FSIZE, RLIMIT_AS on Linux, an RSS watchdog and a wall-clock timeout. The `.wasm` is read through an O_NOFOLLOW handle with a capped read (4 MiB, D55). The target size is capped, there is a target dir per source, and the component is written `0600` via temp file + `renameat`.
- **Runtime** (`engine.rs`, `imports.rs`, `llm.rs`):
  - Fuel and epoch interruption are always on. Memory, instance and table limits are in place, and WASI stubs trap.
  - The `llm` primitive enforces its prompt and reply caps and a timeout. It is metered by `PrimitiveMeter` and goes only through `LlmClient::complete`.
  - Its errors are fixed strings, and its data objects escape `<`, `>` and `&`.
- **Money** (`arc-llm/src/client.rs:622-688`, `budget.rs`, `arc-build/src/phases.rs:323-326`, `cost.rs`, `driver.rs:576-620`):
  - Every B/J/T call reserves against `BuildBudget` and then against the M2 guard. A free mode with a paid transport is refused (`PaidWithoutGuard`).
  - The `Transport` trait is sealed, and `RecordingTransport::is_paid` forwards to the transport it wraps. `live_from_env` requires `ARC_BUDGET_USD`.
  - The driver builds the executor, primitives and budget itself, so callers cannot inject an unmetered one.
  - A failed or dropped call charges its estimate. The stop latch is set inside the blocking guard task. The format-retry loop reserves for each attempt.
- **Signed store** (`arc-build/src/store.rs`, `store/key.rs`):
  - The manifest is HMAC-SHA256 under a per-user 32-byte key. The key file must be `0600`, owned by this user, not a symlink, and exactly 32 bytes.
  - The MAC is verified in constant time before any parse, and the manifest read is capped.
  - Component names must equal `sha256(source).wasm`, which rules out path traversal. Digests are pinned. Every stored source is re-checked by the gate and the narration check before compiling.
  - The store dir and files are opened without following symlinks and checked for owner and mode. The sweep deletes only `<hex>.wasm` names created during this build.
- **Secrets**:
  - The key is a `SecretString`, and its header value is marked sensitive. `Debug` output is redacted.
  - The recorder refuses fixtures containing `sk-ant-`, `x-api-key` or the key itself. No headers are stored.
  - The committed `crates/arc-cli/tests/fixtures/build/*.json` were grepped for `sk-ant`, `x-api-key`, `authorization`, `Bearer`, `api_key`, `/Users/` and `/home/`: no hits. The generator uses a sentinel, not a key, and checks for machine paths.
  - The CLI escapes all untrusted text (`display_safe`). `Env`'s `Debug` prints names only.
- **LLM reply parsing** (`phases.rs:447+`, `narration.rs`, `judge.rs`):
  - Reply length is capped before parsing. Slicing happens only at offsets returned by `find` and serde. serde_json's recursion limit applies.
  - The narration call-graph walk uses a `seen` set, so it terminates. Judge input goes into a delimited data section, escaped.

## Findings

### minor-1: nothing in the code stops the first live B run on a bare host
- **Proof:** walked.
- **Where:** `crates/arc-cli/src/build.rs:214-225`, `crates/arc-host/src/function_build.rs:24-30`.
- **Problem:** PLAN M5 makes the container build environment a prerequisite for the first live B run (residual 14: no compile deadline in a child process; the swapped work-dir ancestor). But `arc build` without `--replay` and with `ARC_LIVE=1` compiles LLM-written Rust directly on the host. On macOS there is no RLIMIT_AS, only a 200 ms RSS poll.
- **Risk:** source that passes the gate can still drive rustc's const eval or memory use, up to the CPU, wall and RSS limits. So the risk is host DoS, not exfiltration. Its severity matches residual 14.
- **Fix:** before M5's first live run, either land the container slice or add a hard refusal of live builds outside it, for example an explicit `ARC_ALLOW_HOST_BUILD=1` opt-in that is checked next to `ARC_LIVE`.

### minor-2: `#[allow(..)]` takes any argument, so generated code can switch off rustc's const-eval stop
- **Proof:** walked + cited. rustc's `long_running_const_eval` lint is deny-by-default and is the only thing that stops an endless const evaluation; `#[allow]` turns it off. Not run.
- **Where:** `crates/arc-host/src/source_gate.rs:226` (`attributes: set("allow inline must_use")`, arguments not checked).
- **Attack:** B writes `#[allow(long_running_const_eval)] const X: u64 = { let mut i = 0; loop { i += 1 } };`. Each candidate build then burns 240 s CPU or 300 s wall before it is killed.
- **Bound:** `max_candidate_builds` 64 and `max_wall_time` 2 h. There is no direct API cost, but wall time and Phase 5 progress are wasted.
- **Fix:** add `-Flong_running_const_eval` (forbid, which `#[allow]` cannot override) to the function build's `CARGO_ENCODED_RUSTFLAGS` in `function_command`. Or restrict `allow` to a short list of style lints.

### nit-1: build primitive calls skip the pipeline call and byte caps
- **Proof:** walked.
- **Where:** `crates/arc-build/src/cost.rs:432` (`reserve_estimate(estimate, None)`), `cost.rs:460` (`Ticket::settle` does not call `received`).
- **Problem:** `lm`/`extract`/`smart-convert` calls during a build do not count toward `max_target_calls`, `max_prompt_bytes` or `max_response_bytes`, and they do not appear in `PipelineUsage`. This is documented (D46 f, the "not counted" doc on `reserve_estimate`). They are still bounded by the dollar cap, the M2 guard and D51's per-invocation budgets.
- **Fix:** count their request and reply bytes (and perhaps a separate `primitive_calls` counter) so the usage report shows them and the byte caps cover them.

### nit-2: residual 06b's severity is right
- **Proof:** walked.
- **Where:** `crates/arc-llm/src/budget/ledger.rs:353`.
- **Detail:** `eprintln!` panics on EPIPE (stderr is a closed pipe; Rust ignores SIGPIPE). It runs inside the guard's blocking task, whose `LatchOnUnwind` stops the run, so it fails closed. Minor is the right severity. The fix is `let _ = writeln!(std::io::stderr(), ..)`.

## Known residuals: severity check
I agree with all of them as recorded:
- 07a: post-return send, cost-capped. Calibrate the build cap (default $10/build) against the $20 of credits before the live run.
- 14: covered by the M5 prerequisite; see minor-1.
- 06b: see nit-2.
- The flaky `do_guest_time_is_shared`, and the candle checksum bound and `url` floor: not security blockers for M5.

## PLAN.md Follow-ups that must be fixed before M5 (first live B run)
- **None of the six Follow-up rows needs a fix before M5 for security or money.**
  - The "pre-push gate can be dodged" row is the only security-adjacent one, and merges stay gated by `merge-pr`'s `gate full` on the exact head.
  - The other five rows are tests, tooling or messages.
- **Outside that table, these must happen before the first live B run:**
  - Residual 14 / minor-1: container, or a hard refusal of live builds on the bare host.
  - Residual 07a: calibrate `max_build_cost` and the pipeline caps against the $20 of credits.
  - Optional and cheap: minor-2.
