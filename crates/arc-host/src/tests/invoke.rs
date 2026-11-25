//! `Executor::invoke`: load/store/narrate, the written set, limits and the failure policy
//! (§2.1; D11, D12, D27, D29, D31). Every invocation runs through [`checked`], which asserts
//! that the caller's `Context` has the same depth and the same entries in every layer
//! afterwards, on success and on failure.

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_core::{Context, ContextConfig, Outputs, Value};
use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};
use serde_json::json;
use wasmtime::Trap;

use super::{guest, lifted_run};
use crate::bindings::arc::cache::host::Host;
use crate::imports::{WitError, parse_json};
use crate::{
    CacheModule, ENTRY_FUNCTION, ExecError, Executor, FunctionRegistry, HostConfig, HostEngine,
    HostError, Invocation, NarrationEntry,
};

pub(super) const DIM: usize = 256;

pub(super) fn executor_with(config: &HostConfig) -> Executor {
    Executor::new(config).unwrap()
}

fn executor() -> Executor {
    executor_with(&HostConfig::default())
}

pub(super) fn module(exec: &Executor, package: &str) -> CacheModule {
    CacheModule::compile(exec.engine(), &guest(package)).unwrap()
}

/// An empty function registry: every `do` is `not-found`.
fn no_functions(exec: &Executor) -> Arc<FunctionRegistry> {
    Arc::new(
        exec.config()
            .function_registry(Arc::new(FakeEmbedder::new(DIM).unwrap()))
            .unwrap(),
    )
}

pub(super) fn outputs(pairs: &[(&str, Value)]) -> Outputs {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

pub(super) fn entries(ctx: &Context) -> Vec<(String, Value)> {
    ctx.top()
        .iter()
        .map(|(d, v)| (d.to_owned(), v.clone()))
        .collect()
}

/// A [`FakeEmbedder`] that counts its calls and records every text it is given, and can be
/// told to fail or panic, for host-fault paths.
#[derive(Debug)]
pub(super) struct CountingEmbedder {
    inner: FakeEmbedder,
    calls: AtomicUsize,
    texts: Mutex<Vec<String>>,
    /// [`Self::WORK`], [`Self::FAIL`] (return an error) or [`Self::PANIC`].
    mode: AtomicU8,
    /// Sleeps this long in every call (a slow embedder, D60 e), or only in calls with a text
    /// containing `slow_marker` when that is set.
    delay: Mutex<Duration>,
    slow_marker: Mutex<Option<String>>,
}

impl CountingEmbedder {
    pub(super) const WORK: u8 = 0;
    pub(super) const FAIL: u8 = 1;
    pub(super) const PANIC: u8 = 2;

    pub(super) fn new(dim: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: FakeEmbedder::new(dim).unwrap(),
            calls: AtomicUsize::new(0),
            texts: Mutex::default(),
            mode: AtomicU8::new(Self::WORK),
            delay: Mutex::default(),
            slow_marker: Mutex::default(),
        })
    }

    /// Every later call sleeps `delay` first.
    pub(super) fn set_delay(&self, delay: Duration) {
        *self.delay.lock().unwrap() = delay;
    }

    /// From now on only calls with a text containing `marker` sleep.
    pub(super) fn set_slow_marker(&self, marker: &str) {
        *self.slow_marker.lock().unwrap() = Some(marker.to_owned());
    }

    pub(super) fn set(&self, mode: u8) {
        self.mode.store(mode, Ordering::SeqCst);
    }

    pub(super) fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub(super) fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }
}

impl Embedder for CountingEmbedder {
    fn dim(&self) -> usize {
        self.inner.dim()
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let slow = match self.slow_marker.lock().unwrap().as_deref() {
            Some(marker) => texts.iter().any(|t| t.contains(marker)),
            None => true,
        };
        if slow {
            std::thread::sleep(*self.delay.lock().unwrap());
        }
        self.texts
            .lock()
            .unwrap()
            .extend(texts.iter().map(|t| (*t).to_owned()));
        match self.mode.load(Ordering::SeqCst) {
            Self::WORK => self.inner.embed(texts),
            Self::FAIL => Err(EmbedError::InvalidDimension(0)),
            _ => panic!("embedder panicked on purpose"),
        }
    }
}

/// A context with two root entries and one outer frame above the root, so an invocation runs
/// two layers deep. Returns the context, the outer frame and the root's entries.
pub(super) fn two_layer_ctx_with(
    embedder: Arc<dyn Embedder>,
) -> (Context, arc_core::Frame, Vec<(String, Value)>) {
    let mut ctx = Context::new(embedder, ContextConfig::default()).unwrap();
    ctx.store("the secret in the root layer", json!("s3cret"))
        .unwrap();
    ctx.store("an unrelated root fact", json!(1)).unwrap();
    let root = entries(&ctx);
    let frame = ctx.enter(outputs(&[("an outer fact", json!(7))])).unwrap();
    (ctx, frame, root)
}

/// Asserts `ctx` (two layers, from [`two_layer_ctx_with`]) is as before: depth, the outer
/// layer's and the root's entries, and that the root's index still finds its entries.
pub(super) fn assert_ctx_unchanged(
    mut ctx: Context,
    frame: arc_core::Frame,
    root: &[(String, Value)],
    outer: &[(String, Value)],
    what: &dyn std::fmt::Debug,
) {
    assert_eq!(ctx.depth(), 2, "depth changed ({what:?})");
    assert_eq!(entries(&ctx), outer, "outer layer changed ({what:?})");
    ctx.exit(frame)
        .expect("the outer frame is still on the stack");
    assert_eq!(ctx.depth(), 1);
    assert_eq!(entries(&ctx), root, "root layer changed ({what:?})");
    let hit = ctx
        .load("the secret in the root layer")
        .unwrap()
        .expect("root entry is still found");
    assert_eq!(hit.value, json!("s3cret"));
    assert!(hit.score > 0.99, "{}", hit.score);
}

