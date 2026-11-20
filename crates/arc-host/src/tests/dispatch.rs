//! `do`, the function registry and `outputs` (§2, §2.1, Figure 2; D13, D23, D27, D29, D31).
//! Every invocation runs through [`Fixture::run`] or [`Fixture::call`], which assert that the
//! caller's `Context` has the same depth and the same entries in every layer afterwards, on
//! success and on failure.

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use arc_core::{Outputs, Value};
use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};
use serde_json::json;
use wasmtime::component::ResourceType;
use wasmtime::component::types::ComponentItem;

use super::invoke::{
    DIM, assert_ctx_unchanged, entries, executor_with, module, outputs, two_layer_ctx_with,
};
use crate::imports::OutputsRep;
use crate::{
    CacheModule, ENTRY_FUNCTION, ExecError, Executor, FunctionRegistry, HostConfig, HostError,
    Invocation, NarrationEntry,
};

/// A [`FakeEmbedder`] that records every text it embeds.
#[derive(Debug, Default)]
struct CountingEmbedder {
    texts: Mutex<Vec<String>>,
    calls: AtomicUsize,
}

impl Embedder for CountingEmbedder {
    fn dim(&self) -> usize {
        DIM
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.texts
            .lock()
            .unwrap()
            .extend(texts.iter().map(|t| (*t).to_owned()));
        FakeEmbedder::new(DIM)?.embed(texts)
    }
}

/// An executor plus a registry of guests from `guests/`.
struct Fixture {
    exec: Executor,
    registry: Arc<FunctionRegistry>,
    embedder: Arc<CountingEmbedder>,
}

impl Fixture {
    /// `functions` are `(description, package)` pairs.
    fn new(config: &HostConfig, functions: &[(&str, &str)]) -> Self {
        let exec = executor_with(config);
        let embedder = Arc::new(CountingEmbedder::default());
        let mut registry = FunctionRegistry::new(embedder.clone(), config).unwrap();
        for (description, package) in functions {
            registry
                .register(*description, Arc::new(module(&exec, package)))
                .unwrap();
        }
        Self {
            exec,
            registry: Arc::new(registry),
            embedder,
        }
    }

    fn module(&self, package: &str) -> CacheModule {
        module(&self.exec, package)
    }

    /// Invokes `package` as the entry function in a two-layer context and asserts the context
    /// is unchanged afterwards.
    fn run(&self, package: &str, payload: &Outputs) -> Result<Invocation, ExecError> {
        let module = self.module(package);
        self.checked(|exec, ctx| exec.invoke(ctx, &self.registry, &module, payload))
    }

    /// As [`Fixture::run`], through [`Executor::call`].
    fn call(&self, description: &str, payload: &Outputs) -> Result<Invocation, ExecError> {
        self.checked(|exec, ctx| exec.call(ctx, &self.registry, description, payload))
    }

    fn checked(
        &self,
        f: impl FnOnce(&Executor, &mut arc_core::Context) -> Result<Invocation, ExecError>,
    ) -> Result<Invocation, ExecError> {
        let (mut ctx, frame, root) = two_layer_ctx_with(self.embedder.clone());
        let outer = entries(&ctx);
        let result = f(&self.exec, &mut ctx);
        assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
        result
    }

    /// Runs the `script` guest with `ops` as "the script".
    fn script(&self, ops: &Value) -> Result<Invocation, ExecError> {
        self.run("script", &outputs(&[("the script", ops.clone())]))
    }
}

/// Every test registers the `script` guest under this description.
const SCRIPT: &str = "run a script";

fn script_fixture(config: &HostConfig) -> Fixture {
    Fixture::new(config, &[(SCRIPT, "script")])
}

/// A `do` op calling the script guest with `ops` as its script.
fn do_script(ops: &Value) -> Value {
    json!({"do": [SCRIPT, {"the script": ops}]})
}

fn entry(depth: usize, function: &str, text: &str) -> NarrationEntry {
    NarrationEntry::new(depth, function, text)
}

fn guest_err(result: Result<Invocation, ExecError>) -> String {
    match result {
        Err(ExecError::Guest(msg)) => msg,
        other => panic!("expected ExecError::Guest, got {other:?}"),
    }
}

