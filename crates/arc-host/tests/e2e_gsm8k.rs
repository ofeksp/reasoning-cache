//! End to end (M3/05b): a hand-written GSM8K-style cache (paper §2: semantic functions plus an
//! entry point for one class of "equirational" problems) built from the three single source
//! files in `guests/gsm8k/` with `build_function` (offline, source gate on: D30, D35), compiled,
//! registered by description (D13) and run through `Executor::call` with a **reworded**
//! description and `NoPrimitives` (§2.2.2 IS3–IS4: the cache runs on extracted parameters and
//! returns its output with the narration as the explanation; T's parameter extraction is M5,
//! so the tests supply the payload).
//!
//! Numbers cross the boundary as JSON numbers. The cache functions emit an integral result as a
//! JSON **integer** (`72`, not `72.0`) and anything else as a float, so the tests compare with
//! `json!(72)` exactly: an integer and a float are different JSON values here.
//!
//! No network (the template's crates are pre-fetched by `scripts/gate`), no model, no paid call:
//! the embedder is `FakeEmbedder` and the primitives are `NoPrimitives`.

// A test binary: its helpers (outside `#[test]` functions) may unwrap and panic too.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    clippy::needless_pass_by_value
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use arc_core::{Context, ContextConfig, Outputs, Value};
use arc_embed::{Embedder, FakeEmbedder};
use arc_host::{
    CacheModule, ExecError, Executor, FunctionBuildConfig, FunctionRegistry, HostConfig,
    Invocation, InvocationStats, NarrationEntry, SourceGate, build_component,
};
use serde_json::json;

const DIM: usize = 256;

/// The registered descriptions (the spec's wording).
const ENTRY: &str =
    "compute the total picked when the afternoon amount is a fraction of the morning amount";
const MULTIPLY: &str = "multiply a quantity by a fraction";
const ADD: &str = "add two quantities";

/// What the tests ask for: a rewording of [`ENTRY`], so resolution is by meaning (D13).
const QUERY: &str = "the total amount picked when the afternoon amount is a fraction of the \
                     amount picked in the morning";

/// Payload keys, worded differently from what the entry function `load`s ("apples picked in
/// the morning", "fraction picked in the afternoon relative to the morning"), so `load` is
/// exercised by meaning, not by exact key (D12).
const MORNING_KEY: &str = "how many apples Maya picked in the morning";
const FRACTION_KEY: &str = "afternoon fraction relative to the morning amount";

/// What the entry function stores.
const TOTAL: &str = "total apples picked";

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The cargo home `build_function` copies the template's locked crates from.
fn cargo_home() -> PathBuf {
    std::env::var_os("CARGO_HOME")
        .filter(|h| !h.is_empty())
        .map_or_else(
            || Path::new(&std::env::var_os("HOME").unwrap()).join(".cargo"),
            PathBuf::from,
        )
}

/// One cache function, built through `build_function` exactly as M4's builder output will be.
struct Built {
    wasm: Vec<u8>,
    /// `None` when this process reused the run's shared build ([`shared_build`]).
    build_time: Option<Duration>,
}

/// The component of `guests/gsm8k/<file>`, built at most once per nextest run (tooling/03, B3):
/// every test process of the run shares it through [`shared_build`] under `target/e2e-gsm8k-run`.
/// The build itself is the real one, with the production `BuildOptions`.
fn build(file: &str) -> Built {
    let root = workspace_root();
    let source = std::fs::read_to_string(root.join("guests/gsm8k").join(file)).unwrap();
    let cache = root.join("target/e2e-gsm8k");
    let mut config = FunctionBuildConfig::new(&cache);
    // Shared with the `build_function` unit tests, so the template's dependencies stay warm.
    config.target_dir = root.join("target/guests-fn");
    config.work_dir = root.join("target/guests-fn-work");
    config.registry_source = cargo_home();
    let max_bytes = config.max_wasm_bytes;
    let mut build_time = None;
    let wasm = shared_build(
        &root.join("target/e2e-gsm8k-run"),
        run_id(),
        file,
        &source,
        max_bytes,
        || {
            let start = Instant::now();
            // M5/02b: the build's bytes, not a published file (the cache persists across runs
            // and publishing never replaces a component a previous run left, D60 d).
            let built = build_component(&source, &SourceGate::default(), &cache, &config)
                .unwrap_or_else(|e| panic!("building gsm8k/{file}: {e}"));
            build_time = Some(start.elapsed());
            built.bytes
        },
    );
    Built { wasm, build_time }
}

