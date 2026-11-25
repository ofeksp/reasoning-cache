# Crate assessment, 2026-11

Slice tooling/04, criterion A8 (PLAN Follow-up "Crate assessment", user 2026-11-25). A report
only: nothing here is adopted. The manager schedules adoption, one crate per change.

## Method

- **Tree:** a `git worktree add --detach` copy of `origin/main` at `c2bcb16`, in a scratch
  directory, removed afterwards with its `target/`. Each variant edited only that copy's
  manifests (root `[workspace.dependencies]` plus one `x.workspace = true` per member), then the
  manifests and `Cargo.lock` were restored before the next variant.
- **New crates:** `cargo metadata` resolved the edited manifests (adds the new packages, moves
  no existing pin). The count is the `name version` pairs in the new `Cargo.lock` that are not in
  `main`'s, so direct plus transitive, all platforms. No variant removed or upgraded a package.
- **Deny:** `cargo deny check` (0.22.0, the CI pin) with the repo's `deny.toml`.
- **Build time:** `CARGO_BUILD_JOBS=6`, dev profile, `target/` deleted before every run, sources
  already fetched, 12-core Apple Silicon Mac, nothing else building on the machine. Baseline and
  variant build the same member: two runs each (four for schemars, interleaved with the
  baseline, after an outlier). The delta is variant mean minus baseline mean, except for
  schemars: there it is the difference of medians, because one of its four runs was a 17.1 s
  outlier, which a mean would let dominate (the recommendation does not rest on build time).

| Build | Baseline runs (s) |
|---|---|
| `cargo build -p arc-cli` | 52.1, 53.5 |
| `cargo build -p arc-host` | 34.7, 34.0 |
| `cargo build -p arc-llm` | 13.3, 13.3, 13.3, 13.5 |
| `cargo build -p arc-llm --tests` | 17.1, 16.8 |

## Summary