/// Shared-counter check (D29, binding): the caller op `outer` alone and the callee op `inner`
/// alone (each as the entry function) succeed under `config`; `outer` followed by `do(inner)`
/// (or `do` first when `do_first`) fails with exactly `expected`.
fn assert_shared(
    config: &HostConfig,
    outer: &Value,
    inner: &Value,
    do_first: bool,
    expected: &str,
) {
    let f = script_fixture(config);
    f.script(&json!([outer]))
        .expect("the caller alone is within the cap");
    f.script(&json!([inner]))
        .expect("the callee alone is within the cap");
    let mut ops = vec![outer.clone()];
    let nested = do_script(&json!([inner]));
    if do_first {
        ops.insert(0, nested);
    } else {
        ops.push(nested);
    }
    assert_eq!(guest_err(f.script(&json!(ops))), expected);
}

#[test]
fn do_caller_double_loads_from_outputs() {
    let f = Fixture::new(
        &HostConfig::default(),
        &[("double the given number", "double")],
    );
    let inv = f.run("caller-double", &Outputs::new()).unwrap();
    // Top-level outputs are the caller's written set only: no "the doubled number".
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the result", json!(14)),
            (
                "what the caller saw",
                json!(["the doubled number", 14, {"the doubled number": 14}, false])
            ),
        ])
    );
    assert_eq!(
        inv.narration,
        [
            entry(0, ENTRY_FUNCTION, "calling the doubler"),
            entry(1, "double the given number", "doubling 7"),
            entry(0, ENTRY_FUNCTION, "done"),
        ]
    );
}

#[test]
fn do_resolves_by_meaning() {
    let f = Fixture::new(
        &HostConfig::default(),
        &[("double the given number", "double")],
    );
    // `caller-double` asks for "double a number": different wording, same meaning.
    let hit = f.registry.resolve("double a number").unwrap().unwrap();
    assert_eq!(hit.description, "double the given number");
    assert!(hit.score < 0.99 && hit.score >= 0.5, "{}", hit.score);
    f.run("caller-double", &Outputs::new()).unwrap();
}

#[test]
fn do_unrelated_description_is_not_found_and_handled() {
    let f = Fixture::new(
        &HostConfig::default(),
        &[("double the given number", "double")],
    );
    let inv = f.run("try-unrelated", &Outputs::new()).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[("the do result", json!("not-found: zebra xylophone quartz"))])
    );
}

#[test]
fn do_callee_loads_caller_but_not_the_reverse() {
    let f = Fixture::new(
        &HostConfig::default(),
        &[("copy the caller's secret", "callee-loads-caller")],
    );
    let inv = f.run("callee-loads-caller", &Outputs::new()).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the caller's secret", json!("s3cret")),
            ("the secret returned", json!("s3cret")),
            ("callee store visible", json!(false)),
        ])
    );
}

/// `self-recurse` with its `do` resolving to itself: the innermost call is refused at
/// `max_call_depth`, each outer level counts one more.
fn assert_recursion_stops_at(config: &HostConfig) {
    let depth = config.max_call_depth;
    let f = Fixture::new(config, &[("recurse into myself", "self-recurse")]);
    let inv = f.run("self-recurse", &Outputs::new()).unwrap();
    assert_eq!(inv.outputs, outputs(&[("levels below", json!(depth))]));
    assert_eq!(
        inv.narration,
        [entry(depth, "recurse into myself", "refused: limit")]
    );
}

#[test]
fn do_recursion_bomb_is_refused_at_max_call_depth() {
    let mut config = HostConfig::default();
    config.max_call_depth = 3;
    assert_recursion_stops_at(&config);
}

#[test]
fn do_nested_default_config() {
    // A chain of `max_call_depth` nested `do`s instantiates with every default limit
    // (`max_memories`, `max_instances`, `max_total_memory_bytes`).
    let config = HostConfig::default();
    assert_eq!(config.max_call_depth, 16);
    assert_recursion_stops_at(&config);
}

#[test]
fn validate_rejects_max_memories_below_the_call_chain() {
    let mut config = HostConfig::default();
    config.max_memories = 16;
    match config.validate() {
        Err(HostError::InvalidConfig { field, .. }) => assert_eq!(field, "max_memories"),
        other => panic!("expected InvalidConfig, got {other:?}"),
    }
    config.max_call_depth = 15;
    config.validate().unwrap();
}