/// nextest's id of this run (one UUID in every test process of a `cargo nextest run`), or a
/// process-unique id (plain `cargo test`), so a record of an earlier run is never trusted.
fn run_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        std::env::var("NEXTEST_RUN_ID")
            .ok()
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                format!("process-{}-{nanos}", std::process::id())
            })
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// The longest record [`shared_build`] writes or reads: a run id (nextest's is a 36-character
/// UUID) and two hex digests. A longer file is corrupt and is never read past this.
const MAX_RECORD_BYTES: u64 = 1024;

/// Runs older than this lose their shared builds (their directory) to the next run.
const STALE_RUN: Duration = Duration::from_hours(24);

/// The component of `source` (named `name`) for run `run`, shared by every process of the run
/// through `dir` (tooling/03, B3). Each run has its own directory `<dir>/run-<sha256 of run>`, so
/// an overlapping run never replaces another's builds. Under the exclusive lock `<dir>/lock`, a
/// record `<name>.built` ("<run>\n<sha256 of source>\n<sha256 of component>", read at most
/// [`MAX_RECORD_BYTES`]) and the component `<name>.wasm` written by this run for exactly this
/// source are reused; anything else (no record, another source, a missing, truncated, oversized
/// or altered component, an oversized record) is never used: `build` runs and its bytes replace
/// both, each published by rename. The lock is held until the bytes are read, so no reader sees
/// a partial write. Run directories untouched for [`STALE_RUN`] are removed.
fn shared_build(
    dir: &Path,
    run: &str,
    name: &str,
    source: &str,
    max_bytes: u64,
    build: impl FnOnce() -> Vec<u8>,
) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let lock = std::fs::File::options()
        .create(true)
        .append(true)
        .open(dir.join("lock"))
        .unwrap();
    lock.lock().unwrap();
    let run_dir = dir.join(format!("run-{}", &sha256_hex(run.as_bytes())[..16]));
    std::fs::create_dir_all(&run_dir).unwrap();
    // Marks this run's directory as in use (its mtime), so the cleanup below keeps it.
    std::fs::write(run_dir.join("used"), b"").unwrap();
    remove_stale_runs(dir, &run_dir);
    let record = run_dir.join(format!("{name}.built"));
    let wasm = run_dir.join(format!("{name}.wasm"));
    let source_digest = sha256_hex(source.as_bytes());
    if let Some(bytes) = reusable(&record, &wasm, run, &source_digest, max_bytes) {
        return bytes;
    }
    let bytes = build();
    let publish = |path: &Path, contents: &[u8]| {
        let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&tmp, contents).unwrap();
        std::fs::rename(&tmp, path).unwrap();
    };
    // The record goes last: until it names this run, the component is not trusted.
    let _ = std::fs::remove_file(&record);
    publish(&wasm, &bytes);
    let line = format!("{run}\n{source_digest}\n{}", sha256_hex(&bytes));
    publish(&record, line.as_bytes());
    bytes
}

/// Removes the `run-*` directories in `dir` other than `keep` whose `used` mark is older than
/// [`STALE_RUN`] (or missing and the directory itself that old). Best effort.
fn remove_stale_runs(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_run = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("run-"));
        if !is_run || path == keep {
            continue;
        }
        let used = std::fs::metadata(path.join("used")).or_else(|_| std::fs::metadata(&path));
        let stale = used
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > STALE_RUN);
        if stale {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// The shared component, if its record (at most [`MAX_RECORD_BYTES`]) is this run's, for this
/// source, and the component is exactly what the record says (read at most `max_bytes` + 1
/// bytes).
fn reusable(
    record: &Path,
    wasm: &Path,
    run: &str,
    source_digest: &str,
    max_bytes: u64,
) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut raw = Vec::new();
    std::fs::File::open(record)
        .ok()?
        .take(MAX_RECORD_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_RECORD_BYTES {
        return None;
    }
    let text = String::from_utf8(raw).ok()?;
    let mut lines = text.lines();
    let (r, s, w) = (lines.next()?, lines.next()?, lines.next()?);
    if r != run || s != source_digest || lines.next().is_some() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(wasm)
        .ok()?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= max_bytes && sha256_hex(&bytes) == w).then_some(bytes)
}

