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
    Invocation, InvocationStats, NarrationEntry, SourceGate, build_function_with_config,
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
    build_time: Duration,
}

fn build(file: &str) -> Built {
    let root = workspace_root();
    let source = std::fs::read_to_string(root.join("guests/gsm8k").join(file)).unwrap();
    let cache = root.join("target/e2e-gsm8k");
    let mut config = FunctionBuildConfig::new(&cache);
    // Shared with the `build_function` unit tests, so the template's dependencies stay warm.
    config.target_dir = root.join("target/guests-fn");
    config.work_dir = root.join("target/guests-fn-work");
    config.registry_source = cargo_home();
    let start = Instant::now();
    let path = build_function_with_config(&source, &SourceGate::default(), &cache, &config)
        .unwrap_or_else(|e| panic!("building gsm8k/{file}: {e}"));
    Built {
        wasm: std::fs::read(path).unwrap(),
        build_time: start.elapsed(),
    }
}

/// One executor and one registry with the three functions, for every run of a test.
struct Gsm8k {
    exec: Executor,
    registry: Arc<FunctionRegistry>,
    embedder: Arc<dyn Embedder>,
    /// `(file, component bytes, largest core function body, build time)`.
    builds: Vec<(&'static str, usize, usize, Duration)>,
}

impl Gsm8k {
    fn new() -> Self {
        let config = HostConfig::default();
        let exec = Executor::new(&config).unwrap();
        let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let mut registry = FunctionRegistry::new(Arc::clone(&embedder), &config).unwrap();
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
            .enter(&outputs(&[("the weather today", json!("sunny"))]))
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
        eprintln!("built gsm8k/{file}: {bytes} bytes (largest function body {body}) in {time:?}");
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