#[test]
fn validate_rejects_a_bad_do_min_score() {
    for score in [f32::NAN, 1.01, -1.01] {
        let mut config = HostConfig::default();
        config.do_min_score = score;
        match config.validate() {
            Err(HostError::InvalidConfig { field, .. }) => assert_eq!(field, "do_min_score"),
            other => panic!("{score}: expected InvalidConfig, got {other:?}"),
        }
    }
}

#[test]
fn do_callee_trap_aborts_the_invocation() {
    let mut config = HostConfig::default();
    config.fuel_per_invocation = 20_000_000;
    let f = Fixture::new(&config, &[("spin forever", "spin")]);
    assert_eq!(
        f.run("call-spin", &Outputs::new()).unwrap_err(),
        ExecError::OutOfFuel
    );
}

#[test]
fn do_callee_err_is_callee_failed_and_the_caller_recovers() {
    let config = HostConfig::default();
    let f = Fixture::new(&config, &[("fail on purpose", "guest-err")]);
    let inv = f.run("call-err", &Outputs::new()).unwrap();
    // `guest-err` fails with 15 ASCII bytes plus 40 000 two-byte characters; the message is
    // cut to `max_text_bytes` on a char boundary.
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the callee failure", json!("guest failure:")),
            (
                "the callee failure length",
                json!(config.max_text_bytes - 1)
            ),
        ])
    );
    assert_eq!(
        inv.narration,
        [entry(1, "fail on purpose", "about to fail")]
    );
}

/// Smallest fuel budget `ops` succeeds with, to within 1%.
fn min_fuel(ops: &Value) -> u64 {
    let fits = |fuel: u64| {
        let mut config = HostConfig::default();
        config.fuel_per_invocation = fuel;
        match script_fixture(&config).script(ops) {
            Ok(_) => true,
            Err(ExecError::OutOfFuel) => false,
            Err(e) => panic!("unexpected {e:?}"),
        }
    };
    let (mut lo, mut hi) = (1u64, 1_000_000u64);
    while !fits(hi) {
        lo = hi;
        hi *= 2;
    }
    while hi - lo > hi / 100 {
        let mid = lo + (hi - lo) / 2;
        if fits(mid) { hi = mid } else { lo = mid }
    }
    hi
}

#[test]
fn do_fuel_is_shared() {
    let work = json!({"repeat": [200, {"narrate": "w"}]});
    let alone = min_fuel(&json!([work]));
    let mut config = HostConfig::default();
    // Enough for the caller's work alone, or the callee's alone, but not for both.
    config.fuel_per_invocation = alone * 3 / 2;
    let f = script_fixture(&config);
    f.script(&json!([work])).unwrap();
    assert_eq!(
        f.script(&json!([work, do_script(&json!([work]))]))
            .unwrap_err(),
        ExecError::OutOfFuel
    );
    // With the default budget the same tree succeeds.
    script_fixture(&HostConfig::default())
        .script(&json!([work, do_script(&json!([work]))]))
        .unwrap();
}

#[test]
fn do_instances_are_bounded_by_max_instances() {
    let f = Fixture::new(
        &HostConfig::default(),
        &[("double the given number", "double")],
    );
    let inv = f.run("fanout", &Outputs::new()).unwrap();
    let line = inv.narration.last().unwrap();
    assert_eq!(line.depth, 0);
    // Documented choice: a callee that cannot be instantiated within the store's instance
    // count is `host-error::limit` to the caller, which may handle it.
    let (count, refusal) = line.text.split_once(" calls, then ").unwrap();
    let count: u32 = count.parse().unwrap();
    assert!(count > 0 && count < 64, "{count}");
    assert_eq!(
        inv.narration.len(),
        count as usize + 1,
        "one line per callee plus the report"
    );
    assert_eq!(
        refusal,
        "host error: limit exceeded: cannot instantiate the callee: instance, memory or table count limit"
    );
}

#[test]
fn do_narration_is_ordered_and_labelled_by_depth_and_resolved_description() {
    let f = Fixture::new(
        &HostConfig::default(),
        &[
            ("double the given number", "double"),
            ("ask the doubler about seven", "caller-double"),
        ],
    );
    let inv = f.call("ask the doubler about 7", &Outputs::new()).unwrap();
    assert_eq!(
        inv.narration,
        [
            entry(0, "ask the doubler about seven", "calling the doubler"),
            entry(1, "double the given number", "doubling 7"),
            entry(0, "ask the doubler about seven", "done"),
        ]
    );
}