/// One executor and one registry with the three functions, for every run of a test.
struct Gsm8k {
    exec: Executor,
    registry: Arc<FunctionRegistry>,
    embedder: Arc<dyn Embedder>,
    /// `(file, component bytes, largest core function body, build time)`.
    builds: Vec<(&'static str, usize, usize, Option<Duration>)>,
}

impl Gsm8k {
    fn new() -> Self {
        let config = HostConfig::default();
        let exec = Executor::new(&config).unwrap();
        let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let mut registry = config.function_registry(Arc::clone(&embedder)).unwrap();
        let mut builds = Vec::new();
        for (description, file) in [
            (ENTRY, "entry.rs"),
            (MULTIPLY, "multiply.rs"),
            (ADD, "add.rs"),
        ] {
            let built = build(file);
            let module = CacheModule::compile(exec.engine(), &built.wasm).unwrap();
            registry.register(description, Arc::new(module)).unwrap();
            builds.push((
                file,
                built.wasm.len(),
                largest_body(&built.wasm),
                built.build_time,
            ));
        }
        Self {
            exec,
            registry: Arc::new(registry),
            embedder,
            builds,
        }
    }

    /// A caller's context with two layers of unrelated facts.
    fn caller(&self) -> Caller {
        let mut ctx = Context::new(Arc::clone(&self.embedder), ContextConfig::default()).unwrap();
        ctx.store("the name of the orchard", json!("Hillside"))
            .unwrap();
        ctx.store("an unrelated count of pears", json!(5)).unwrap();
        let root = entries(&ctx);
        let frame = ctx
            .enter(outputs(&[("the weather today", json!("sunny"))]))
            .unwrap();
        let outer = entries(&ctx);
        Caller {
            ctx,
            frame: Some(frame),
            root,
            outer,
        }
    }

    /// Calls the cache by [`QUERY`] with `(morning, fraction)` and checks that the caller's
    /// context is unchanged afterwards (D31).
    fn solve(&self, caller: &mut Caller, morning: Value, fraction: Value) -> Invocation {
        let payload = outputs(&[
            (MORNING_KEY, morning.clone()),
            (FRACTION_KEY, fraction.clone()),
        ]);
        let result = self
            .exec
            .call(&mut caller.ctx, &self.registry, QUERY, &payload);
        caller.check();
        let inv = result.unwrap();
        assert_exercised(&inv.stats);
        assert_byte_stats(&inv, &morning, &fraction);
        inv
    }
}

/// The caller's side of the runs: a two-layer context and what each layer held before.
struct Caller {
    ctx: Context,
    frame: Option<arc_core::Frame>,
    root: Vec<(String, Value)>,
    outer: Vec<(String, Value)>,
}

impl Caller {
    /// The depth and the caller's own layer are as before.
    fn check(&self) {
        assert_eq!(self.ctx.depth(), 2, "the caller's context depth changed");
        assert_eq!(entries(&self.ctx), self.outer, "the caller's layer changed");
    }