/// Invokes `module` under `description` (or as the entry function) in a two-layer context and
/// asserts that the context's depth and every layer's entries are unchanged afterwards.
fn checked_named(
    exec: &Executor,
    module: &CacheModule,
    payload: &Outputs,
    description: Option<&str>,
) -> Result<Invocation, ExecError> {
    let (mut ctx, frame, root) = two_layer_ctx_with(Arc::new(FakeEmbedder::new(DIM).unwrap()));
    let outer = entries(&ctx);
    let result = match description {
        Some(d) => exec.invoke_named(&mut ctx, &no_functions(exec), module, payload, d),
        None => exec.invoke(&mut ctx, &no_functions(exec), module, payload),
    };
    assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
    result
}

/// Runs `f` on another thread and fails the test if it takes longer than `limit`, so a broken
/// timeout, ticker or lock turns into a red test rather than a hung job. The calling thread
/// only waits on a channel; a stuck `f` is left behind.
pub(super) fn within<T: Send + 'static>(
    limit: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    match rx.recv_timeout(limit) {
        Ok(value) => value,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("did not finish within {limit:?}")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            panic!("the worker panicked (its message is above)")
        }
    }
}

fn checked(
    exec: &Executor,
    module: &CacheModule,
    payload: &Outputs,
) -> Result<Invocation, ExecError> {
    checked_named(exec, module, payload, None)
}

fn checked_err(exec: &Executor, module: &CacheModule) -> ExecError {
    match checked(exec, module, &Outputs::new()) {
        Ok(inv) => panic!("expected an error, got {inv:?}"),
        Err(e) => e,
    }
}

fn narration(texts: &[&str]) -> Vec<NarrationEntry> {
    texts
        .iter()
        .map(|t| NarrationEntry {
            depth: 0,
            function: ENTRY_FUNCTION.to_owned(),
            text: (*t).to_owned(),
        })
        .collect()
}

fn texts(inv: &Invocation) -> Vec<&str> {
    inv.narration.iter().map(|n| n.text.as_str()).collect()
}

#[test]
fn invoke_echo() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "echo"), &Outputs::new()).unwrap();
    assert_eq!(ENTRY_FUNCTION, "<entry>");
    assert_eq!(inv.narration, narration(&["echo"]));
    assert!(inv.outputs.is_empty(), "{:?}", inv.outputs);
}

#[test]
fn invoke_named_records_the_description() {
    let exec = executor();
    let inv = checked_named(
        &exec,
        &module(&exec, "echo"),
        &Outputs::new(),
        Some("repeat the word echo"),
    )
    .unwrap();
    assert_eq!(
        inv.narration,
        [NarrationEntry {
            depth: 0,
            function: "repeat the word echo".to_owned(),
            text: "echo".to_owned(),
        }]
    );
}

#[test]
fn invoke_sum_returns_only_the_written_set() {
    let exec = executor();
    let payload = outputs(&[
        ("the first number", json!(2)),
        ("the second number", json!(3)),
    ]);
    let inv = checked(&exec, &module(&exec, "sum"), &payload).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[("the sum of the numbers", json!(5))])
    );
    assert_eq!(inv.narration, narration(&["added the two numbers: 5"]));
}

#[test]
fn invoke_overwrite_input_is_an_output() {
    let exec = executor();
    let payload = outputs(&[("the counter", json!(41)), ("an untouched input", json!(0))]);
    let inv = checked(&exec, &module(&exec, "overwrite-input"), &payload).unwrap();
    assert_eq!(inv.outputs, outputs(&[("the counter", json!(42))]));
}

#[test]
fn invoke_load_below_reads_lower_layers_and_its_stores_are_popped() {
    let exec = executor();
    // `checked` asserts the stores are gone from every layer of `ctx` afterwards.
    let inv = checked(&exec, &module(&exec, "load-below"), &Outputs::new()).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the copied secret", json!("s3cret")),
            ("a scratch note", json!("scratch")),
        ])
    );
}

#[test]
fn invoke_spin_runs_out_of_fuel() {
    let mut config = HostConfig::default();
    config.fuel_per_invocation = 20_000_000;
    let exec = executor_with(&config);
    assert_eq!(
        checked_err(&exec, &module(&exec, "spin")),
        ExecError::OutOfFuel
    );
}

/// Fuel high enough that the guest-time budget must fire first, yet finite, so a broken budget
/// ends as `OutOfFuel` (a red test) instead of a hang.
const BACKSTOP_FUEL: u64 = 200_000_000_000;