#[test]
fn call_with_an_unknown_description_is_not_found() {
    let f = Fixture::new(
        &HostConfig::default(),
        &[("double the given number", "double")],
    );
    assert_eq!(
        f.call("zebra xylophone quartz", &Outputs::new())
            .unwrap_err(),
        ExecError::NotFound("zebra xylophone quartz".into())
    );
}

#[test]
fn do_shared_counters_embed_calls() {
    // Caller: its script load + 4 loads = 5. Callee alone: 1 + 4 = 5. Together: 5, then
    // resolve 6, payload key 7, the callee's script load 8, its loads 9 and 10, then refused.
    let mut config = HostConfig::default();
    config.max_embed_calls = 10;
    let loads = json!({"repeat": [4, {"load": "x"}]});
    assert_shared(
        &config,
        &loads,
        &loads,
        false,
        "op 1: callee-failed(op 0.2: limit)",
    );
}

#[test]
fn do_shared_counters_fanout_hits_the_embed_cap_on_time() {
    // Each `do` costs M = 5 embedder calls: resolve, the payload key, the callee's script
    // load and its two loads. The entry script's own load is 1, so with a cap of 1 + 5 * 10 + 2
    // the 11th `do` (rep 10) is refused inside the callee, not later.
    let mut config = HostConfig::default();
    config.max_embed_calls = 1 + 5 * 10 + 2;
    let f = script_fixture(&config);
    let callee = json!([{"load": "x"}, {"load": "y"}]);
    let msg = guest_err(f.script(&json!([{"repeat": [1000, do_script(&callee)]}])));
    assert!(
        msg.starts_with("op 0.10: callee-failed(host error: limit exceeded: "),
        "{msg}"
    );
}

#[test]
fn do_resolve_counts_as_an_embedder_call() {
    // Cap 1: the entry script's load uses it, so `do` is refused at resolve. Cap 2: resolve
    // passes (one more embedder call) and the payload key's embedding is refused.
    let calls = |cap: usize| {
        let mut config = HostConfig::default();
        config.max_embed_calls = cap;
        let f = script_fixture(&config);
        let before = f.embedder.calls.load(Ordering::SeqCst);
        assert_eq!(
            guest_err(f.script(&json!([do_script(&json!([]))]))),
            "op 0: limit"
        );
        f.embedder.calls.load(Ordering::SeqCst) - before
    };
    assert_eq!(calls(2) - calls(1), 1);
}

#[test]
fn do_shared_counters_parsed_json_bytes() {
    // Each store hands the parser a 202-byte JSON string.
    let stores = json!({"repeat": [2, {"store": ["s{i}", "x".repeat(200)]}]});
    // `do`'s payload text counts too: it is parsed before the callee runs.
    let payload_len = json!({"the script": [stores]}).to_string().len();
    let mut config = HostConfig::default();
    // `do` first: the payload, the callee's 2 x 202, then the caller's first 202 fits (100
    // bytes of slack for the payload text) and its second does not.
    config.max_parsed_json_bytes = payload_len + 3 * 202 + 100;
    assert!(2 * 202 <= config.max_parsed_json_bytes);
    assert_shared(&config, &stores, &stores, true, "op 1.1: limit");
}

#[test]
fn do_shared_counters_stored_entries() {
    // The callee's 3 entries are not given back when its layer is popped.
    let mut config = HostConfig::default();
    config.max_stored_entries = 5;
    let stores = json!({"repeat": [3, {"store": ["e{i}", 1]}]});
    assert_shared(&config, &stores, &stores, true, "op 1.2: limit");
}

#[test]
fn do_shared_counters_stored_bytes() {
    // Each entry is "v0" (2 bytes) plus a 302-byte JSON string: 304 bytes; 3 fit in 1000.
    let mut config = HostConfig::default();
    config.max_stored_bytes = 1000;
    let stores = json!({"repeat": [2, {"store": ["v{i}", "x".repeat(300)]}]});
    assert_shared(&config, &stores, &stores, true, "op 1.1: limit");
}