    /// After the last run: pops the caller's layer and checks the root layer too.
    fn finish(mut self) {
        self.check();
        let frame = self.frame.take().unwrap();
        self.ctx.exit(frame).unwrap();
        assert_eq!(self.ctx.depth(), 1);
        assert_eq!(entries(&self.ctx), self.root, "the root layer changed");
        let hit = self.ctx.load("the name of the orchard").unwrap().unwrap();
        assert_eq!(hit.value, json!("Hillside"));
    }
}

fn outputs(pairs: &[(&str, Value)]) -> Outputs {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

/// The top layer's entries.
fn entries(ctx: &Context) -> Vec<(String, Value)> {
    ctx.top()
        .iter()
        .map(|(d, v)| (d.to_owned(), v.clone()))
        .collect()
}

/// Every limit the workload touches shows up in its stats: exact where the run is
/// deterministic (counts), non-zero where it varies (times, bytes). A stat stuck at zero fails.
fn assert_exercised(stats: &InvocationStats) {
    // Entry plus two callees, 3 instances, 1 memory and 2 tables each.
    assert_eq!((stats.instances, stats.memories, stats.tables), (9, 3, 6));
    assert_eq!(stats.peak_call_depth, 1);
    // The caller keeps the multiply outputs while it calls add.
    assert_eq!(stats.peak_outputs_handles, 2);
    // "the product", "the sum", "total apples picked".
    assert_eq!(stats.stored_entries, 3);
    assert_eq!(stats.narration_entries, 5);
    // The 2 entry payload keys (charged since M4/13 D2, as a `do` payload's keys are), 2
    // resolves, 4 callee payload keys, 6 loads, 2 outputs loads, 3 new stored descriptions.
    assert_eq!(stats.embed_calls, 19);
    assert_eq!(stats.primitive_calls, 0);
    assert_eq!(stats.primitive_time, Duration::ZERO);
    assert!(
        stats.total_memory_bytes >= 3 * stats.peak_memory_bytes,
        "{stats:?}"
    );
    for (what, used) in [
        ("fuel", u128::from(stats.fuel_used)),
        ("guest time", stats.guest_time.as_nanos()),
        ("host time", stats.host_time.as_nanos()),
        ("peak memory", stats.peak_memory_bytes as u128),
        ("table elements", stats.peak_table_elements as u128),
        ("returned bytes", stats.returned_bytes as u128),
        ("parsed bytes", stats.parsed_json_bytes as u128),
        ("embed bytes", stats.embed_bytes as u128),
        ("argument bytes", stats.import_arg_bytes as u128),
        ("stored bytes", stats.peak_stored_bytes as u128),
        ("narration bytes", stats.narration_bytes as u128),
    ] {
        assert!(used > 0, "{what} is 0: {stats:?}");
    }
}

/// Every text charged to the embed budgets: the two entry payload keys (M4/13 D2: the caller's
/// payload counts like a `do` payload), then, from the guest sources, the two `do`
/// descriptions, the four callee payload keys, the six context loads, the two `outputs` loads
/// and the three newly stored descriptions (19 embedder calls).
const EMBEDDED: [&str; 19] = [
    MORNING_KEY,
    FRACTION_KEY,
    "multiply a number by a fraction",
    "add the two quantities together",
    "quantity to multiply",
    "fraction to multiply by",
    "first quantity to add",
    "second quantity to add",
    "apples picked in the morning",
    "fraction picked in the afternoon relative to the morning",
    "the quantity to multiply",
    "the fraction to multiply by",
    "the first quantity to add",
    "the second quantity to add",
    "the product",
    "the sum",
    "the product",
    "the sum",
    "total apples picked",
];

/// The byte stats that follow from the inputs exactly, and tight ranges for the rest.
fn assert_byte_stats(inv: &Invocation, morning: &Value, fraction: &Value) {
    let stats = &inv.stats;
    let text = |v: &Value| v.to_string().len();
    let total = total(inv).clone();
    let afternoon = json!(total.as_i64().unwrap() - morning.as_i64().unwrap());
    // Narration: each entry's text plus the description it is labelled with (D29).
    let narrated: usize = inv
        .narration
        .iter()
        .map(|n| n.text.len() + n.function.len())
        .sum();
    assert_eq!(stats.narration_bytes, narrated);
    let embedded: usize = EMBEDDED.iter().map(|t| t.len()).sum();
    assert_eq!(stats.embed_bytes, embedded);
    assert_eq!(stats.embed_calls, EMBEDDED.len());
    // Returned JSON: the entry loads (morning, fraction), multiply loads the same two, add
    // loads (morning, afternoon), and the entry's two `outputs` loads (afternoon, total).
    // Since M4/13 (A2) each hit's matched description counts too.
    let described = MORNING_KEY.len()
        + FRACTION_KEY.len()
        + "quantity to multiply".len()
        + "fraction to multiply by".len()
        + "first quantity to add".len()
        + "second quantity to add".len()
        + "the product".len()
        + "the sum".len();
    assert_eq!(
        stats.returned_bytes,
        2 * text(morning)
            + 2 * text(fraction)
            + text(morning)
            + 2 * text(&afternoon)
            + text(&total)
            + described
    );
    // Parsed JSON: two `do` payloads (two numbers each, keys and punctuation) and three
    // stored numbers.
    let stored_values = text(&afternoon) + text(&afternoon) + text(&total);
    let payload_numbers = text(morning) + text(fraction) + text(morning) + text(&afternoon);
    let keys = "quantity to multiply".len()
        + "fraction to multiply by".len()
        + "first quantity to add".len()
        + "second quantity to add".len();
    // Each payload is `{"k1":v1,"k2":v2}`: 9 bytes of punctuation.
    assert_eq!(
        stats.parsed_json_bytes,
        stored_values + payload_numbers + keys + 2 * 9
    );
    // Peak stored bytes: at most everything stored plus both payloads, at least the largest
    // single entry.
    let stored =
        "the product".len() + "the sum".len() + "total apples picked".len() + stored_values;
    let payloads = payload_numbers + keys + 2 * 9;
    assert!(
        stats.peak_stored_bytes >= "total apples picked".len() + text(&total)
            && stats.peak_stored_bytes <= stored + payloads,
        "{stats:?}"
    );
}

fn total(inv: &Invocation) -> &Value {
    assert_eq!(
        inv.outputs.keys().collect::<Vec<_>>(),
        [TOTAL],
        "the written set is exactly the total"
    );
    &inv.outputs[TOTAL]
}

#[test]
fn solves_seed() {
    let g = Gsm8k::new();
    let mut caller = g.caller();
    let inv = g.solve(&mut caller, json!(48), json!(0.5));
    assert_eq!(total(&inv), &json!(72));
    caller.finish();
}

#[test]
fn solves_variant_numbers() {
    let g = Gsm8k::new();
    let mut caller = g.caller();
    let inv = g.solve(&mut caller, json!(30), json!(1.0 / 3.0));
    assert_eq!(total(&inv), &json!(40));
    caller.finish();
}

#[test]
fn solves_twice_as_many() {
    let g = Gsm8k::new();
    let mut caller = g.caller();
    let inv = g.solve(&mut caller, json!(7), json!(2));
    assert_eq!(total(&inv), &json!(21));
    caller.finish();
}

/// M4/14 H1 (M3-triage m4): every GSM8K function returns a JSON integer only for an exactly
/// integral value, so a result within 1e-9 of an integer stays a float. The spec's example:
/// morning 1, fraction 5e-10 gives the float 1.0000000005 (the old fixture rounded the
/// fraction, the product and the sum and returned the integer 1); and morning 10^9 gives
/// 1000000000.5. Not through `solve`: its byte-stat check assumes integer amounts.
#[test]
fn near_integer_fraction_stays_a_float() {
    let g = Gsm8k::new();
    for (morning, expected) in [
        (json!(1), 1.000_000_000_5),
        (json!(1_000_000_000), 1_000_000_000.5),
    ] {
        let mut caller = g.caller();
        let payload = outputs(&[(MORNING_KEY, morning.clone()), (FRACTION_KEY, json!(5e-10))]);
        let inv = g
            .exec
            .call(&mut caller.ctx, &g.registry, QUERY, &payload)
            .unwrap();
        caller.check();
        assert_exercised(&inv.stats);
        assert_eq!(total(&inv), &json!(expected), "morning {morning}");
        assert!(total(&inv).is_f64(), "morning {morning}");
        caller.finish();
    }
}

#[test]
fn narration_trace_shape() {
    let g = Gsm8k::new();
    let mut caller = g.caller();
    let inv = g.solve(&mut caller, json!(48), json!(0.5));
    caller.finish();
    let step = |depth, function: &str, text: &str| NarrationEntry::new(depth, function, text);
    // The entry function's steps at depth 0, each helper's step at depth 1, in call order,
    // labelled with the registered descriptions (§2.2.2 IS4).
    assert_eq!(
        inv.narration,
        [
            step(
                0,
                ENTRY,
                "Maya picks 48 apples in the morning and 0.5 times as many in the afternoon."
            ),
            step(1, MULTIPLY, "48 × 0.5 = 24"),
            step(0, ENTRY, "In the afternoon she picks 24 apples."),
            step(1, ADD, "48 + 24 = 72"),
            step(0, ENTRY, "In total she picks 72 apples."),
        ]
    );
}

#[test]
fn unrelated_query_misses() {
    let g = Gsm8k::new();
    let mut caller = g.caller();
    let payload = outputs(&[(MORNING_KEY, json!(48)), (FRACTION_KEY, json!(0.5))]);
    let result = g.exec.call(
        &mut caller.ctx,
        &g.registry,
        "translate a sentence into French",
        &payload,
    );
    assert!(matches!(result, Err(ExecError::NotFound(_))), "{result:?}");
    caller.finish();
}

/// The size of the largest core function body in `wasm` (D29 `max_function_body_bytes`).
fn largest_body(wasm: &[u8]) -> usize {
    let mut largest = 0;
    for payload in wasmparser::Parser::new(0).parse_all(wasm) {
        if let wasmparser::Payload::CodeSectionEntry(body) = payload.unwrap() {
            largest = largest.max(body.as_bytes().len());
        }
    }
    largest
}

/// A measured quantity and the default of the cap that bounds it (D29).
struct Row {
    cap: &'static str,
    measured: f64,
    default: f64,
}

/// The e2e quantities for one run, against the defaults.
fn rows(stats: &InvocationStats, config: &HostConfig) -> Vec<Row> {
    let row = |cap, measured: f64, default: f64| Row {
        cap,
        measured,
        default,
    };
    let n = |x: usize| x as f64;
    let secs = |d: Duration| d.as_secs_f64();
    vec![
        row(
            "fuel_per_invocation",
            stats.fuel_used as f64,
            config.fuel_per_invocation as f64,
        ),
        row(
            "guest_time_budget",
            secs(stats.guest_time),
            secs(config.guest_time_budget),
        ),
        row(
            "max_memory_bytes",
            n(stats.peak_memory_bytes),
            n(config.max_memory_bytes),
        ),
        row(
            "max_total_memory_bytes",
            n(stats.total_memory_bytes),
            n(config.max_total_memory_bytes),
        ),
        row(
            "max_instances",
            f64::from(stats.instances),
            f64::from(config.max_instances),
        ),
        row(
            "max_memories",
            f64::from(stats.memories),
            f64::from(config.max_memories),
        ),
        row(
            "max_tables",
            f64::from(stats.tables),
            f64::from(config.max_tables),
        ),
        row(
            "max_table_elements",
            n(stats.peak_table_elements),
            n(config.max_table_elements),
        ),
        row(
            "max_call_depth",
            n(stats.peak_call_depth),
            n(config.max_call_depth),
        ),
        row(
            "max_outputs_handles",
            n(stats.peak_outputs_handles),
            n(config.max_outputs_handles),
        ),
        row(
            "max_returned_bytes",
            n(stats.returned_bytes),
            n(config.max_returned_bytes),
        ),
        row(
            "max_parsed_json_bytes",
            n(stats.parsed_json_bytes),
            n(config.max_parsed_json_bytes),
        ),
        // A single JSON value is at most everything parsed; a single text at most every
        // argument byte.
        row(
            "max_json_bytes",
            n(stats.parsed_json_bytes),
            n(config.max_json_bytes),
        ),
        row(
            "max_text_bytes",
            n(stats.import_arg_bytes),
            n(config.max_text_bytes),
        ),
        row(
            "max_embed_calls",
            n(stats.embed_calls),
            n(config.max_embed_calls),
        ),
        row(
            "max_embed_bytes",
            n(stats.embed_bytes),
            n(config.max_embed_bytes),
        ),
        row(
            "max_import_arg_bytes",
            n(stats.import_arg_bytes),
            n(config.max_import_arg_bytes),
        ),
        row(
            "max_stored_entries",
            n(stats.stored_entries),
            n(config.max_stored_entries),
        ),
        row(
            "max_stored_bytes",
            n(stats.peak_stored_bytes),
            n(config.max_stored_bytes),
        ),
        row(
            "max_narration_entries",
            n(stats.narration_entries),
            n(config.max_narration_entries),
        ),
        row(
            "max_narration_bytes",
            n(stats.narration_bytes),
            n(config.max_narration_bytes),
        ),
        row(
            "max_primitive_calls",
            n(stats.primitive_calls),
            n(config.max_primitive_calls),
        ),
        row(
            "max_primitive_time",
            secs(stats.primitive_time),
            secs(config.max_primitive_time),
        ),
    ]
}

/// D29 calibration (M3/05b): every quantity the e2e workload uses stays at or below 1/10 of
/// its default, so a regression in the cache host, or a default lowered too far, fails here.
/// Prints the measurements (`--no-capture`) for the D29 table. The same executor and registry
/// serve all three runs.
#[test]
fn calibration_headroom() {
    let g = Gsm8k::new();
    let config = HostConfig::default();
    let mut caller = g.caller();
    let runs = [
        (json!(48), json!(0.5), json!(72)),
        (json!(30), json!(1.0 / 3.0), json!(40)),
        (json!(7), json!(2), json!(21)),
    ];
    let mut worst: Vec<Row> = Vec::new();
    for (morning, fraction, expected) in runs {
        let inv = g.solve(&mut caller, morning, fraction);
        assert_eq!(total(&inv), &expected);
        assert_eq!(inv.stats.narration_entries, inv.narration.len());
        for row in rows(&inv.stats, &config) {
            match worst.iter_mut().find(|w| w.cap == row.cap) {
                Some(w) => w.measured = w.measured.max(row.measured),
                None => worst.push(row),
            }
        }
        eprintln!("run stats: {:?}", inv.stats);
    }
    let max_wasm_bytes = FunctionBuildConfig::new(Path::new("/unused")).max_wasm_bytes;
    for (file, bytes, body, time) in &g.builds {
        worst.push(Row {
            cap: "max_component_bytes",
            measured: *bytes as f64,
            default: config.max_component_bytes as f64,
        });
        worst.push(Row {
            cap: "FunctionBuildConfig::max_wasm_bytes",
            measured: *bytes as f64,
            default: max_wasm_bytes as f64,
        });
        worst.push(Row {
            cap: "max_function_body_bytes",
            measured: *body as f64,
            default: config.max_function_body_bytes as f64,
        });
        let how = time.map_or_else(
            || "shared by an earlier test of this run".to_owned(),
            |t| format!("built in {t:?}"),
        );
        eprintln!("gsm8k/{file}: {bytes} bytes (largest function body {body}), {how}");
    }
    caller.finish();
    // Two caps not in `InvocationStats`: the components the executor keeps linked (the
    // registry's three), and JSON nesting (payloads and outputs are flat objects of numbers,
    // depth 1). `max_json_bytes` and `max_text_bytes` are checked above against a run's total
    // parsed and argument bytes, which bound any single value or text from above.
    worst.push(Row {
        cap: "max_cached_components",
        measured: g.builds.len() as f64,
        default: config.max_cached_components as f64,
    });
    worst.push(Row {
        cap: "max_json_depth",
        measured: 1.0,
        default: config.max_json_depth as f64,
    });
    let mut over = Vec::new();
    for w in &worst {
        let headroom = if w.measured > 0.0 {
            format!("{:.0}x", w.default / w.measured)
        } else {
            "unused".to_owned()
        };
        eprintln!(
            "| {} | {} | {} | {headroom} |",
            w.cap, w.measured, w.default
        );
        if w.measured > w.default / 10.0 {
            over.push(format!("{}: {} > {} / 10", w.cap, w.measured, w.default));
        }
    }
    assert!(over.is_empty(), "e2e uses more than 1/10 of: {over:#?}");
}

// --- The per-run shared build (tooling/03, B3) ----------------------------------------------

/// Counts the builds `shared_build` asks for, across processes: one line per build in `log`.
fn counting(log: &Path, bytes: &[u8]) -> Vec<u8> {
    use std::io::Write as _;
    let mut f = std::fs::File::options()
        .create(true)
        .append(true)
        .open(log)
        .unwrap();
    writeln!(f, "build {}", std::process::id()).unwrap();
    bytes.to_vec()
}

fn count(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |t| t.lines().count())
}

const SOURCES: [(&str, &str); 3] = [
    ("entry.rs", "fn entry() {}"),
    ("multiply.rs", "fn multiply() {}"),
    ("add.rs", "fn add() {}"),
];

/// Runs only as a child of `shared_build_runs_each_source_once_across_processes`: asks for the
/// three sources from `ARC_SHARE_DIR` in run `ARC_SHARE_RUN`.
#[test]
fn shared_build_child() {
    let (Some(dir), Ok(run)) = (
        std::env::var_os("ARC_SHARE_DIR"),
        std::env::var("ARC_SHARE_RUN"),
    ) else {
        return;
    };
    let dir = PathBuf::from(dir);
    for (name, source) in SOURCES {
        let got = shared_build(&dir, &run, name, source, 1 << 20, || {
            // Slow, so the other processes queue on the lock meanwhile.
            std::thread::sleep(Duration::from_millis(200));
            counting(&dir.join("log"), source.as_bytes())
        });
        assert_eq!(got, source.as_bytes(), "{name}");
    }
}

/// Four test processes of one run, each asking for the three sources: three builds in all;
/// a new run builds again.
#[test]
fn shared_build_runs_each_source_once_across_processes() {
    let dir = tempfile::tempdir().unwrap();
    let run_children = |run: &str| {
        let children: Vec<_> = (0..4)
            .map(|_| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["shared_build_child", "--exact", "--test-threads=1"])
                    .env("ARC_SHARE_DIR", dir.path())
                    .env("ARC_SHARE_RUN", run)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for mut c in children {
            assert!(c.wait().unwrap().success());
        }
    };
    run_children("run-1");
    assert_eq!(count(&dir.path().join("log")), 3, "one build per source");
    run_children("run-2");
    assert_eq!(count(&dir.path().join("log")), 6, "a new run builds again");
}

/// What is shared is used only when it is this run's, for this source, and intact; anything else
/// is rebuilt (and the rebuilt bytes are what the caller gets).
#[test]
fn shared_build_rebuilds_a_record_it_cannot_trust() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let log = d.join("log");
    let get = |run: &str, source: &str| {
        shared_build(d, run, "entry.rs", source, 64, || {
            counting(&log, source.as_bytes())
        })
    };
    assert_eq!(get("r", "one"), b"one");
    assert_eq!(get("r", "one"), b"one");
    assert_eq!(count(&log), 1, "reused within the run");