| Crate | Version, license | New crates in `Cargo.lock` | `cargo deny check` | Cold build delta | Recommendation |
|---|---|---|---|---|---|
| tracing + tracing-subscriber | 0.1.44 + 0.3.23, MIT | 4 (8 with `ansi`, `env-filter`, `json`) | ok | +0.4 s on `arc-cli` (52.8 → 53.2; within noise) | **Adopt now**, first, before the first live B build |
| proptest (dev) | 1.12.0, MIT OR Apache-2.0 | 3 (12 with default features) | ok; one more duplicate warning (`rand_core`) | +0.7 s on `arc-llm --tests` (17.0 → 17.6) | **Adopt now**, `default-features = false, features = ["std"]` |
| cargo-fuzz / libfuzzer-sys | 0.13.2 (tool) / 0.4.13, (MIT OR Apache-2.0) AND NCSA | 0 in the workspace; 1 in a separate `fuzz/` lock | workspace ok; `fuzz/` **fails licenses** (NCSA) | none for the gate; `libfuzzer-sys` alone 3.7 / 3.1 s | **Later**: after proptest, when a parser gets a fuzz-worthy bug or before M7 |
| schemars | 1.2.3, MIT | 6 | ok | +0.7 s on `arc-llm` (13.35 → 14.0 median; one 17.1 s outlier) | **Don't** |
| sysinfo | 0.40.4, MIT | 17 (macOS builds 3, Linux 1, the rest Windows-only) | ok | +0.4 s on `arc-host` (34.4 → 34.8) | **Later**, with the next arc-host slice (the 02c row's trigger), macOS-only |
| insta (dev) | 1.49.0, Apache-2.0 | 2 | ok | +1.1 s on `arc-llm --tests` (17.0 → 18.1) | **Later**: when prompt tuning starts |

All the deltas are at most a second on builds of 13–53 s; build time decides nothing here.
Licenses of every new crate are in the allow list except NCSA (libfuzzer-sys). Baseline
`cargo deny` prints 14 duplicate-version warnings (`multiple-versions = "warn"`); only proptest
adds one (`rand_core`).

## tracing (with tracing-subscriber)

**What and where.** Spans and events in the libraries, one subscriber in the binary. `tracing`
0.1.44 is already compiled into every build (via `hyper-util` under `reqwest`), so the core cost
is zero; the 4 new crates are `tracing-attributes` (the `#[instrument]` macro, on `syn` 2, which
is already in the tree), `tracing-subscriber`, `sharded-slab` and `thread_local`.

- Features: `tracing = { default-features = false, features = ["std", "attributes"] }`;
  `tracing-subscriber = { default-features = false, features = ["fmt", "std"] }` in `arc-cli`
  only. Filter with `tracing_subscriber::filter::Targets` (in `std`), not `env-filter` (which adds
  `matchers` and a regex engine at runtime). Leave `ansi` off. `json` (`tracing-serde`,
  `valuable`) only if a machine reader needs it; the measured "full" set adds 8 crates.
- Subscriber: `crates/arc-cli/src/main.rs`, off unless asked (a flag or `ARC_TRACE=<level>`),
  writing to stderr. `fmt::layer().with_span_events(FmtSpan::CLOSE)` prints each span's
  `time.busy`/`time.idle` when it closes, which is the per-phase timing the roadmap wants,
  with no timing code of our own.
- Spans:
  - `crates/arc-build/src/driver.rs`: `build_cache` (whole build) and one span per attempt in
    `run`'s `'attempt` loop (field `attempt`).
  - `crates/arc-build/src/phases.rs`: `analyze`, `isolate`, `decompose`,
    `recognize_parameters`, `plan` (§2.2.1 Phases 1–4), one span each.
  - `crates/arc-build/src/implement.rs`: `implement` (Phase 5) with field `function`, and an
    event per pass of the `for iteration in 1..=cfg.max_function_iterations` loop with
    `iteration` and the outcome (reply refused, build failed, narration, run, judge, accepted).
  - `crates/arc-build/src/root.rs`: `validate_root`, Stage 1 and each Stage 2 round.
  - `crates/arc-llm/src/client.rs`: `LlmClient::complete`, fields `role`, `model`, structured or
    not, then tokens, retries and cost recorded at the end. This sits next to the existing
    call log (`call_log.rs`); it does not replace it.
  - `crates/arc-host/src/function_build.rs` / `guest_build.rs`: candidate compile and the
    compile watchdog's wait (no new crate for `arc-host`: `tracing` is already in its tree).

**Caveats.** (1) Tries per function and the stop rule (median tries > 3, or > 30 % of functions
failing after 5) are decisions the program makes, so they belong in the build's own result
(`PipelineUsage` in `crates/arc-build/src/cost.rs`, or a per-function count on the outcome) and
in tests, not parsed back out of log lines. Tracing gives the timings and the human trail;
the counts should be data. (2) Fields carry ids, counts, durations and enums only, never model
text or prompts: untrusted text in a terminal is what `arc_llm::escape` exists for (D46 g), and
the API key must never reach a field (D50 d). `tracing-subscriber` had a terminal-escape
advisory (RUSTSEC-2025-0055) fixed in 0.3.20; 0.3.23 is past it, and keeping `ansi` off and
text out of fields avoids the class. (3) Async: spans over `.await` need `#[instrument]` or
`.instrument(span)`, not `span.enter()` held across an await.

**Cost/benefit.** Four small, widely used crates, no build-time cost, deny clean. It is the
only item here the roadmap asks for before the first live B build, and without it a slow or
looping live build shows only a total.

**Recommendation: adopt now**, as the first adoption, before the Q6 spike, together with a
per-function tries count in the build result for the stop rule.

## proptest (and cargo-fuzz)

**What and where.** Property tests (dev-dependency only) for the parsers that take untrusted
model output or files. Candidates, by risk:
- `crates/arc-llm/src/schema.rs`: `SchemaValue::parse` and the subset check (any text: no
  panic, depth and size limits hold, parse-serialise round trip keeps member order).
- `crates/arc-build/src/reply.rs`: `parse_reply` and `decode_value` (record pairs ↔ object).
- `crates/arc-llm/src/escape.rs`: escaped output never contains a control or bidi character.
- `crates/arc-llm/src/scan.rs`: the bounded JSON string scan behind the secret check.
- `crates/arc-host/src/source_gate.rs`, `parse_limits.rs`, `crates/arc-build/src/narration.rs`:
  no panic or stack overflow on arbitrary source within the size and nesting limits.
- `crates/arc-embed/src/capped.rs` and `crates/arc-host/src/rss.rs` (`parse_stat`,
  `sum_ps`): small, but pure and easy to state properties for.

**Features.** `proptest = { version = "1.12.0", default-features = false, features = ["std"] }`:
3 new crates (`proptest`, `rand_xorshift`, `unarray`). The default features (`fork`,
`timeout`, `bit-set`) add 12, including `rusty-fork`, `wait-timeout` and `borsh`; the workspace
needs none of them. It adds one `cargo deny` duplicate warning (`rand_core` 0.9 and 0.10).

**Cost/benefit.** Dev-only, nothing reaches the binary, +0.7 s on a cold test build. Case count
must be kept small in the gate (`PROPTEST_CASES`, or `ProptestConfig::with_cases`) so the test
phase stays within its budget; failures persist seeds in `proptest-regressions/`, which are
committed.

**Recommendation: adopt now**, starting with `schema.rs` and `reply.rs`.

### cargo-fuzz

- **Nightly.** `cargo fuzz` builds with `-Zsanitizer=address` and SanitizerCoverage flags, which
  need a nightly `rustc` (installed here: 1.102.0-nightly). The gate is stable-only, so fuzzing
  can never be a gate phase.
- **Shape.** `cargo fuzz init` makes `fuzz/` its own workspace (`[workspace] members = ["."]`),
  outside `members = ["crates/*"]`: the workspace lock, `cargo deny`, machete and the lints are
  unchanged. Measured with a one-target `fuzz/` crate (`libfuzzer-sys` plus `arc-llm`): its lock
  adds 1 crate (`libfuzzer-sys`; `arbitrary`, `cc`, `jobserver`, `shlex` are already in the
  tree). `cargo deny check` on it **fails licenses**: `libfuzzer-sys` is
  `(MIT OR Apache-2.0) AND NCSA` (LLVM's libFuzzer) and NCSA is not allowed. Adopting it needs a
  `[[licenses.exceptions]]` entry for that one crate, a user decision on licenses.
- **Running it.** A script (`scripts/fuzz <target> [seconds]`) running
  `cargo +nightly fuzz run <target> -- -max_total_time=<s>`, by hand or on a schedule, never
  from `gate`; corpora under `fuzz/corpus/` (gitignored except a small seed set); crashes become
  regression tests in the normal suite. CI minutes are tight, so no CI job. `cargo-fuzz` itself
  is a tool install (`cargo install cargo-fuzz`), not a lock entry.

**Recommendation: later.** Trigger: proptest is in and a parser above has a bug that proptest
missed, or before M7 (shared caches) widens who can feed input. proptest covers most of the
value at a fraction of the setup.

## schemars

**What it would replace.** The hand-built reply schemas: the builders in
`crates/arc-llm/src/schema.rs` (`SchemaValue::object`, `any_of`, `reference`, `with_defs`) and
their callers in `crates/arc-build/src/reply.rs` (`Schemas::new`, `verdict`, `decomposition`,
`value_defs`), about 100 lines of schema construction. The subset check (`JsonSchema::checked`)
would stay either way.

**Fit with Anthropic's subset.** Source: platform.claude.com
`build-with-claude/structured-outputs`, sections "JSON Schema limitations" (Supported / Not
supported), "Property ordering" and "Schema complexity limits", read 2026-11-25. I derived
schemas with schemars 1.2.3 for stand-ins of the plan reply, a recursive Phase 2 node and a
mixed struct, and compared:

| schemars 1.2.3 output | Docs / this repo |
|---|---|
| `properties` sorted by name (`calls, description, id, inputs, outputs`); `required` in field order | Docs: output follows schema property order (required first). D61 a relies on that order, and `JsonSchema::new` refuses `required` out of property order. Fixing it needs schemars' `preserve_order`, which turns on `serde_json/preserve_order` for the whole workspace and breaks D6: replay keys (`key_of` in `crates/arc-llm/src/replay.rs`) assume sorted keys, so every fixture key would change. |
| A recursive type gives `"$ref": "#"` | Docs: recursive schemas not supported. Phase 2 is unrolled to `op1..op<depth>` on purpose (`decomposition`), which a derive cannot express. |
| Data-carrying enum gives `oneOf` | Docs: `oneOf` not supported. |
| `u32` gives `"format": "uint32", "minimum": 0`; `f64` gives `"format": "double"` | Docs: numeric constraints not supported; only a listed set of string formats. |
| `$schema` and `title` at the root | Not in the repo's checker's list (refused here); the docs neither list nor forbid `$schema`. |
| `Option<T>` field: `["T","null"]` and left out of `required` | Each optional counts against the 24-optional limit and each type array against the 16-union limit; the repo makes every property required (D61 e). |
| `additionalProperties: false` only with `#[serde(deny_unknown_fields)]` | Required on every object. |
| The `value` union (`scalar` as a type array, records as `{name, value}` pairs) | Custom encoding (D61 e, B9); would need hand-written `JsonSchema` impls anyway. |

All but the ordering could be patched with schemars `Transform`s, but then the code has a
derive plus a post-processor plus the existing checker, to replace about 100 plain lines whose
output is exactly what is sent and keyed. (The docs now also list `allOf`, `default` and some
string formats as supported; `schema.rs`'s subset is stricter, which is safe.)

**Recommendation: don't.** Revisit only if reply types multiply well beyond today's six schemas
and schemars gains ordered output without `serde_json/preserve_order`.

## sysinfo

**What it would replace.** In `crates/arc-host/src/rss.rs`, the macOS path: `self_rss` (runs
`/bin/ps -o rss= -p <pid>` through `kib_from` with `SELF_RSS_TIMEOUT` = 2 s; the compile
watchdog's source, `crates/arc-host/src/watchdog.rs`) and `group_rss_bounded` (`ps -A -o
pgid=,rss=` through `stdout_of`). Linux already reads `/proc` and would not change.

**Does it remove the 2 s residual?** For `self_rss`, yes. On macOS, sysinfo reads a process's
memory with `proc_pidinfo(PROC_PIDTASKINFO)` (`pti_resident_size`, in
`src/unix/apple/macos/process.rs`), a syscall in this process: no fork, no child to hang, so no
timeout path and no unmetered 2 s. Measured in a scratch binary (release):
`refresh_processes_specifics(ProcessesToUpdate::Some(&[self]), false, ProcessRefreshKind::nothing().with_memory())`
took 16 µs (best 13 µs over 1000), against 1.7 ms for one `ps`; the two readings agreed
(5472 vs 5552 KiB, taken a moment apart). For the group sum it helps less: sysinfo exposes no
process group id, so `group_rss_bounded` would list all processes (546 processes in 6.3 ms here)
and call `rustix::process::getpgid` per pid, with the same pid-reuse race `ps` has. Note:
`System::new()` returns a `Result` in 0.40 (a new failure the watchdog must treat as a failed
measurement).

**What it pulls in.** `sysinfo = { default-features = false, features = ["system"] }`
(defaults add disks, GPU, network, users). 17 lock entries, of which: macOS builds `sysinfo`,
`objc2-core-foundation`, `objc2-io-kit` (plus `libc`, `memchr`, `bitflags`, already in the
tree); Linux builds `sysinfo` only (`libc`, `memchr` already there); the other 14 (`windows*`,
`winapi*`, `ntapi`) are Windows-only and never built. As a
`[target.'cfg(target_os = "macos")'.dependencies]` entry Linux builds nothing new. sysinfo's
`multithread` (rayon) feature is off with `default-features = false`.

**Cost/benefit.** Small build cost, deny clean, removes the residual without `unsafe` in our
code. But sysinfo is a large crate full of FFI `unsafe` used for one number. The alternative
is about 20 lines calling `proc_pidinfo` through `libc` (already in the tree) under
`#[allow(unsafe_code)]` with a `// SAFETY:` comment, which by CLAUDE.md needs a security
reviewer. `getrusage` (safe) is not a substitute: it gives peak RSS, which under-counts growth
after memory is freed and regrown, so the cap would not fail closed.

**Recommendation: later**, in the next arc-host slice (the 02c row's own trigger), as a
macOS-only dependency replacing `self_rss` first; that slice picks sysinfo or the reviewed
20-line FFI. `group_rss_bounded` can stay on `ps`: its timeout only delays the build's poll
loop, it leaves nothing unmetered for the compile watchdog.

## insta

**What and where.** Snapshot tests for long fixed texts: B's prompts
(`crates/arc-build/src/prompts.rs`, 284 lines), the CLI help (`USAGE`, `BUILD_HELP` in
`crates/arc-cli/src/args.rs`, now checked with `contains`), and request JSON
(`crates/arc-llm/src/wire/tests.rs`). `insta = { default-features = false }` (no `console`
colours): 2 new crates (`insta`, `similar`), Apache-2.0.

**Cost/benefit.** Small: +1.1 s on a cold test build (the noisiest pair: 17.4, 18.8 s), dev
only. The gain is smaller than it looks: a prompt change already changes the replay key of
every recorded request, so the replay fixtures already catch any unintended prompt edit; insta
adds a readable diff and a review step (`cargo insta review` is an optional tool;
`INSTA_UPDATE=no` or the `CI` variable keeps the gate from writing `.snap.new` files).

**Recommendation: later.** Trigger: the first prompt-tuning slice after live runs start, when
prompts change often and reviewers need to see the text diff, not a changed hash.