#[test]
fn do_shared_counters_narration_entries() {
    let mut config = HostConfig::default();
    config.max_narration_entries = 5;
    let narrations = json!({"repeat": [3, {"narrate": "n"}]});
    assert_shared(
        &config,
        &narrations,
        &narrations,
        false,
        "op 1: callee-failed(op 0.2: limit)",
    );
}

#[test]
fn do_shared_counters_outputs_handles() {
    // The caller holds 2 handles; the callee's first `do` makes 3, its second would make 4.
    let mut config = HostConfig::default();
    config.max_outputs_handles = 3;
    let two_calls = json!({"repeat": [2, do_script(&json!([]))]});
    assert_shared(
        &config,
        &two_calls,
        &two_calls,
        false,
        "op 1: callee-failed(op 0.1: limit)",
    );
}

#[test]
fn do_callee_handles_are_freed_when_it_returns() {
    let mut config = HostConfig::default();
    config.max_outputs_handles = 3;
    let f = script_fixture(&config);
    // The callee holds 2 handles while it runs; afterwards only its own outputs handle is
    // live, so the caller can create 2 more, and a third is refused.
    let callee = json!([{"repeat": [2, do_script(&json!([]))]}]);
    let msg = guest_err(f.script(&json!([
        do_script(&callee),
        {"repeat": [3, do_script(&json!([]))]},
    ])));
    assert_eq!(msg, "op 1.2: limit");
    // Dropping a handle frees it too.
    f.script(&json!([
        {"repeat": [3, do_script(&json!([]))]},
        {"drop": 0},
        do_script(&json!([])),
    ]))
    .unwrap();
}

#[test]
fn outputs_load_does_not_reembed() {
    let f = script_fixture(&HostConfig::default());
    let callee = json!([{"store": ["the doubled number", 14]}]);
    f.script(&json!([do_script(&callee), {"outputs_load": [0, "doubled"]}]))
        .unwrap();
    let texts = f.embedder.texts.lock().unwrap().clone();
    let count = |t: &str| texts.iter().filter(|x| *x == t).count();
    // The callee's store embedded its description once; `outputs.load` embedded only the
    // query.
    assert_eq!(count("the doubled number"), 1, "{texts:?}");
    assert_eq!(count("doubled"), 1, "{texts:?}");
}

#[test]
fn do_total_memory_cap() {
    let mut config = HostConfig::default();
    config.max_total_memory_bytes = 32 * 1024 * 1024;
    assert!(config.max_memory_bytes > config.max_total_memory_bytes);
    let f = Fixture::new(
        &config,
        &[("grow until refused", "grow"), (SCRIPT, "script")],
    );
    let ops = json!([{"do": ["grow until refused", {}]}]);
    assert_eq!(
        f.script(&ops).unwrap_err(),
        ExecError::ResourceLimit("total linear memory")
    );
}

#[test]
fn do_payload_must_be_an_object() {
    let f = script_fixture(&HostConfig::default());
    assert_eq!(
        guest_err(f.script(&json!([{"do": [SCRIPT, [1, 2]]}]))),
        "op 0: invalid-json"
    );
}

#[test]
fn outputs_resource_has_its_own_host_type() {
    let f = script_fixture(&HostConfig::default());
    // `caller-double` uses `outputs` (a guest that does not drops the import).
    let module = f.module("caller-double");
    let engine = f.exec.engine().engine();
    let linker = crate::exec::linker(engine, &module).unwrap();
    let ty = linker
        .substituted_component_type(module.component())
        .unwrap();
    let resource = |instance: &str, name: &str| -> ResourceType {
        let (_, item) = ty
            .imports(engine)
            .find(|(n, _)| n.starts_with(instance))
            .unwrap_or_else(|| panic!("no import {instance}"));
        let ComponentItem::ComponentInstance(inst) = item.ty else {
            panic!("{instance} is not an instance");
        };
        match inst.get_export(engine, name).map(|e| e.ty) {
            Some(ComponentItem::Resource(r)) => r,
            other => panic!("{instance}#{name}: {other:?}"),
        }
    };
    let outputs = resource("arc:cache/host", "outputs");
    let stub = resource("wasi:io/poll", "pollable");
    assert_eq!(outputs, ResourceType::host::<OutputsRep>());
    assert_eq!(stub, ResourceType::host::<()>());
    assert_ne!(outputs, stub, "a WASI stub handle must not pass as outputs");
}