    assert_eq!(get("r", "two"), b"two");
    assert_eq!(count(&log), 2, "another source is rebuilt");

    let run_dir = d.join(format!("run-{}", &sha256_hex(b"r")[..16]));
    let wasm = run_dir.join("entry.rs.wasm");
    std::fs::write(&wasm, b"tw").unwrap(); // truncated
    assert_eq!(get("r", "two"), b"two");
    assert_eq!(count(&log), 3, "a truncated component is rebuilt");

    std::fs::write(&wasm, b"twx").unwrap(); // same length, other bytes
    assert_eq!(get("r", "two"), b"two");
    assert_eq!(count(&log), 4, "an altered component is rebuilt");

    std::fs::remove_file(&wasm).unwrap();
    assert_eq!(get("r", "two"), b"two");
    assert_eq!(count(&log), 5, "a missing component is rebuilt");

    let record = run_dir.join("entry.rs.built");
    let text = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, text.lines().take(2).collect::<Vec<_>>().join("\n")).unwrap();
    assert_eq!(get("r", "two"), b"two");
    assert_eq!(count(&log), 6, "a partial record is rebuilt");

    // A component over the size cap is never reused, even when its record matches.
    let big = "x".repeat(65);
    assert_eq!(get("r", &big), big.as_bytes());
    assert_eq!(get("r", &big), big.as_bytes());
    assert_eq!(
        count(&log),
        8,
        "a component over the size cap is never reused"
    );

    // A record that is far too long is not read (bounded) and is rebuilt.
    assert_eq!(get("r", "two"), b"two");
    let built = count(&log);
    std::fs::write(&record, "x".repeat(1 << 20)).unwrap();
    assert_eq!(get("r", "two"), b"two");
    assert_eq!(count(&log), built + 1, "an oversized record is rebuilt");

    // Another run builds for itself and does not evict this run's build (A, B, A: two builds).
    let before = count(&log);
    assert_eq!(get("other-run", "two"), b"two");
    assert_eq!(get("r", "two"), b"two");
    assert_eq!(get("other-run", "two"), b"two");
    assert_eq!(
        count(&log),
        before + 1,
        "overlapping runs keep their own builds"
    );
}

