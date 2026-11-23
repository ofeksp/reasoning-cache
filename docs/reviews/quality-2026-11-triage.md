# Quality review triage, 2026-11-23

Scope: the whole repo at `c071ad46`, judged for simplicity, code reuse, design, idiomatic Rust,
test-suite quality, crate boundaries, docs drift, and the `scripts/` tooling. This was not a bug
hunt: correctness and security had already been reviewed per milestone (`M1`–`M3`).
Evidence: seven Codex passes (`quality-2026-11-codex.md`), then the manager session checked
findings against the code.
**Verified** means the claim was checked at the cited lines. **Codex** means the finding is
plausible but has not been checked yet; the slice lead checks it before acting on it.

## Overall

The code is in good shape. Crate dependencies point one way, the WIT boundary is clean, the
budget and reservation types encode their rules (move-only reservations, `ValidatedRoot`,
`Mode::Paid` carrying its guard), and the threshold rule has one owner. The cost is spread:
the same small contracts are spelled out in several places (component filenames, capped
reads, token-nesting limits, root text caps), a few internal representations make callers keep
two things in sync, and the test suites (~36k lines against ~28k of source) carry most of the
duplication and part of the gate's run time.

Codex also found five real bugs along the way. Group A lists them; fix them first.

## A. Bugs found in passing (fix first, one small `fix:` PR)

| # | Finding | Status | Where |
|---|---|---|---|
| A1 | `looks_like_json` slices `&s[i + 1..]` before it matches the char, so it **panics** when the prose around a fenced model reply contains a multibyte char (for example `’`). This is a panic on untrusted model output. | Verified | `arc-build/src/phases.rs:538` |
| A2 | The store loader checks an entry query with raw `len()`; construction uses the as-sent length (`prompts::over_cap`, D52 g). The two rules disagree on texts that contain `<` or need escaping. | Verified | `arc-build/src/store.rs:711` vs `driver.rs:513` |
| A3 | An HTTP success body is decoded with `from_utf8_lossy`, so invalid UTF-8 inside a JSON string becomes `�` and can be recorded as "verbatim". Error bodies already use strict decoding (D48). | Verified | `arc-llm/src/http.rs:205` |
| A4 | `clean-targets --also-head <sha>` without `--after-merge` silently runs the full `mode=all` cleanup; `--days` and `--gate-pr-cap-gb` are silently ignored under `--after-merge`. | Verified | `scripts/clean-targets:64-84` |
| A5 | `links_under_lock` counts any `WouldBlock`, including a brief lock held by another thread. The four-thread recovery test asserts it is 0, so the test can flake. | Verified | `arc-host/src/exec.rs:627`, `tests/dispatch.rs:1361` |

## B. Proposed refactor slices (ranked by value)

### B1. arc-build Phase 5: carry a checked candidate (high)
- `reply_problems` proves exactly one of source/reuse exists, but the unchecked `SourceReply`
  flows on, and four `unwrap_or_default()` calls depend on that earlier proof
  (`implement.rs:483, 726, 760, 782`). Return `Checked { Written(source) | Reuse(hit), inputs }`
  and use a single dispatch → judge → register path. **Verified.**
- The driver calls public `implement` per function, and each call re-runs `validate::plan`
  over the whole plan (`implement.rs:528`; `root.rs:311` runs it again). Add a private
  pre-checked path for the driver. Codex counts 34 runs for a 32-function build.
  **Verified (call sites); count from Codex.**
- Fold the root text-cap check onto `RootTexts` so the driver, root and store all use it. This
  also fixes A2 structurally.

### B2. One owner for each shared contract (high, cross-crate)
- **Component filename** `sha256(source).wasm`: the host writes it, and `arc-build` rebuilds
  or parses it in `implement.rs:769`, `store.rs`, and `driver.rs:372`. Expose
  `component_name`/`is_component_name` from `arc-host::function_build`. **Verified.**
- **Token-nesting walk and parser thread**: `source_gate.rs` and `narration.rs` each run a
  128 MiB-stack thread and the same `;`/`=>`/`,`/`<`/`|` run logic (D38 ties them to D30).
  Extract one module into `arc-host` with caller-supplied limits. **Verified (both copies).**
- **Capped read** (reject declared oversize, read `max+1`, reject growth): there are five
  variants (`function_build.rs:554`, `store.rs:798`, `replay.rs:271`,
  `gemma/load.rs:92`, `arc-cli/src/input.rs:56`). Share one `read_capped(impl Read, cap,
  declared)`. **Codex.**
- **Request byte count**: `BuildBudget::reserve` serializes the request into a `Vec` for its
  length, then `max_cost` serializes it again (`cost.rs:300, 315`; reply at `:353`). Reuse
  arc-llm's counting writer. **Verified.**
- **`TokenUsage`**: `Usage` and `UsageIteration` duplicate five token fields and their
  accessors, and pricing has two constructors. Flatten a single struct into both
  (`wire.rs:552-626`, `pricing.rs:235, 409`). **Codex.**

