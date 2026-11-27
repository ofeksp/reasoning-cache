# Writing a cache function

A cache (paper §2) is a set of semantic functions plus an entry point for one class of
problems. Each function is **one Rust source file** that the host builds into a sandboxed
`wasm32-wasip2` component. This is the contract M4's builder (B) writes to; the worked example
is `guests/gsm8k/` (entry `entry.rs`, helpers `multiply.rs` and `add.rs`), run end to end by
`crates/arc-host/tests/e2e_gsm8k.rs`.

## The one-file contract (D30)
- B writes exactly **one file**. It becomes `src/generated.rs` of a host-owned crate template
  (`guests/template`); B never writes `Cargo.toml`, `build.rs`, other modules or a lockfile.
- The file defines `pub fn run() -> Result<(), String>`. The template exports it as the
  component's only export (D26). `Err(msg)` is a failure the caller's `do` sees as
  `callee-failed` (D31).
- Available crates: `arc_guest` (the SDK), `serde` and `serde_json`, at the template's locked
  versions. Nothing else can be added (`--offline --locked`).

## SDK calls (`arc_guest`, §2.1)
`Value` is `serde_json::Value` (re-exported as `arc_guest::Value`). B's Phase 5 prompt carries the
same signatures, checked against the SDK and the WIT by a test (D70 a,
`crates/arc-build/src/prompts/arc_guest_reference.md`).

| Call | What it does |
|---|---|
| `load(query: &str) -> Result<Option<Entry>, Error>` | best match by meaning in the context, own payload layer first (D12); `#[non_exhaustive] Entry { description: String, value: Value, score: f32 }` (read `entry.value`; a struct pattern needs `..`) |
| `store(description: &str, value: &Value) -> Result<(), Error>` | writes an output of this function (its written set, D27) |
| `narrate(text: &str) -> Result<(), Error>` | appends a line to the narration trace returned with the outputs (§2.2.2 IS4) |
| `call(description: &str, payload: &Value) -> Result<Outputs, Error>` | §2.1 `do`: finds a function by meaning, runs it with `payload` (a JSON object) as its inputs, returns its outputs |
| `Outputs::load(&self, query: &str) -> Result<Option<Loaded>, HostError>` | a callee's output by meaning; `arc_guest::host::Loaded { description: String, value: String, score: f32 }` (not at the crate root), `value` JSON text |
| `Outputs::get(&self, description: &str) -> Result<Option<String>, HostError>` | a callee's output under exactly `description`, as JSON text |
| `Outputs::to_json(&self) -> Result<String, HostError>` | all of a callee's outputs as one JSON object, as text |
| `arc_guest::host::{lm, extract, convert, smart_convert, invoke_tool}` | the model- and tool-backed primitives (D26), behind the host's budget |

Errors: the helpers (`load`, `store`, `narrate`, `call`) return `arc_guest::Error`, a
`#[non_exhaustive]` enum of `Host(HostError)` or `Json(serde_json::Error)` (a `match` on it needs a
`_` arm), and `impl From<Error> for String` lets `run`
apply `?` to them. The `Outputs` methods return a bare `HostError`, which has no `From` into
`String`: write `.map_err(arc_guest::Error::from)?`, then parse the JSON text with
`serde_json::from_str`. `HostError` is `NotFound`, `InvalidJson`, `Limit`, `CalleeFailed`,
`Unsupported` or `Llm`, each with a `String`.