/// A run directory left by a run more than a day ago is removed; a recent one is kept.
#[test]
fn shared_build_removes_stale_runs_only() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let old = d.join("run-0000000000000000");
    let recent = d.join("run-1111111111111111");
    for r in [&old, &recent] {
        std::fs::create_dir_all(r).unwrap();
        std::fs::write(r.join("used"), b"").unwrap();
    }
    let two_days = std::time::SystemTime::now() - Duration::from_hours(48);
    std::fs::File::options()
        .write(true)
        .open(old.join("used"))
        .unwrap()
        .set_modified(two_days)
        .unwrap();
    shared_build(d, "now", "entry.rs", "src", 64, || b"src".to_vec());
    assert!(!old.exists(), "a stale run's directory is removed");
    assert!(recent.exists(), "a recent run's directory is kept");
}

/// The run id is nextest's run id when nextest runs the tests (one id for every test process of
/// a run), else unique to this process: never a constant, so a record of an earlier run is not
/// trusted.
#[test]
fn run_id_is_this_runs_id() {
    match std::env::var("NEXTEST_RUN_ID") {
        Ok(id) if !id.is_empty() => assert_eq!(run_id(), id),
        _ => assert!(
            run_id().starts_with(&format!("process-{}-", std::process::id())),
            "{}",
            run_id()
        ),
    }
}

