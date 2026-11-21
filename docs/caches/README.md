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
| Call | What it does |
|---|---|
| `load(query) -> Result<Option<Entry>, Error>` | best match by meaning in the context, own payload layer first (D12); `Entry { description, value, score }` |
| `store(description, &value)` | writes an output of this function (its written set, D27) |
| `narrate(text)` | appends a line to the narration trace returned with the outputs (§2.2.2 IS4) |
| `call(description, &payload) -> Result<Outputs, Error>` | §2.1 `do`: finds a function by meaning, runs it with `payload` (a JSON object) as its inputs, returns its outputs |
| `Outputs::load(query)` / `get(description)` / `to_json()` | read a callee's outputs (by meaning, exactly, or all as one object) |
| `arc_guest::host::{lm, extract, convert, smart_convert, invoke_tool}` | the model- and tool-backed primitives (D26), behind the host's budget |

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
The builder feeds every `SourceError` (and a failed build's capped log) back to B verbatim and
asks for a corrected file. Limits (fuel, guest time, memory, sizes) are D29; their calibrated
defaults and the measurements behind them are in `docs/ARCHITECTURE.md`, "D29 calibration".