#[test]
fn invoke_spin_with_high_fuel_times_out() {
    let mut config = HostConfig::default();
    config.fuel_per_invocation = BACKSTOP_FUEL;
    config.guest_time_budget = Duration::from_millis(200);
    let exec = executor_with(&config);
    let spin = module(&exec, "spin");
    let (result, took) = within(Duration::from_secs(60), move || {
        let started = Instant::now();
        (checked_err(&exec, &spin), started.elapsed())
    });
    assert_eq!(result, ExecError::Timeout);
    assert!(took >= Duration::from_millis(200), "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[test]
fn invoke_grow_hits_the_memory_limit() {
    let exec = executor();
    assert!(matches!(
        checked_err(&exec, &module(&exec, "grow")),
        ExecError::ResourceLimit(_)
    ));
}

#[test]
fn invoke_memory_limit_ignores_the_declared_maximum() {
    // The module declares a 4 GiB maximum (65536 pages) and compiles: only `StoreLimits`
    // stops it. Growing to 2 pages works under a 2-page limit, a third page traps.
    let wasm = wat::parse_str(
        r#"(component
            (core module $m
                (memory (export "mem") 1 65536)
                (func (export "run") (result i32)
                    (drop (memory.grow (i32.const 1)))
                    (drop (memory.grow (i32.const 1)))
                    unreachable))
            (core instance $i (instantiate $m))
            (alias core export $i "mem" (core memory $mem))
            (func (export "run") (result (result (error string)))
                (canon lift (core func $i "run") (memory $mem))))"#,
    )
    .unwrap();
    let mut config = HostConfig::default();
    config.max_memory_bytes = 2 * 65536;
    let exec = executor_with(&config);
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert!(matches!(
        checked_err(&exec, &module),
        ExecError::ResourceLimit(_)
    ));
    // Control: with room for three pages the same module reaches its `unreachable`.
    config.max_memory_bytes = 3 * 65536;
    let exec = executor_with(&config);
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert_eq!(
        checked_err(&exec, &module),
        ExecError::Trap(Trap::UnreachableCodeReached.to_string())
    );
}

#[test]
fn invoke_panic_traps() {
    let exec = executor();
    assert!(matches!(
        checked_err(&exec, &module(&exec, "panic")),
        ExecError::Trap(_)
    ));
}

#[test]
fn invoke_unreachable_traps() {
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &super::good_run_wat()).unwrap();
    assert_eq!(
        checked_err(&exec, &module),
        ExecError::Trap(Trap::UnreachableCodeReached.to_string())
    );
}

#[test]
fn invoke_env_read_traps_in_the_wasi_stub() {
    let exec = executor();
    match checked_err(&exec, &module(&exec, "env-read")) {
        ExecError::Trap(msg) => assert!(msg.contains("wasi:cli/environment@0.2."), "{msg}"),
        e => panic!("expected Trap, got {e:?}"),
    }
}

#[test]
fn instant_guest_is_rejected_before_it_can_run() {
    // Deviation from the spec (which expected a trap): with the pinned toolchain, std's
    // `Instant::now()` also links `wasi:clocks/wall-clock`, so `compile` already refuses the
    // component (D28) and the clock is unreachable at an earlier stage.
    let exec = executor();
    match CacheModule::compile(exec.engine(), &guest("instant")) {
        Err(HostError::ForbiddenImport { name }) => {
            assert_eq!(name, "wasi:clocks/wall-clock@0.2.12");
        }
        other => panic!("expected ForbiddenImport, got {other:?}"),
    }
}

#[test]
fn invoke_monotonic_clock_traps_in_the_wasi_stub() {
    // What `Instant::now()` would reach if std linked only the monotonic clock: a component
    // calling the allow-listed `wasi:clocks/monotonic-clock#now` traps in its stub (D28).
    let wasm = wat::parse_str(
        r#"(component
            (import "wasi:clocks/monotonic-clock@0.2.3"
                (instance $clock (export "now" (func (result u64)))))
            (alias export $clock "now" (func $now))
            (core func $now_lowered (canon lower (func $now)))
            (core module $m
                (import "clock" "now" (func $now (result i64)))
                (memory (export "mem") 1)
                (func (export "run") (result i32) (drop (call $now)) (i32.const 0)))
            (core instance $clock_core (export "now" (func $now_lowered)))
            (core instance $i (instantiate $m (with "clock" (instance $clock_core))))
            (alias core export $i "mem" (core memory $mem))
            (func (export "run") (result (result (error string)))
                (canon lift (core func $i "run") (memory $mem))))"#,
    )
    .unwrap();
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert_eq!(
        checked_err(&exec, &module),
        ExecError::Trap(
            "called the trapped WASI stub wasi:clocks/monotonic-clock@0.2.3#now".to_owned()
        )
    );
}

#[test]
fn invoke_guest_err_is_guest_and_truncated() {
    let exec = executor();
    match checked_err(&exec, &module(&exec, "guest-err")) {
        ExecError::Guest(msg) => {
            // The guest sends 2-byte characters; the cut lands on a char boundary.
            let head: String = msg.chars().take(20).collect();
            assert!(msg.starts_with("guest failure: éé"), "{head}");
            assert!(msg.len() <= 64 * 1024, "{}", msg.len());
            assert!(msg.len() >= 64 * 1024 - 1, "{}", msg.len());
        }
        e => panic!("expected Guest, got {e:?}"),
    }
}

#[test]
fn truncate_text_cuts_on_a_char_boundary() {
    use crate::imports::truncate_text;
    assert_eq!(truncate_text("é".repeat(10), 5), "éé");
    assert_eq!(truncate_text("é".repeat(10), 4), "éé");
    assert_eq!(truncate_text("abc".to_owned(), 3), "abc");
    assert_eq!(truncate_text("€".to_owned(), 2), "");
}

#[test]
fn slow_host_imports_do_not_time_the_guest_out() {
    // `sum` calls `load` twice, then `store` and `narrate`: four imports, each sleeping
    // 300 ms on the host side, against a 150 ms guest budget. Counting any one of them as
    // guest time would time the guest out.
    let mut config = HostConfig::default();
    config.guest_time_budget = Duration::from_millis(150);
    let mut exec = executor_with(&config);
    exec.hooks.host_delay = Duration::from_millis(300);
    let payload = outputs(&[
        ("the first number", json!(2)),
        ("the second number", json!(3)),
    ]);
    let started = Instant::now();
    let inv = checked(&exec, &module(&exec, "sum"), &payload).unwrap();
    assert!(started.elapsed() >= Duration::from_millis(1200));
    assert_eq!(
        inv.outputs,
        outputs(&[("the sum of the numbers", json!(5))])
    );
}