/// The record read is bounded (from reviewer-tests round 2): a record that never ends (a FIFO
/// whose writer stays open) is given up on after `MAX_RECORD_BYTES` + 1 bytes and rebuilt,
/// instead of hanging (or, for a symlink to `/dev/zero`, eating memory).
#[test]
fn shared_build_record_read_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().to_path_buf();
    let run_dir = d.join(format!("run-{}", &sha256_hex(b"r")[..16]));
    std::fs::create_dir_all(&run_dir).unwrap();
    let record = run_dir.join("entry.rs.built");
    let made = std::process::Command::new("mkfifo")
        .arg(&record)
        .status()
        .unwrap();
    assert!(made.success());
    let writer_path = record.clone();
    // The writer: 4 KiB, then keeps the FIFO open for 30 s.
    std::thread::spawn(move || {
        use std::io::Write as _;
        let mut f = std::fs::File::options()
            .write(true)
            .open(&writer_path)
            .unwrap();
        let _ = f.write_all(&[b'x'; 4096]);
        std::thread::sleep(Duration::from_secs(30));
    });
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let got = shared_build(&d, "r", "entry.rs", "src", 64, || b"built".to_vec());
        let _ = tx.send(got);
    });
    let got = rx
        .recv_timeout(Duration::from_secs(10))
        .expect("shared_build hung reading an endless record: the read is not bounded");
    assert_eq!(got, b"built");
}

/// A run directory without a `used` mark is judged by its own age (from reviewer-tests round 2):
/// removed when older than a day.
#[test]
fn shared_build_removes_stale_run_without_mark() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let old = d.join("run-2222222222222222");
    std::fs::create_dir_all(&old).unwrap();
    let two_days = std::time::SystemTime::now() - Duration::from_hours(48);
    std::fs::File::open(&old)
        .unwrap()
        .set_modified(two_days)
        .unwrap();
    shared_build(d, "now", "entry.rs", "src", 64, || b"src".to_vec());
    assert!(
        !old.exists(),
        "an old run directory without a used mark is removed"
    );
}