### B3. arc-core / arc-embed: `Layer` owns its entries in `FlatIndex<Entry>` (high)
All three passes that looked at this flagged it. `Layer` keeps `FlatIndex<()>` beside
`Vec<Entry>`, so it needs an "out of sync" internal error and a mask-based `retain`
(`layer.rs:40, 203, 241`). `DescriptionRegistry` already uses the right shape. **Verified.**
In the same slice:
- `FunctionRegistry` in arc-host forwards seven methods to `DescriptionRegistry`; replace it
  with a type alias and a `HostConfig` factory (`arc-host/src/registry.rs`). **Codex.**
- `Embedding` → `Arc<[f32]>`, so registry snapshots stop deep-copying every vector. This is
  cheap. **Codex.**
- Nested `do` clones its owned payload into the layer; add a consuming `enter`. **Codex.**

### B4. arc-llm internals (medium)
- The run latch is set by the recorder and then re-derived under a mutex on every attempt.
  Keep an `Arc<Latch>` on the client (`client.rs:234, 525, 671`).
- A failed attempt is matched twice, and a fake `Network { sent: false }` is built just to
  release. Add `TransportError::is_definitely_unbilled()` and `Reservation::release()`.
- Move the ~300-line bounded JSON scanner out of `replay.rs`. The live redactor already
  depends on it, which shows it is not replay-specific.

**Codex** for all three. A security reviewer should look at this slice because it touches
budget settlement.

### B5. arc-host (medium)
- `Executor::call` admits the payload, then `invoke_named` admits it again
  (`exec.rs:242-410`). **Codex.**
- Each invocation counter is spelled out in four places (`HostState` field, zero init,
  `InvocationStats` field, copy in `stats()`). Store `InvocationStats` in `HostState`. **Codex.**
- Guest SDK: add `From<arc_guest::Error> for String` so guests can use `?`. This touches about
  35–50 call sites in `guests/`, and the GSM8K guests each define the same `err` helper.
  **Codex.**

### B6. Test infrastructure (high for gate time and maintenance)
- **CLI e2e** (`e2e_build_cli.rs:241`): four tests each run a full guest build only to make the
  same replay fixtures, and the test writes the fixture format by hand. The passes disagreed
  on the fix. My call: generate the fixtures once **through `RecordingTransport`** (so the
  format has one owner) and check them in under arc-llm's committed-fixture convention. A
  prompt change then fails loudly until someone refreshes the fixtures, which is the point of
  replay.
- **arc-build**: the driver, root and store suites import fixtures from `implement::tests`;
  `FailOn` is defined three times; and the module name puts pure string tests in the serial
  nextest build group (`.config/nextest.toml:34, 69`). Add a crate-private `test_support`
  and narrow the nextest filter.
- **arc-host**: the dispatch fixture compiles `script` again on every run even though the
  registered module exists, which is why the workaround `script_registered` exists. Footprint
  tests compile each package twice.
- **arc-core / arc-llm**: three `FakeEmbedder` counting wrappers; duplicated `lines`/`kinds`
  JSONL readers and fixed clocks between client and budget tests; four gateway-error tests
  that should be one table.
- **arc-embed**: the checksum test proves success by asserting that the *next* stage fails;
  test `read_model_dir` directly instead.

### B7. scripts/ (medium)
- The `GATE_*`/`MERGE_PR_*`/`PRE_*` environment reset is repeated in 11 places; put it in one
  sourced function.
- `lib/check-opt-profile` has three AWK TOML parsers; rewrite it as a Rust policy test over
  `toml::Table`, since the repo already has one such test.
- `gate-linux` embeds about 70 lines of Perl and about 65 lines of Bash in single-quoted
  variables; move them into `scripts/lib/` files so they can be linted and edited without
  quote-tracing.

### B8. Docs drift (low, one docs PR)
- The CLAUDE.md Layout omits `arc-build`, says primitives live in `arc-core` (D25 puts them in
  `arc-host`), and calls ONNX the current backend (ONNX is disabled per D49; the CLI uses
  `FakeEmbedder`). The `arc-core` `lib.rs` and `Cargo.toml` descriptions have the same drift.
  **Verified (CLAUDE.md).**
- `Context::enter` says "one batch"; `Layer::from_map` batches at most 64 keys (D51).
- The WIT `limit` comment overstates what happens after the return budget is exhausted: misses
  still return `none`.
- `build_cache` and `BuilderConfig::build_attempts` docs leave out the retry on
  `ImplementError::Exhausted` (D52 h).

## C. Not taking now

- Gemma `prepare` one-text-at-a-time, and the `Context` error derive: the ONNX path is disabled
  pending Candle (D33). Fold these into that slice.
- `FakeEmbedder::add_token` multiplicity: low value.
- Replacing the lockfile walk with `cargo tree` in a test: it adds a cargo subprocess to the
  test suite, and the current check works. Revisit only if it breaks.
- Building the CLI signal runtime outside the listener thread: correct, but saves only about
  20 lines in code that works and is tested.

## Suggested order

A (bug PR) → B8 (docs PR) → B6 (test infra; makes later refactors cheaper and the gate
faster) → B1 → B2 → B3 → B5 → B4 → B7. B2 crosses crates, so it is a cross-milestone design
change and needs the owner's OK.