#[test]
fn guest_time_after_a_slow_host_import_still_counts() {
    let mut config = HostConfig::default();
    config.fuel_per_invocation = BACKSTOP_FUEL;
    config.guest_time_budget = Duration::from_millis(150);
    let mut exec = executor_with(&config);
    exec.hooks.host_delay = Duration::from_millis(500);
    let spin = module(&exec, "spin");
    let (result, took) = within(Duration::from_secs(60), move || {
        let started = Instant::now();
        (checked_err(&exec, &spin), started.elapsed())
    });
    // The 500 ms inside `narrate` did not count, the spinning after it did.
    assert_eq!(result, ExecError::Timeout);
    assert!(took >= Duration::from_millis(650), "{took:?}");
    assert!(took < Duration::from_secs(10), "{took:?}");
}

#[test]
fn guest_time_subtracts_host_time_exactly_once() {
    // 200 ms inside an import, then 100 ms outside: guest time is about 100 ms. Counting host
    // time gives ~300 ms, subtracting it twice gives 0.
    let mut state = crate::imports::test_state(&HostConfig::default());
    state.hooks.host_delay = Duration::from_millis(200);
    let started = Instant::now();
    state.narrate("x".into()).unwrap().unwrap();
    let outside = Instant::now();
    while outside.elapsed() < Duration::from_millis(100) {
        std::hint::spin_loop();
    }
    let guest = state.guest_time();
    assert!(started.elapsed() >= Duration::from_millis(300));
    assert!(guest >= Duration::from_millis(100), "{guest:?}");
    assert!(guest < Duration::from_millis(180), "{guest:?}");
}

#[test]
fn load_query_and_store_description_obey_the_text_limit() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 100;
    let mut state = crate::imports::test_state(&config);
    let long = "q".repeat(101);
    assert!(matches!(
        state.load(long.clone()).unwrap(),
        Err(WitError::Limit(_))
    ));
    assert!(matches!(
        state.store(long.clone(), "1".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
    assert_eq!(state.written_descriptions(), Vec::<String>::new());
    assert!(state.ctx.top().is_empty(), "nothing was stored");
    // At the limit both work.
    let exact = "q".repeat(100);
    state.load(exact.clone()).unwrap().unwrap();
    state.store(exact.clone(), "1".into()).unwrap().unwrap();
    assert_eq!(state.written_descriptions(), [exact]);
}

#[test]
fn invoke_bad_json_returns_invalid_json_to_the_guest() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "bad-json"), &Outputs::new()).unwrap();
    let [text] = texts(&inv)[..] else {
        panic!("{inv:?}")
    };
    assert!(text.starts_with("invalid-json: "), "{text}");
    assert!(
        !text.contains("bad_json_marker"),
        "message quotes the payload: {text}"
    );
    assert!(inv.outputs.is_empty());
}

#[test]
fn invoke_deep_and_big_json_return_limit_to_the_guest() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "deep-json"), &Outputs::new()).unwrap();
    assert_eq!(texts(&inv), ["deep: limit", "big: limit"]);
    assert_eq!(inv.outputs, outputs(&[("still running", json!(true))]));
}

#[test]
fn json_limits_are_exact() {
    let config = HostConfig::default();
    let nested = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(parse_json(&nested(64), &config).is_ok());
    assert!(matches!(
        parse_json(&nested(65), &config),
        Err(WitError::Limit(_))
    ));
    let objects = format!("{}1{}", r#"{"a":"#.repeat(65), "}".repeat(65));
    assert!(matches!(
        parse_json(&objects, &config),
        Err(WitError::Limit(_))
    ));
    // Brackets inside strings (and escaped quotes) do not count as nesting.
    let in_string = format!(r#"["\"{}"]"#, "[".repeat(100));
    assert_eq!(
        parse_json(&in_string, &config).unwrap(),
        json!([format!("\"{}", "[".repeat(100))])
    );

    let mut small = HostConfig::default();
    small.max_json_bytes = 10;
    assert!(parse_json(r#""12345678""#, &small).is_ok());
    assert!(matches!(
        parse_json(r#""123456789""#, &small),
        Err(WitError::Limit(_))
    ));

    // At the largest allowed depth, serde_json's own limit has not kicked in yet.
    let mut deepest = HostConfig::default();
    deepest.max_json_depth = crate::MAX_JSON_DEPTH_LIMIT;
    assert!(parse_json(&nested(127), &deepest).is_ok());
    assert!(matches!(
        parse_json(&nested(128), &deepest),
        Err(WitError::Limit(_))
    ));

    match parse_json(r#"{"json_marker_aa": tru"#, &config) {
        Err(WitError::InvalidJson(msg)) => assert!(!msg.contains("json_marker"), "{msg}"),
        other => panic!("expected InvalidJson, got {other:?}"),
    }
}

#[test]
fn invoke_narrate_flood_is_bounded_by_entries() {
    let exec = executor();
    let inv = checked(&exec, &module(&exec, "narrate-flood"), &Outputs::new()).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the long line result", json!("limit")),
            ("the number of accepted lines", json!(4096)),
            ("the refusal", json!("limit")),
        ])
    );
    assert_eq!(inv.narration.len(), 4096);
    assert_eq!(inv.narration[4095].text, "line 4095");
}

#[test]
fn invoke_narrate_flood_is_bounded_by_bytes() {
    let mut config = HostConfig::default();
    config.max_narration_bytes = 200;
    config.max_text_bytes = 1000;
    let exec = executor_with(&config);
    let inv = checked(&exec, &module(&exec, "narrate-flood"), &Outputs::new()).unwrap();
    // Each entry counts its text plus the 7-byte "<entry>" function description: "line 0" …
    // "line 9" are 13 bytes (130), "line 10" … "line 14" 14 bytes (200, exactly the limit);
    // "line 15" would make 214.
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the long line result", json!("limit")),
            ("the number of accepted lines", json!(15)),
            ("the refusal", json!("limit")),
        ])
    );
    let bytes: usize = inv
        .narration
        .iter()
        .map(|n| n.text.len() + n.function.len())
        .sum();
    assert_eq!(bytes, 200);
}