Inputs are found by meaning, not by exact key: describe what a value **is**
(`"apples picked in the morning"`), and store outputs under descriptions a caller would
search for (`"total apples picked"`). Values are JSON; emit integral results as JSON integers
(the GSM8K example's `number_json`) so callers can compare them exactly.

## Source-gate allow-lists (D28, D30)
`build_function` checks the file with `SourceGate` before cargo sees it. A rejected file never
builds; each problem is a `SourceError` with a line, column and reason.
- **Collections:** `BTreeMap`/`BTreeSet`, never `HashMap`/`HashSet`. Std seeds those from
  `wasi:random`, which the sandbox denies (D28), so they would trap at run time.
- **Macros:** only the allow-listed ones (`format!`, `vec!`, `json!`, `matches!`,
  `assert!`-family, …; the full list is `SourceGate::macros()`); no macro definitions.
- **Attributes and derives:** only the allow-listed ones (`SourceGate::attributes()`,
  `SourceGate::derives()`), no inner attributes (`#![…]`, `//!`), no `#[path]`.
- **Never:** `unsafe`, `extern`, `mod x;`, `include!`/`env!`/`option_env!`, `use … as`
  aliases that hide a name, non-ASCII identifiers.
- No filesystem, network, environment, clock or randomness exists inside the sandbox: a
  component that imports them is rejected at load time (D28).

## Build, register, run
```rust,ignore
let wasm_path = arc_host::build_function(&source, &SourceGate::default(), cache_dir)?;
let module = CacheModule::compile(executor.engine(), &std::fs::read(wasm_path)?)?;
registry.register("compute the total picked when …", Arc::new(module))?;
let inv = executor.call(&mut ctx, &Arc::new(registry), "the total picked when …", &payload)?;
// inv.outputs: the entry's written set; inv.narration: the trace; inv.stats: limits used.
```
## How B delivers a function (Phase 5, D39)
B replies with one JSON object: `{"source": "<the whole file>"}` for the cache's entry (root)
function, and `{"source": "...", "test_inputs": {"<input description>": <value>, ...}}` for any
other function. The root is run with the problem's parameters (Phase 3), so it sends no
`test_inputs`. A helper's inputs are usually intermediate results, so B gives the values they take
in the seed problem's solution: exactly one entry per planned input description, no more.

The builder (`arc_build::Builder::implement`) then gates and builds the file, runs the static
narration check (D38 c: at least `1 + decision_points / branches_per_narration` `narrate` call
sites, the rule B's prompt states with the configured value, D70 b), runs the function in a
fresh context with that payload, and checks that it stored every planned output under exactly its
description and narrated at least one line itself (a callee's narration does not count). Every
`SourceError`, a failed build's capped log (without cargo's status lines, D70 d), a rejected import, narration problems, a guest `Err`,
trap or exhausted limit, and missing outputs go back to B as `{stage, message}` feedback (capped),
together with its previous file, and B writes a corrected one, at most
`max_function_iterations` times. Limits (fuel, guest time, memory, sizes) are D29; their calibrated
defaults and the measurements behind them are in `docs/ARCHITECTURE.md`, "D29 calibration".

### Reuse and the judge (D41)
Before B writes a function, the builder searches the functions already accepted in this build
(`arc_build::FunctionLibrary`) for the closest descriptions and lists up to `reuse_candidates`
(default 3) of them in B's data as `reuse_candidates`: description, inputs, outputs and source,
within `max_reuse_bytes` (a long source is cut, extra candidates are dropped and counted in
`reuse_dropped`). Instead of `"source"`, B may reply `{"reuse": "<one listed description>"}` (plus
`test_inputs` for a helper, same rules). The listed function is not rebuilt: it runs as it is with
this function's payload and must pass the same output and narration checks. Naming anything that
was not listed, or sending both `reuse` and `source`, is re-asked.

Every function that passes those checks is then judged by J against S's solution. A fail verdict's
critiques come back to B as feedback entries with stage `judge`, in the data section only, and B
tries again (a reused function that fails may be followed by a written one). The first function J
passes is registered in the library under its planned description (a reused one as an alias of the
same component), so later functions can call it and later reuse searches find it.

## Root validation and entry points (D44)
Once Phase 5 has registered the cache's root function, `arc_build::Builder::validate_root` tests it
end to end before anything can call it. **Stage 1** runs the root on the parameters from Phase 3,
with the same output and narration checks as Phase 5, and J judges the run against S's solution
and the golden label. **Stage 2** simulates an invocation `extraction_round_trips` times (default
3): the target model T reads the raw question and the parameter specs (description, format
example, valid range; never the values, the template, the transcript or the label) and replies
`{"parameters": {"<description>": <value>, ...}}` with exactly the parameter descriptions as keys;
the root runs on those values and J judges again. A wrong-keyed reply is re-asked; the first
failing round (extraction still invalid, a failed run, a fail verdict) ends validation, and there
is no fix loop back to B.

Only a passing root (`ValidatedRoot`) can be registered in `arc_build::EntryPoints`, under two
keys: the template exactly as B wrote it (`{{1}}`, `{{2}}`, …) and the original question. Both
resolve to one record: the root's description, the path and SHA-256 of the component that was
validated, the template and the parameter specs in slot order. Registration is all-or-nothing: if either key is already there, nothing changes.