#[test]
fn narration_counts_the_function_description() {
    // A 50-byte description and 1-byte lines under a 200-byte budget: 3 entries (153 bytes)
    // fit, a 4th (204) does not.
    let mut config = HostConfig::default();
    config.max_narration_bytes = 200;
    let mut state = crate::imports::test_state_named(&config, &"d".repeat(50));
    for _ in 0..3 {
        state.narrate("x".into()).unwrap().unwrap();
    }
    assert!(matches!(
        state.narrate("x".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
}

#[test]
fn invoke_named_rejects_a_description_over_the_text_limit() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 100;
    let exec = executor_with(&config);
    let echo = module(&exec, "echo");
    checked_named(&exec, &echo, &Outputs::new(), Some(&"d".repeat(100))).unwrap();
    assert_eq!(
        checked_named(&exec, &echo, &Outputs::new(), Some(&"d".repeat(101))).unwrap_err(),
        ExecError::DescriptionTooLong { len: 101, max: 100 }
    );
}

#[test]
fn unsupported_primitives_return_unsupported() {
    let exec = executor();
    for (name, result) in crate::imports::unsupported_results(&exec) {
        match result {
            WitError::Unsupported(msg) => {
                assert_eq!(msg, format!("{name} not available in this host"));
            }
            e => panic!("{name}: expected unsupported, got {e:?}"),
        }
    }
}

#[test]
fn wasi_instance_with_a_module_export_is_an_error_not_a_panic() {
    // `compile` checks import names, not instance contents (D28), so an allowed WASI name
    // may declare a core module; linking it must fail cleanly.
    let wasm = lifted_run(
        "(result (result (error string)))",
        "(result i32)",
        r#"(import "wasi:cli/environment@0.2.0" (instance (export "m" (core module))))"#,
    );
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert!(matches!(
        checked_err(&exec, &module),
        ExecError::Instantiate(_)
    ));
}

#[test]
fn host_import_with_the_wrong_type_fails_to_instantiate() {
    let wasm = lifted_run(
        "(result (result (error string)))",
        "(result i32)",
        r#"(import "arc:cache/host@0.1.0" (instance (export "load" (func (param "q" u32)))))"#,
    );
    let exec = executor();
    let module = CacheModule::compile(exec.engine(), &wasm).unwrap();
    assert!(matches!(
        checked_err(&exec, &module),
        ExecError::Instantiate(_)
    ));
}

#[test]
fn module_from_another_engine_is_rejected() {
    let exec = executor();
    let other = HostEngine::new(&HostConfig::default()).unwrap();
    let module = CacheModule::compile(&other, &guest("echo")).unwrap();
    assert_eq!(checked_err(&exec, &module), ExecError::WrongEngine);
}

#[test]
fn dropping_the_executor_stops_the_ticker() {
    let exec = executor();
    let alive = exec.ticker_alive();
    assert!(alive.upgrade().is_some(), "ticker should be running");
    within(Duration::from_secs(30), move || drop(exec));
    assert!(
        alive.upgrade().is_none(),
        "ticker thread outlived the executor"
    );
}

#[test]
fn config_defaults_are_the_d29_values() {
    let c = HostConfig::default();
    assert_eq!(c.fuel_per_invocation, 100_000_000);
    assert_eq!(c.epoch_tick, Duration::from_millis(10));
    assert_eq!(c.guest_time_budget, Duration::from_secs(5));
    assert_eq!(c.max_memory_bytes, 64 * 1024 * 1024);
    assert_eq!(c.max_instances, 384);
    assert_eq!(c.max_tables, 256);
    assert_eq!(c.max_json_bytes, 1024 * 1024);
    assert_eq!(c.max_json_depth, 64);
    assert_eq!(c.max_text_bytes, 64 * 1024);
    assert_eq!(c.max_narration_entries, 4096);
    assert_eq!(c.max_narration_bytes, 1024 * 1024);
    assert_eq!(c.max_memories, 128);
    assert_eq!(c.max_total_memory_bytes, 256 * 1024 * 1024);
    assert_eq!(c.max_call_depth, 16);
    assert_eq!(c.max_outputs_handles, 1024);
    assert_eq!(c.max_returned_bytes, 64 * 1024 * 1024);
    assert!((c.do_min_score - 0.5).abs() < f32::EPSILON);
    assert_eq!(c.max_embed_calls, 4096);
    assert_eq!(c.max_parsed_json_bytes, 32 * 1024 * 1024);
    assert_eq!(c.max_import_arg_bytes, 64 * 1024 * 1024);
    assert_eq!(c.max_stored_entries, 1024);
    assert_eq!(c.max_stored_bytes, 4 * 1024 * 1024);
    c.validate().unwrap();
}

#[test]
fn config_validate_rejects_a_tick_longer_than_the_budget() {
    let mut config = HostConfig::default();
    config.epoch_tick = config.guest_time_budget;
    config.validate().unwrap();
    config.epoch_tick += Duration::from_millis(1);
    assert!(matches!(
        config.validate(),
        Err(HostError::InvalidConfig {
            field: "epoch_tick",
            ..
        })
    ));
}

#[test]
fn config_validate_rejects_zeros() {
    type Zero = fn(&mut HostConfig);
    let cases: [(&str, Zero); 25] = [
        ("max_returned_bytes", |c| c.max_returned_bytes = 0),
        ("max_cached_components", |c| c.max_cached_components = 0),
        ("max_import_arg_bytes", |c| c.max_import_arg_bytes = 0),
        ("max_embed_bytes", |c| c.max_embed_bytes = 0),
        ("max_total_memory_bytes", |c| c.max_total_memory_bytes = 0),
        ("max_call_depth", |c| c.max_call_depth = 0),
        ("max_outputs_handles", |c| c.max_outputs_handles = 0),
        ("max_memories", |c| c.max_memories = 0),
        ("max_embed_calls", |c| c.max_embed_calls = 0),
        ("max_parsed_json_bytes", |c| c.max_parsed_json_bytes = 0),
        ("max_stored_entries", |c| c.max_stored_entries = 0),
        ("max_stored_bytes", |c| c.max_stored_bytes = 0),
        ("max_component_bytes", |c| c.max_component_bytes = 0),
        ("fuel_per_invocation", |c| c.fuel_per_invocation = 0),
        ("epoch_tick", |c| c.epoch_tick = Duration::ZERO),
        ("guest_time_budget", |c| {
            c.guest_time_budget = Duration::ZERO;
        }),
        ("max_memory_bytes", |c| c.max_memory_bytes = 0),
        ("max_instances", |c| c.max_instances = 0),
        ("max_tables", |c| c.max_tables = 0),
        ("max_table_elements", |c| c.max_table_elements = 0),
        ("max_json_bytes", |c| c.max_json_bytes = 0),
        ("max_json_depth", |c| c.max_json_depth = 0),
        ("max_text_bytes", |c| c.max_text_bytes = 0),
        ("max_narration_entries", |c| c.max_narration_entries = 0),
        ("max_narration_bytes", |c| c.max_narration_bytes = 0),
    ];
    for (name, zero) in cases {
        let mut config = HostConfig::default();
        zero(&mut config);
        match config.validate() {
            Err(HostError::InvalidConfig { field, .. }) => assert_eq!(field, name),
            other => panic!("{name}: expected InvalidConfig, got {other:?}"),
        }
        assert!(Executor::new(&config).is_err(), "{name}");
    }
    let mut config = HostConfig::default();
    config.max_json_depth = 128;
    assert!(matches!(
        config.validate(),
        Err(HostError::InvalidConfig {
            field: "max_json_depth",
            ..
        })
    ));
}

/// Runs `host-flood` in `mode` with the default limits; must finish quickly.
fn flood(mode: &str) -> Invocation {
    flood_with(mode, &HostConfig::default())
}

/// As [`flood`], with `config`.
fn flood_with(mode: &str, config: &HostConfig) -> Invocation {
    let exec = executor_with(config);
    let flood = module(&exec, "host-flood");
    let payload = outputs(&[("the flood mode", json!(mode))]);
    let inv = within(Duration::from_secs(60), move || {
        checked(&exec, &flood, &payload).unwrap()
    });
    // The host work a guest causes by exhausting a cap (D29 calibration, M3/05b).
    eprintln!("calibration flood {mode}: {:?}", inv.stats);
    inv
}

#[test]
fn load_loop_stops_at_the_embed_call_cap() {
    // The entry payload's key (charged since M4/13, D51) and the guest's own
    // `load("the flood mode")` are the first two of 4096 embedder calls.
    assert_eq!(texts(&flood("load")), ["load: 4094 then limit"]);
}

#[test]
fn overwrite_loop_stops_at_the_parsed_json_cap() {
    // 32 overwrites of a 1 MiB value hand exactly 32 MiB to the parser; the 33rd is refused.
    // At the defaults the parse cap binds before `max_import_arg_bytes` (twice as large, D29),
    // so no other cap is raised.
    let config = HostConfig::default();
    assert_eq!(config.max_parsed_json_bytes, 32 * 1024 * 1024);
    assert_eq!(
        config.max_import_arg_bytes,
        2 * config.max_parsed_json_bytes
    );
    let inv = flood_with("parse", &config);
    assert_eq!(texts(&inv), ["parse: 32 then limit"]);
    assert_eq!(inv.outputs.len(), 1);
    assert_eq!(inv.stats.parsed_json_bytes, config.max_parsed_json_bytes);
}

#[test]
fn store_loop_stops_at_the_stored_entries_cap() {
    let inv = flood("entries");
    assert_eq!(texts(&inv), ["entries: 1024 then limit"]);
    assert_eq!(inv.outputs.len(), 1024);
}

#[test]
fn store_loop_stops_at_the_stored_bytes_cap_and_overwrites_count_once() {
    // Eight overwrites of "big" (1 MiB each) are all accepted: the old size is replaced. Then
    // "d0" and "d1" fit (about 3 MiB in total) and "d2" would pass 4 MiB.
    let inv = flood("bytes");
    assert_eq!(
        texts(&inv),
        ["overwrite: 8 then other", "distinct: 2 then limit"]
    );
    let mut keys: Vec<&str> = inv.outputs.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["big", "d0", "d1"]);
}

#[test]
fn stored_bytes_and_entries_are_tracked_per_description() {
    let mut config = HostConfig::default();
    config.max_stored_bytes = 20;
    config.max_stored_entries = 2;
    let mut state = crate::imports::test_state(&config);
    // "a" + "123456789" = 10 bytes; overwriting it with a same-size value keeps 10.
    for _ in 0..5 {
        state
            .store("a".into(), "123456789".into())
            .unwrap()
            .unwrap();
    }
    // "b" + 9 bytes = 20 in total: fits exactly. A third description is over the entry cap.
    state
        .store("b".into(), "123456789".into())
        .unwrap()
        .unwrap();
    assert!(matches!(
        state.store("c".into(), "1".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
    // Growing "b" by one byte passes 20; shrinking "a" makes room for it.
    assert!(matches!(
        state.store("b".into(), "1234567890".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
    state.store("a".into(), "1".into()).unwrap().unwrap();
    state
        .store("b".into(), "1234567890".into())
        .unwrap()
        .unwrap();
    assert_eq!(state.ctx.top().get_exact("b"), Some(&json!(1_234_567_890)));
}

/// A component whose main module has one memory and whose `run` calls `$body` and returns
/// `Ok`, with `main_extra` inside the main core module and `outer` items in the component.
fn component_with(main_extra: &str, outer: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(component
            {outer}
            (core module $m
                (memory (export "mem") 1)
                {main_extra}
                (func (export "run") (result i32) (call $body) (i32.const 0)))
            (core instance $i (instantiate $m))
            (alias core export $i "mem" (core memory $mem))
            (func (export "run") (result (result (error string)))
                (canon lift (core func $i "run") (memory $mem))))"#
    ))
    .unwrap()
}

/// Invokes `wasm` under `config`.
fn invoke_wat(config: &HostConfig, wasm: &[u8]) -> Result<Invocation, ExecError> {
    let exec = executor_with(config);
    let module = CacheModule::compile(exec.engine(), wasm).unwrap();
    checked(&exec, &module, &Outputs::new())
}

const NO_BODY: &str = "(func $body)";

#[test]
fn memory_count_is_limited() {
    let three = component_with(
        NO_BODY,
        r#"(core module $other (memory (export "m") 1))
           (core instance $o (instantiate $other))
           (core instance $p (instantiate $other))"#,
    );
    // `validate` needs `max_memories >= GUEST_MEMORIES * (max_call_depth + 1)`.
    let mut config = HostConfig::default();
    config.max_call_depth = 1;
    config.max_memories = 2;
    assert!(matches!(
        invoke_wat(&config, &three),
        Err(ExecError::Instantiate(_))
    ));
    config.max_memories = 3;
    invoke_wat(&config, &three).unwrap();
}

#[test]
fn instance_count_is_limited() {
    // Eight extra instances; `validate` needs at least GUEST_INSTANCES * (max_call_depth + 1).
    let many = component_with(
        NO_BODY,
        &format!(
            "(core module $empty) {}",
            "(core instance (instantiate $empty)) ".repeat(8)
        ),
    );
    let mut config = HostConfig::default();
    invoke_wat(&config, &many).unwrap();
    config.max_call_depth = 1;
    config.max_instances = crate::GUEST_INSTANCES * 2;
    assert!(config.max_instances < 8);
    assert!(matches!(
        invoke_wat(&config, &many),
        Err(ExecError::Instantiate(_))
    ));
}

#[test]
fn table_count_is_limited() {
    let tables = component_with(
        &format!("(table 1 funcref) (table 1 funcref) {NO_BODY}"),
        "",
    );
    let mut config = HostConfig::default();
    invoke_wat(&config, &tables).unwrap();
    config.max_tables = 1;
    assert!(matches!(
        invoke_wat(&config, &tables),
        Err(ExecError::Instantiate(_))
    ));
}

#[test]
fn table_growth_is_limited() {
    let grow = component_with(
        "(table $t 1 funcref)
         (func $body (drop (table.grow $t (ref.null func) (i32.const 20))))",
        "",
    );
    let mut config = HostConfig::default();
    invoke_wat(&config, &grow).unwrap();
    config.max_table_elements = 10;
    assert!(matches!(
        invoke_wat(&config, &grow),
        Err(ExecError::ResourceLimit(_))
    ));
}

#[test]
fn failed_enter_leaves_ctx_unchanged() {
    let exec = executor();
    let sum = module(&exec, "sum");
    let embedder = CountingEmbedder::new(DIM);
    let (mut ctx, frame, root) = two_layer_ctx_with(embedder.clone());
    let outer = entries(&ctx);
    embedder.set(CountingEmbedder::FAIL);
    let payload = outputs(&[("the first number", json!(2))]);
    let result = exec.invoke(&mut ctx, &no_functions(&exec), &sum, &payload);
    assert!(matches!(result, Err(ExecError::Host(_))), "{result:?}");
    embedder.set(CountingEmbedder::WORK);
    assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
}

#[test]
fn host_fault_in_an_import_aborts_and_restores_ctx() {
    let exec = executor();
    let load_below = module(&exec, "load-below");
    let embedder = CountingEmbedder::new(DIM);
    let (mut ctx, frame, root) = two_layer_ctx_with(embedder.clone());
    let outer = entries(&ctx);
    // An empty payload needs no embedding, so `enter` succeeds and the guest's `load` fails.
    embedder.set(CountingEmbedder::FAIL);
    let result = exec.invoke(&mut ctx, &no_functions(&exec), &load_below, &Outputs::new());
    match &result {
        Err(ExecError::Host(msg)) => assert!(msg.starts_with("load: "), "{msg}"),
        other => panic!("expected Host, got {other:?}"),
    }
    embedder.set(CountingEmbedder::WORK);
    assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
}

#[test]
fn host_panic_unwinds_and_restores_ctx() {
    let exec = executor();
    let load_below = module(&exec, "load-below");
    let embedder = CountingEmbedder::new(DIM);
    let (mut ctx, frame, root) = two_layer_ctx_with(embedder.clone());
    let outer = entries(&ctx);
    embedder.set(CountingEmbedder::PANIC);
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        exec.invoke(&mut ctx, &no_functions(&exec), &load_below, &Outputs::new())
    }));
    assert!(unwound.is_err(), "the embedder's panic should propagate");
    embedder.set(CountingEmbedder::WORK);
    assert_ctx_unchanged(ctx, frame, &root, &outer, &"after unwind");
    // The executor is still usable.
    checked(&exec, &module(&exec, "echo"), &Outputs::new()).unwrap();
}

fn plain_ctx() -> Context {
    Context::new(
        Arc::new(FakeEmbedder::new(DIM).unwrap()),
        ContextConfig::default(),
    )
    .unwrap()
}

#[test]
fn restore_failure_is_reported_even_when_the_guest_failed() {
    let mut exec = executor();
    exec.hooks.lose_frame = true;
    // Guest failed and restore failed: both are in one `Host` error.
    match exec.invoke(
        &mut plain_ctx(),
        &no_functions(&exec),
        &module(&exec, "guest-err"),
        &Outputs::new(),
    ) {
        Err(ExecError::Host(msg)) => {
            let head: String = msg.chars().take(120).collect();
            assert!(msg.contains("payload frame"), "{head}");
            assert!(msg.contains("guest failure: é"), "{head}");
        }
        other => panic!("expected Host, got {other:?}"),
    }
    // Guest succeeded and restore failed: `Host`, not success.
    match exec.invoke(
        &mut plain_ctx(),
        &no_functions(&exec),
        &module(&exec, "echo"),
        &Outputs::new(),
    ) {
        Err(ExecError::Host(msg)) => assert!(msg.contains("payload frame"), "{msg}"),
        other => panic!("expected Host, got {other:?}"),
    }
}

#[test]
fn store_embed_cap_counts_new_descriptions_only() {
    // Three new descriptions use the three embedder calls; an overwrite embeds nothing, so it
    // is still accepted, while a fourth description and any `load` are refused.
    let mut config = HostConfig::default();
    config.max_embed_calls = 3;
    let mut state = crate::imports::test_state(&config);
    for d in ["a", "b", "c"] {
        state.store(d.into(), "1".into()).unwrap().unwrap();
    }
    state.store("a".into(), "2".into()).unwrap().unwrap();
    assert!(matches!(
        state.store("d".into(), "1".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
    assert!(matches!(
        state.load("q".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
}

#[test]
fn invalid_json_counts_against_the_parse_cap() {
    // Two invalid 5-byte values use the whole 10-byte parse budget, so even a valid value is
    // then refused: invalid JSON is not refunded.
    let mut config = HostConfig::default();
    config.max_parsed_json_bytes = 10;
    let mut state = crate::imports::test_state(&config);
    for _ in 0..2 {
        assert!(matches!(
            state.store("a".into(), "{{{{{".into()).unwrap(),
            Err(WitError::InvalidJson(_))
        ));
    }
    assert!(matches!(
        state.store("a".into(), "1".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
}

#[test]
fn embed_bytes_cap_gives_limit() {
    let limit = |r: Result<(), WitError>| assert!(matches!(r, Err(WitError::Limit(_))), "{r:?}");
    let mut config = HostConfig::default();
    config.max_embed_bytes = 150;
    let mut s = crate::imports::test_state(&config);
    // A load query (100), then a new description (49): 149 embedded bytes.
    s.load("y".repeat(100)).unwrap().unwrap();
    s.store("d".repeat(49), "1".into()).unwrap().unwrap();
    // A 2-byte description would make 151.
    limit(s.store("ee".into(), "1".into()).unwrap());
    // An overwrite is not embedded, so it is not charged.
    s.store("d".repeat(49), "2".into()).unwrap().unwrap();
    // One more byte fits exactly, then nothing does.
    s.load("q".into()).unwrap().unwrap();
    limit(s.load("q".into()).unwrap().map(|_| ()));

    // Through a guest: the entry's load "the script" (10) plus two 100-byte queries.
    config.max_embed_bytes = 10 + 100 + 50;
    let exec = executor_with(&config);
    let ops = json!([{"load": "y".repeat(100)}, {"load": "y".repeat(100)}]);
    let err = checked(
        &exec,
        &module(&exec, "script"),
        &outputs(&[("the script", ops)]),
    )
    .unwrap_err();
    assert_eq!(err, ExecError::Guest("op 1: limit".into()));
}

#[test]
fn refused_load_stops_at_budget() {
    let big = json!("x".repeat(100_000));
    let mut config = HostConfig::default();
    config.max_returned_bytes = 1000;
    let mut s = crate::imports::test_state(&config);
    s.ctx.store("a big value", big.clone()).unwrap();
    assert!(matches!(
        s.load("a big value".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
    // Serialising stopped at the remaining budget, not after the whole 100 002 bytes.
    let stopped = s
        .returned_stopped_at
        .expect("the load was refused while serialising");
    assert!(stopped <= 1000, "{stopped}");
    // The writer itself: refused at its bound, accepted when the value fits exactly.
    let text = big.to_string();
    assert!(matches!(
        crate::imports::json_within(&big, text.len() - 1),
        Err(n) if n < text.len()
    ));
    assert_eq!(
        crate::imports::json_within(&big, text.len()),
        Ok(text.clone())
    );
    // Within the budget the value is returned and charged once, with its description (D51).
    config.max_returned_bytes = text.len() + "a big value".len();
    let mut s = crate::imports::test_state(&config);
    s.ctx.store("a big value", big).unwrap();
    let loaded = s.load("a big value".into()).unwrap().unwrap().unwrap();
    assert_eq!(loaded.value, text);
    assert!(matches!(
        s.load("a big value".into()).unwrap(),
        Err(WitError::Limit(_))
    ));

    // The writer is bounded by the **remaining** budget: after a 602-byte load, a 502-byte
    // value stops within the 398 bytes left, not within the whole 1000.
    config.max_returned_bytes = 1000;
    let mut s = crate::imports::test_state(&config);
    s.ctx.store("first value", json!("a".repeat(600))).unwrap();
    s.ctx.store("second value", json!("b".repeat(500))).unwrap();
    s.load("first value".into()).unwrap().unwrap().unwrap();
    assert!(matches!(
        s.load("second value".into()).unwrap(),
        Err(WitError::Limit(_))
    ));
    let stopped = s.returned_stopped_at.expect("refused while serialising");
    assert!(stopped <= 398, "{stopped}");
}
