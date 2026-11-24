//! `do`, the function registry and `outputs` (§2, §2.1, Figure 2; D13, D23, D27, D29, D31).
//! Every invocation runs through [`Fixture::run`] or [`Fixture::call`], which assert that the
//! caller's `Context` has the same depth and the same entries in every layer afterwards, on
//! success and on failure.

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use arc_core::{Outputs, Value};
use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};
use serde_json::json;
use wasmtime::component::ResourceType;
use wasmtime::component::types::ComponentItem;

use super::invoke::{
    DIM, assert_ctx_unchanged, entries, executor_with, module, outputs, two_layer_ctx_with, within,
};
use crate::bindings::arc::cache::host::HostOutputs;
use crate::exec::{LinkStage, PreCache};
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
    /// Every module compiled so far, by package (the registered ones first): compiling a guest
    /// takes about 5 s in the unoptimised test profile (12-core Mac), far longer than running it.
    modules: Mutex<HashMap<String, Arc<CacheModule>>>,
}

impl Fixture {
    /// `functions` are `(description, package)` pairs.
    fn new(config: &HostConfig, functions: &[(&str, &str)]) -> Self {
        let exec = executor_with(config);
        let embedder = Arc::new(CountingEmbedder::default());
        let mut registry = config.function_registry(embedder.clone()).unwrap();
        let mut modules = HashMap::new();
        for (description, package) in functions {
            let module = modules
                .entry((*package).to_owned())
                .or_insert_with(|| Arc::new(module(&exec, package)));
            registry.register(*description, Arc::clone(module)).unwrap();
        }
        Self {
            exec,
            registry: Arc::new(registry),
            embedder,
            modules: Mutex::new(modules),
        }
    }

    /// `package` compiled for this fixture's executor, once.
    fn module(&self, package: &str) -> Arc<CacheModule> {
        if let Some(module) = self.modules.lock().unwrap().get(package) {
            return Arc::clone(module);
        }
        // Compiled outside the lock, so threads compiling different packages do not queue.
        let module = Arc::new(module(&self.exec, package));
        let mut modules = self.modules.lock().unwrap();
        Arc::clone(modules.entry(package.to_owned()).or_insert(module))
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
fn full_depth_chain_runs_at_defaults() {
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
fn do_enter_moves_the_parsed_payload() {
    let config = HostConfig::default();
    let exec = executor_with(&config);
    let mut s = crate::imports::test_state(&config);
    let mut registry = config
        .function_registry(Arc::new(FakeEmbedder::new(64).unwrap()))
        .unwrap();
    registry
        .register("echo the payload", Arc::new(module(&exec, "echo")))
        .unwrap();
    s.registry = Arc::new(registry);
    let payload = format!("{{\"a big input\": \"{}\"}}", "x".repeat(4096));
    let callee = crate::dispatch::prepare(&mut s, "echo the payload", &payload)
        .unwrap()
        .unwrap_or_else(|e| panic!("refused: {e:?}"));
    let (key, value) = callee.payload.iter().next().unwrap();
    let Value::String(parsed) = value else {
        panic!("not a string: {value:?}")
    };
    let (key_ptr, value_ptr) = (key.as_ptr(), parsed.as_ptr());
    let frame = crate::dispatch::enter(&mut s, callee).unwrap();
    let (held_key, held) = s.ctx.top().iter().next().unwrap();
    assert!(
        std::ptr::eq(held_key.as_ptr(), key_ptr),
        "do copied a payload key"
    );
    assert!(
        matches!(held, Value::String(h) if std::ptr::eq(h.as_ptr(), value_ptr)),
        "do copied its payload"
    );
    crate::dispatch::exit(&mut s, frame).unwrap();
}

#[test]
fn function_registry_factory_takes_do_min_score() {
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
    for score in [f32::NAN, 1.01, -1.01] {
        let mut config = HostConfig::default();
        config.do_min_score = score;
        match config.function_registry(embedder.clone()) {
            Err(arc_core::RegistryError::InvalidThreshold { min_score }) => {
                assert_eq!(min_score.to_bits(), score.to_bits());
            }
            other => panic!("{score}: expected InvalidThreshold, got {other:?}"),
        }
    }
    let mut config = HostConfig::default();
    config.do_min_score = 0.25;
    let registry = config.function_registry(embedder).unwrap();
    assert!(registry.is_empty());
    assert_eq!(registry.min_score().to_bits(), 0.25_f32.to_bits());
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

#[test]
fn do_fuel_is_shared() {
    let work = json!({"repeat": [200, {"narrate": "w"}]});
    let tree = json!([work, do_script(&json!([work]))]);
    // With the default budget the whole tree succeeds; `alone` is what the caller's work uses
    // by itself. Each fixture compiles the guest once (M4/07b L5: a binary search over budgets,
    // one executor and two compiles per probe, took about 110 s alone and timed out under load).
    let roomy = script_fixture(&HostConfig::default());
    let alone = roomy.script(&json!([work])).unwrap().stats.fuel_used;
    roomy.script(&tree).unwrap();
    assert!(alone > 0);
    // Enough for the caller's work alone, or the callee's alone, but not for both. The two
    // assertions check that directly, so `alone` coming from the host's own count proves
    // nothing by itself: a count that is too low fails the first, too high the second.
    let mut config = HostConfig::default();
    config.fuel_per_invocation = alone * 3 / 2;
    let f = script_fixture(&config);
    f.script(&json!([work])).unwrap();
    assert_eq!(f.script(&tree).unwrap_err(), ExecError::OutOfFuel);
    // Callee first: a callee whose fuel use is given back on return must still be caught
    // (in the order above the callee runs out on its own, so a restore after it is unseen).
    let callee_first = json!([do_script(&json!([work])), work]);
    assert_eq!(f.script(&callee_first).unwrap_err(), ExecError::OutOfFuel);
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
    // count is `host-error::limit` to the caller, which may handle it. At the defaults the
    // entry function plus 127 callees fill the instance, memory and table counts together.
    let (count, refusal) = line.text.split_once(" calls, then ").unwrap();
    let count: u32 = count.parse().unwrap();
    let config = HostConfig::default();
    assert_eq!(count + 1, config.max_instances / crate::GUEST_INSTANCES);
    assert_eq!(count + 1, config.max_memories / crate::GUEST_MEMORIES);
    assert_eq!(inv.stats.instances, config.max_instances);
    assert_eq!(inv.stats.memories, config.max_memories);
    assert_eq!(inv.stats.tables, config.max_tables);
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
    // Caller: its entry payload key (charged since M4/13, D51) + its script load + 4 loads = 6.
    // Callee alone: 1 + 1 + 4 = 6. Together: 6, then resolve 7, payload key 8, the callee's
    // script load 9, its loads 10 and 11, then refused.
    let mut config = HostConfig::default();
    config.max_embed_calls = 11;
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
    // load and its two loads. The entry payload key and the entry script's own load are 2, so
    // with a cap of 2 + 5 * 10 + 2 the 11th `do` (rep 10) is refused inside the callee, not later.
    let mut config = HostConfig::default();
    config.max_embed_calls = 2 + 5 * 10 + 2;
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
    // Cap 2: the entry payload key and the entry script's load use it, so `do` is refused at
    // resolve. Cap 3: resolve passes (one more embedder call) and the payload key's embedding
    // is refused.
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
    assert_eq!(calls(3) - calls(2), 1);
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
    let inv = f
        .script(&json!([do_script(&callee), {"outputs_load": [0, "doubled"]}]))
        .unwrap();
    // The loaded value itself (the script stores it as "loaded: <query>").
    assert_eq!(inv.outputs, outputs(&[("loaded: doubled", json!(14))]));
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

#[test]
fn outputs_load_misses_and_searches_only_the_outputs_layer() {
    let f = script_fixture(&HostConfig::default());
    // The caller's own layer has an exact match; the callee's outputs have nothing close.
    let callee = json!([{"store": ["an unrelated fact", 1]}]);
    let inv = f
        .script(&json!([
            {"store": ["the doubled number", 99]},
            do_script(&callee),
            {"outputs_load": [0, "the doubled number"]},
        ]))
        .unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[
            ("the doubled number", json!(99)),
            ("missed: the doubled number", Value::Null),
        ])
    );
}

#[test]
fn do_total_memory_is_summed_across_the_do_tree() {
    // Every instance stays far under its own 64 MiB cap (about 21 MiB each), but three nested
    // instances together exceed the 48 MiB store-wide cap. Mutation check: with
    // `total = desired` in `Limiter::memory_growing` (no cross-instance sum) this tree
    // succeeds and the test fails.
    let mut config = HostConfig::default();
    config.max_total_memory_bytes = 48 * 1024 * 1024;
    assert_eq!(config.max_memory_bytes, 64 * 1024 * 1024);
    let f = script_fixture(&config);
    let alloc = json!({"alloc": 20});
    // One instance alone fits.
    f.script(&json!([alloc])).unwrap();
    let leaf = json!([alloc]);
    let middle = json!([alloc, do_script(&leaf)]);
    assert_eq!(
        f.script(&json!([alloc, do_script(&middle)])).unwrap_err(),
        ExecError::ResourceLimit("total linear memory")
    );
}

#[test]
fn outputs_to_json_loop_hits_the_returned_bytes_cap() {
    // A ~900 KB output; each `to-json` copy is charged to the default 64 MiB budget, so the
    // loop is refused after ~70 copies instead of running 100 000 host copies.
    let config = HostConfig::default();
    assert_eq!(config.max_returned_bytes, 64 * 1024 * 1024);
    let f = script_fixture(&config);
    let callee = json!([{"store": ["big", "x".repeat(900_000)]}]);
    let msg = guest_err(f.script(&json!([
        do_script(&callee),
        {"repeat": [100_000, {"to_json": 0}]},
    ])));
    let rep: u32 = msg
        .strip_prefix("op 1.")
        .and_then(|m| m.strip_suffix(": limit"))
        .unwrap_or_else(|| panic!("{msg}"))
        .parse()
        .unwrap();
    assert!((50..100).contains(&rep), "{rep}");
}

#[test]
fn load_and_get_count_returned_bytes() {
    // The entry script's own `load` of "the script" returns `[]`, 2 bytes.
    let mut config = HostConfig::default();
    config.max_returned_bytes = 1;
    let msg = guest_err(script_fixture(&config).script(&json!([])));
    assert!(msg.starts_with("host error: limit exceeded"), "{msg}");
    // `get`: the two script loads return at most twice the entry script's text; a 1 002-byte
    // value then fits once, not twice.
    let callee = json!([{"store": ["v", "x".repeat(1000)]}]);
    let ops = json!([do_script(&callee), {"repeat": [2, {"get": [0, "v"]}]}]);
    let loads = ops.to_string().len() * 2;
    config.max_returned_bytes = loads + 1002 + 500;
    assert_eq!(
        guest_err(script_fixture(&config).script(&ops)),
        "op 1.1: limit"
    );
}

#[test]
fn do_checks_outputs_handles_before_running_the_callee() {
    let mut config = HostConfig::default();
    config.max_outputs_handles = 1;
    let f = script_fixture(&config);
    let ops = json!([do_script(&json!([])), do_script(&json!([]))]);
    assert_eq!(guest_err(f.script(&ops)), "op 1: limit");
    // "the script" is embedded for the entry payload, the entry's load, and the first `do`'s
    // payload key and callee load: 4. A second callee that ran would add 2 more.
    let texts = f.embedder.texts.lock().unwrap().clone();
    let count = texts.iter().filter(|t| *t == "the script").count();
    assert_eq!(count, 4, "{texts:?}");
}

#[test]
fn registry_with_another_threshold_is_refused() {
    let f = script_fixture(&HostConfig::default());
    let mut other = HostConfig::default();
    other.do_min_score = 0.3;
    let registry = Arc::new(other.function_registry(f.embedder.clone()).unwrap());
    let module = f.module("echo");
    let (mut ctx, frame, root) = two_layer_ctx_with(f.embedder.clone());
    let outer = entries(&ctx);
    let err = f
        .exec
        .invoke(&mut ctx, &registry, &module, &Outputs::new())
        .unwrap_err();
    assert_eq!(err, ExecError::RegistryThreshold);
    assert_ctx_unchanged(ctx, frame, &root, &outer, &err);
}

#[test]
fn call_checks_the_description_length_before_embedding() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 100;
    let f = Fixture::new(&config, &[("double the given number", "double")]);
    let (mut ctx, _frame, _) = two_layer_ctx_with(f.embedder.clone());
    let before = f.embedder.calls.load(Ordering::SeqCst);
    assert_eq!(
        f.exec
            .call(&mut ctx, &f.registry, &"d".repeat(101), &Outputs::new())
            .unwrap_err(),
        ExecError::DescriptionTooLong { len: 101, max: 100 }
    );
    assert_eq!(f.embedder.calls.load(Ordering::SeqCst), before);
}

#[test]
fn call_admits_the_entry_payload_once() {
    // D51: a successful `call` runs the payload admission (JSON walks, serialisation, key scan)
    // once, as `invoke` does, and charges the payload's key once to the embed budgets.
    let f = Fixture::new(
        &HostConfig::default(),
        &[("double the given number", "double")],
    );
    let payload = outputs(&[("the number", json!(3))]);
    let admissions = || f.exec.hooks.admissions.load(Ordering::SeqCst);
    let before = admissions();
    let called = f.call("double the given number", &payload).unwrap();
    assert_eq!(admissions() - before, 1, "admissions per call");
    let before = admissions();
    let invoked = f.run("double", &payload).unwrap();
    assert_eq!(admissions() - before, 1, "admissions per invoke");
    // The key, the guest's `load` query and its new description: one embed each.
    let embeds = |s: &crate::InvocationStats| (s.embed_calls, s.embed_bytes);
    let expected = (3, "the number".len() * 2 + "the doubled number".len());
    assert_eq!(embeds(&called.stats), expected);
    assert_eq!(embeds(&invoked.stats), expected);
}

/// A fixture whose registry holds `echo` under `description`, compiled by another executor.
fn foreign_fixture(config: &HostConfig, description: &str) -> Fixture {
    let (exec, other) = (executor_with(config), executor_with(config));
    let embedder = Arc::new(CountingEmbedder::default());
    let mut registry = config.function_registry(embedder.clone()).unwrap();
    registry
        .register(description, Arc::new(module(&other, "echo")))
        .unwrap();
    Fixture {
        exec,
        registry: Arc::new(registry),
        embedder,
        modules: Mutex::default(),
    }
}

#[test]
fn call_rejects_a_resolved_module_from_another_engine() {
    let f = foreign_fixture(&HostConfig::default(), "narrate the word echo");
    assert_eq!(
        f.call("narrate the word echo", &Outputs::new())
            .unwrap_err(),
        ExecError::WrongEngine
    );
    // The engine is checked before the resolved description's length.
    let mut config = HostConfig::default();
    config.max_text_bytes = 25;
    let f = foreign_fixture(&config, "double the given number please");
    assert_eq!(
        f.call("double the given number", &Outputs::new())
            .unwrap_err(),
        ExecError::WrongEngine
    );
}

#[test]
fn stats_report_the_derived_values() {
    // Guest time, memory and table peaks and the narration count are filled in when the
    // stats are taken, not stored with the counters.
    let f = Fixture::new(&HostConfig::default(), &[]);
    let inv = f
        .run("double", &outputs(&[("the number", json!(3))]))
        .unwrap();
    let s = &inv.stats;
    assert_eq!((s.narration_entries, inv.narration.len()), (1, 1));
    assert!(s.peak_memory_bytes > 0 && s.total_memory_bytes >= s.peak_memory_bytes);
    assert!(s.peak_table_elements > 0);
    assert!(s.guest_time > Duration::ZERO);
}

#[test]
fn call_refuses_a_resolved_description_over_the_text_limit() {
    // The query fits `max_text_bytes`; the registered description it resolves to, which every
    // narration entry would carry, does not.
    let mut config = HostConfig::default();
    config.max_text_bytes = 25;
    let long = "double the given number please";
    let f = Fixture::new(&config, &[(long, "double")]);
    let payload = outputs(&[("the number", json!(3))]);
    assert_eq!(
        f.call("double the given number", &payload).unwrap_err(),
        ExecError::DescriptionTooLong {
            len: long.len(),
            max: 25
        }
    );
}

#[test]
fn do_shared_counters_narration_bytes() {
    // Each entry counts its text (100) plus the function description: "<entry>" (7) for the
    // caller, "run a script" (12) for the callee. Caller 2 x 107 = 214; the callee's first
    // 112 makes 326, its second 438 > 400.
    let mut config = HostConfig::default();
    config.max_narration_bytes = 400;
    let narrations = json!({"repeat": [2, {"narrate": "x".repeat(100)}]});
    assert_shared(
        &config,
        &narrations,
        &narrations,
        false,
        "op 1: callee-failed(op 0.1: limit)",
    );
}

#[test]
fn do_guest_time_is_shared() {
    // A 1 s guest-time budget checked every 1 ms. The caller runs `CALLEES` callees in a
    // row, each spinning about 1/16 of the budget (~62 ms), so together they need about six
    // budgets. Shared guest time must stop the run partway; with guest time reset or forked
    // per callee (or reset when one returns) every callee fits its own budget, so all of
    // them start.
    //
    // Load only inflates measured time (preemption is wall time), never deflates it. The spin
    // is therefore sized by the *fastest* of several runs: on a loaded machine it comes out
    // smaller, never larger, than intended. A slower run under load makes a shared budget run
    // out sooner (still well before half the callees). An unshared callee times out on its
    // own only if it is preempted for about 940 ms; with a 200 ms budget (a ~190 ms stall)
    // that happened often enough at load 55-107 that one early stall let a fresh-budget-per-
    // callee mutant pass the `count <= CALLEES / 2` bound in 5 of 15 runs.
    const CALLEES: usize = 96;
    let budget = Duration::from_millis(1000);
    let mut config = HostConfig::default();
    config.fuel_per_invocation = 1_000_000_000_000;
    config.guest_time_budget = budget;
    config.epoch_tick = Duration::from_millis(1);
    // The default instance, memory and table caps fit the entry function plus 127 callees,
    // so only guest time can stop the run (a cap would end it as `ExecError::Guest`).
    let f = script_fixture(&config);
    // The registry's module, so the guest is compiled only once.
    let module = Arc::clone(f.registry.resolve(SCRIPT).unwrap().unwrap().item);
    let script = |ops: &Value| {
        let payload = outputs(&[("the script", ops.clone())]);
        f.checked(|exec, ctx| exec.invoke(ctx, &f.registry, &module, &payload))
    };
    // The fastest guest time of five runs of `ops`; `None` if every run timed out.
    let fastest = |ops: &Value| {
        (0..5)
            .filter_map(|_| match script(ops) {
                Ok(inv) => Some(inv.stats.guest_time),
                Err(ExecError::Timeout) => None,
                Err(e) => panic!("unexpected {e:?}"),
            })
            .min()
    };
    let spin = |n: u64| json!({"spin": n});
    let target = budget / 16;
    let mut n = 1_000_000u64;
    let mut sized = false;
    for _ in 0..20 {
        // Sized in the caller alone, so the size does not depend on `do`'s accounting.
        let Some(t) = fastest(&json!([spin(n)])) else {
            n = (n / 2).max(1);
            continue;
        };
        if t >= target * 3 / 4 && t <= target * 5 / 4 {
            sized = true;
            break;
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let scaled = (n as f64 * target.as_secs_f64() / t.as_secs_f64().max(1e-6)) as u64;
        n = scaled.max(1);
    }
    assert!(sized, "no spin of about {target:?} found (last size {n})");
    // Each `do` embeds its description once, before the callee runs: started callees.
    let started = |ops: &Value| {
        let count = || {
            f.embedder
                .texts
                .lock()
                .unwrap()
                .iter()
                .filter(|t| *t == SCRIPT)
                .count()
        };
        let before = count();
        let result = script(ops);
        (result, count() - before)
    };
    let one = json!([do_script(&json!([spin(n)]))]);
    // One callee fits the budget, so a run of them can only time out by adding up.
    let (result, count) = started(&one);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(count, 1, "one do resolves its description once");
    let many = json!([{"repeat": [CALLEES, do_script(&json!([spin(n)]))]}]);
    let (result, count) = started(&many);
    assert!(
        matches!(result, Err(ExecError::Timeout)),
        "{count} callees ran without a shared timeout: {result:?}"
    );
    assert!(
        count <= CALLEES / 2,
        "the shared budget stopped the run only after {count} of {CALLEES} callees"
    );
}

#[test]
fn do_over_long_description_is_limit() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 1000;
    let f = script_fixture(&config);
    assert_eq!(
        guest_err(f.script(&json!([{"do": ["d".repeat(1001), {}]}]))),
        "op 0: limit"
    );
}

#[test]
fn do_with_an_empty_registry_is_not_found() {
    let f = Fixture::new(&HostConfig::default(), &[]);
    assert!(f.registry.is_empty());
    let inv = f.run("try-unrelated", &Outputs::new()).unwrap();
    assert_eq!(
        inv.outputs,
        outputs(&[("the do result", json!("not-found: zebra xylophone quartz"))])
    );
}

#[test]
fn many_descriptions_map_to_one_module() {
    // D13: distinct descriptions may share one module; each resolves under its own label.
    let config = HostConfig::default();
    let f = Fixture::new(&config, &[]);
    let double = f.module("double");
    let mut registry = config.function_registry(f.embedder.clone()).unwrap();
    registry
        .register("double the given number", Arc::clone(&double))
        .unwrap();
    registry
        .register("multiply a value by two", Arc::clone(&double))
        .unwrap();
    let registry = Arc::new(registry);
    for label in ["double the given number", "multiply a value by two"] {
        let (mut ctx, _frame, _) = two_layer_ctx_with(f.embedder.clone());
        let inv = f
            .exec
            .call(
                &mut ctx,
                &registry,
                label,
                &outputs(&[("the number", json!(3))]),
            )
            .unwrap();
        assert_eq!(inv.outputs, outputs(&[("the doubled number", json!(6))]));
        assert_eq!(inv.narration, [entry(0, label, "doubling 3")]);
    }
}

#[test]
fn do_exits_a_trapped_callee_frame_itself() {
    // The executor's `Restore` exits its payload frame, which would also pop a callee layer
    // left behind; the hook shows `do` had already popped it.
    let mut config = HostConfig::default();
    config.fuel_per_invocation = 20_000_000;
    let mut f = Fixture::new(&config, &[("spin forever", "spin")]);
    let depth = Arc::new(Mutex::new(None));
    f.exec.hooks.restore_depth = Arc::clone(&depth);
    assert_eq!(
        f.run("call-spin", &Outputs::new()).unwrap_err(),
        ExecError::OutOfFuel
    );
    // Two context layers plus the entry function's payload layer; the callee's is gone.
    assert_eq!(*depth.lock().unwrap(), Some(3));
}

// --- M3/05a: host hardening -------------------------------------------------------------

#[test]
fn component_cache_is_bounded_lru() {
    let mut config = HostConfig::default();
    config.max_cached_components = 2;
    let f = script_fixture(&config);
    let digest = |package: &str| f.module(package).digest();
    let pres = f.exec.pres();
    // Results are irrelevant here (some guests need a payload): linking happens first.
    let _ = f.run("echo", &Outputs::new());
    let _ = f.run("sum", &Outputs::new());
    let _ = f.run("echo", &Outputs::new()); // a hit: echo is now the most recently used
    assert_eq!(pres.links(), 2);
    let _ = f.run("double", &Outputs::new()); // evicts sum, the least recently used
    assert_eq!(pres.len(), 2);
    assert!(pres.contains(&digest("echo")));
    assert!(pres.contains(&digest("double")));
    assert!(!pres.contains(&digest("sum")));
    let _ = f.run("sum", &Outputs::new()); // evicts echo
    assert!(!pres.contains(&digest("echo")));
    assert_eq!(pres.links(), 4);
    // An evicted module links again and still runs.
    f.run("echo", &Outputs::new()).unwrap();
    assert_eq!((pres.links(), pres.len()), (5, 2));
}

#[test]
fn component_cache_recovers_from_poison() {
    let f = script_fixture(&HostConfig::default());
    f.run("echo", &Outputs::new()).unwrap();
    f.exec.pres().poison();
    // A cached module (lookup) and a new one (lookup, link, insert) both still run.
    f.run("echo", &Outputs::new()).unwrap();
    f.script(&json!([do_script(&json!([]))])).unwrap();
    assert!(f.exec.pres().contains(&f.module("script").digest()));
}

/// What the `script` guest sends as `do`'s payload for a callee running `ops`.
fn payload_len(ops: &Value) -> usize {
    json!({"the script": ops}).to_string().len()
}

/// How often "the script" was embedded: 2 for an entry script, plus 2 per callee that ran.
fn script_embeds(f: &Fixture) -> usize {
    let texts = f.embedder.texts.lock().unwrap();
    texts.iter().filter(|t| *t == "the script").count()
}

#[test]
fn do_payload_counts_against_stored_bytes() {
    let empty = json!([]);
    let p = payload_len(&empty);
    let mut config = HostConfig::default();
    // One byte short for the payload alone: refused, and the callee never ran.
    config.max_stored_bytes = p - 1;
    let f = script_fixture(&config);
    assert_eq!(
        guest_err(f.script(&json!([do_script(&empty)]))),
        "op 0: limit"
    );
    assert_eq!(script_embeds(&f), 2);
    // Exactly the payload fits.
    config.max_stored_bytes = p;
    script_fixture(&config)
        .script(&json!([do_script(&empty)]))
        .unwrap();
    // A caller's stored entry plus the payload: each fits alone, together they do not.
    let store = json!({"store": ["s", "x".repeat(98)]}); // 1 + 100 bytes
    config.max_stored_bytes = p + 100;
    let f = script_fixture(&config);
    f.script(&json!([store])).unwrap();
    assert_eq!(
        guest_err(f.script(&json!([store, do_script(&empty)]))),
        "op 1: limit"
    );
    // Every live callee frame counts: the inner payload is refused while the outer one lives.
    let middle = json!([do_script(&empty)]);
    config.max_stored_bytes = payload_len(&middle) + p - 1;
    let f = script_fixture(&config);
    assert_eq!(
        guest_err(f.script(&json!([do_script(&middle)]))),
        "op 0: callee-failed(op 0: limit)"
    );
    config.max_stored_bytes = payload_len(&middle) + p;
    script_fixture(&config)
        .script(&json!([do_script(&middle)]))
        .unwrap();
}

/// Runs `package` and returns the live payload bytes the executor found when it restored the
/// context, after every `do` frame had exited.
fn payload_bytes_after(
    f: &mut Fixture,
    package: &str,
    payload: &Outputs,
) -> (usize, Result<Invocation, ExecError>) {
    let seen = Arc::new(Mutex::new(None));
    f.exec.hooks.restore_payload_bytes = Arc::clone(&seen);
    let result = f.run(package, payload);
    let seen = seen
        .lock()
        .unwrap()
        .expect("the executor restored the context");
    (seen, result)
}

#[test]
fn do_payload_bytes_released_on_return() {
    let empty = json!([]);
    let p = payload_len(&empty);
    let mut config = HostConfig::default();
    // Ok: once the callee returned, the caller can store what its payload took.
    config.max_stored_bytes = p + 10;
    let mut f = script_fixture(&config);
    let store = json!({"store": ["s", "x".repeat(p + 7)]}); // 1 + p + 9 bytes
    let ops = outputs(&[("the script", json!([do_script(&empty), store]))]);
    let (live, result) = payload_bytes_after(&mut f, "script", &ops);
    result.unwrap();
    assert_eq!(live, 0);
    // Err: the callee's `run` fails; the caller sees `callee-failed`.
    let failing = json!([{"no such op": 0}]);
    let ops = outputs(&[("the script", json!([do_script(&failing)]))]);
    let mut f = script_fixture(&HostConfig::default());
    let (live, result) = payload_bytes_after(&mut f, "script", &ops);
    let msg = guest_err(result);
    assert!(msg.starts_with("op 0: callee-failed(unknown op"), "{msg}");
    assert_eq!(live, 0);
    // Trap: the callee runs out of fuel, which aborts the invocation.
    let mut config = HostConfig::default();
    config.fuel_per_invocation = 20_000_000;
    let mut f = Fixture::new(&config, &[("spin forever", "spin")]);
    let (live, result) = payload_bytes_after(&mut f, "call-spin", &Outputs::new());
    assert_eq!(result.unwrap_err(), ExecError::OutOfFuel);
    assert_eq!(live, 0);
}

/// Smallest count limit (instances when `instances`, else memories) under which `package`
/// instantiates in a fresh store.
fn min_count(f: &Fixture, package: &str, instances: bool) -> u32 {
    let engine = f.exec.engine().engine();
    let module = f.module(package);
    let pre = crate::exec::linker(engine, &module)
        .unwrap()
        .instantiate_pre(module.component())
        .unwrap();
    (1..=64)
        .find(|&n| {
            let mut config = HostConfig::default();
            config.max_instances = if instances { n } else { 1000 };
            config.max_memories = if instances { 1000 } else { n };
            let mut store = wasmtime::Store::new(engine, crate::imports::test_state(&config));
            store.limiter(|s| &mut s.limiter);
            store.set_fuel(u64::MAX).unwrap();
            store.set_epoch_deadline(u64::MAX / 2);
            pre.instantiate(&mut store).is_ok()
        })
        .unwrap_or_else(|| panic!("{package} does not instantiate"))
}

#[test]
fn instances_per_guest_is_measured() {
    let f = script_fixture(&HostConfig::default());
    for package in ["echo", "script", "double", "self-recurse"] {
        assert_eq!(
            min_count(&f, package, true),
            crate::GUEST_INSTANCES,
            "{package}"
        );
        assert_eq!(
            min_count(&f, package, false),
            crate::GUEST_MEMORIES,
            "{package}"
        );
    }
}

#[test]
fn validate_requires_depth_instances() {
    let chain = 17; // default max_call_depth 16, plus the entry function
    HostConfig::default().validate().unwrap();
    let invalid = |config: &HostConfig| match config.validate() {
        Err(HostError::InvalidConfig { field, .. }) => field,
        other => panic!("expected InvalidConfig, got {other:?}"),
    };
    let mut config = HostConfig::default();
    config.max_instances = crate::GUEST_INSTANCES * chain - 1;
    assert_eq!(invalid(&config), "max_instances");
    config.max_instances = crate::GUEST_INSTANCES * chain;
    config.validate().unwrap();
    let mut config = HostConfig::default();
    config.max_memories = crate::GUEST_MEMORIES * chain - 1;
    assert_eq!(invalid(&config), "max_memories");
    config.max_memories = crate::GUEST_MEMORIES * chain;
    config.validate().unwrap();
    // A shallower chain needs fewer.
    config.max_call_depth = 1;
    config.max_instances = crate::GUEST_INSTANCES * 2;
    config.max_memories = crate::GUEST_MEMORIES * 2;
    config.validate().unwrap();
}

#[test]
fn total_instantiation_budget_gives_limit() {
    // The budget counts every instantiation of the invocation, dead callees included: room for
    // the entry function and two callees, so the third sequential `do` is refused.
    let mut config = HostConfig::default();
    config.max_call_depth = 2;
    config.max_instances = crate::GUEST_INSTANCES * 3;
    config.validate().unwrap();
    let f = script_fixture(&config);
    assert_eq!(
        guest_err(f.script(&json!([{"repeat": [10, do_script(&json!([]))]}]))),
        "op 0.2: limit"
    );
}

/// `ops` succeeds when `set` gives the cap exactly `total` bytes and fails with `expected`
/// one byte below, so every charge in `total` is exact.
fn assert_exact(set: fn(&mut HostConfig, usize), total: usize, ops: &Value, expected: &str) {
    let mut config = HostConfig::default();
    set(&mut config, total);
    script_fixture(&config)
        .script(ops)
        .expect("exactly the charged bytes fit");
    set(&mut config, total - 1);
    assert_eq!(guest_err(script_fixture(&config).script(ops)), expected);
}

fn arg_cap(c: &mut HostConfig, n: usize) {
    c.max_import_arg_bytes = n;
}

fn embed_cap(c: &mut HostConfig, n: usize) {
    c.max_embed_bytes = n;
}

#[test]
fn import_arg_bytes_shared_across_do_tree() {
    // Charged: the entry's load "the script" (10) and two 100-byte narrations; `do`'s
    // description (12) and payload text; the callee's load (10) and two narrations. Each
    // script alone (210) is far under the cap, so the tree shares one budget.
    let narrations = json!({"repeat": [2, {"narrate": "x".repeat(100)}]});
    let ops = json!([narrations, do_script(&json!([narrations]))]);
    let total = 10 + 200 + SCRIPT.len() + payload_len(&json!([narrations])) + 10 + 200;
    assert_exact(arg_cap, total, &ops, "op 1: callee-failed(op 0.1: limit)");
}

#[test]
fn embed_bytes_shared_across_do_tree() {
    // Embedded: the entry payload key "the script" (10, since M4/13), the entry's load "the
    // script" (10) and two 100-byte queries; `do`'s description (12) and payload key (10); the
    // callee's load (10) and two queries.
    let loads = json!({"repeat": [2, {"load": "y".repeat(100)}]});
    let ops = json!([loads, do_script(&json!([loads]))]);
    let total = 10 + 10 + 200 + SCRIPT.len() + 10 + 10 + 200;
    assert_exact(embed_cap, total, &ops, "op 1: callee-failed(op 0.1: limit)");
}

#[test]
fn embed_bytes_count_every_payload_key() {
    // The entry payload key (10, since M4/13), the entry's load (10), `do`'s description (12),
    // all three payload keys (10 + 5 + 5), the callee's load (10). One byte less refuses the
    // callee's load, the last embedding; charging only one payload key would leave room for it.
    let ops = json!([{"do": [SCRIPT, {"the script": [], "a key": 1, "b key": 2}]}]);
    assert_exact(
        embed_cap,
        10 + 10 + 12 + 20 + 10,
        &ops,
        "op 0: callee-failed(host error: limit exceeded: this invocation would embed 62 bytes \
         of text, limit is 61)",
    );
}

#[test]
fn embed_bytes_count_outputs_load_queries() {
    // The entry payload key (10), the entry's load (10), `do` (12 + 10), the callee's load
    // (10), the `outputs.load` query (50), then the caller stores "missed: <query>" (58), a new
    // description.
    let query = "q".repeat(50);
    let ops = json!([do_script(&json!([])), {"outputs_load": [0, query]}]);
    assert_exact(embed_cap, 10 + 10 + 22 + 10 + 50 + 58, &ops, "op 1: limit");
}

#[test]
fn callee_store_counts_its_live_payload() {
    // While the callee runs, its own payload text counts with what it stores: a 101-byte
    // entry fits beside the payload only if both together are within the cap.
    let callee = json!([{"store": ["s", "x".repeat(98)]}]);
    let p = payload_len(&callee);
    let ops = json!([do_script(&callee)]);
    let set = |c: &mut HostConfig, n: usize| c.max_stored_bytes = n;
    assert_exact(set, p + 101, &ops, "op 0: callee-failed(op 0: limit)");
}

#[test]
fn exit_rejects_depth_mismatch() {
    let mut s = crate::imports::test_state(&HostConfig::default());
    let frame = s.ctx.enter(Outputs::new()).unwrap();
    s.push_scope("a callee".into(), 0);
    // Something left a layer behind on top of the callee's.
    let _stray = s.ctx.enter(Outputs::new()).unwrap();
    let depth = s.ctx.depth();
    let Err(err) = crate::dispatch::exit(&mut s, frame) else {
        panic!("a depth mismatch must fault");
    };
    assert_eq!(
        crate::exec::classify(&err),
        Some(ExecError::Host(format!(
            "do: context depth is {depth} after the callee, expected {}",
            depth - 1
        )))
    );
}

#[test]
fn registry_threshold_negative_zero() {
    // `-0.0 == 0.0`: a registry built with either threshold runs on an executor with the other.
    for (exec_score, registry_score) in [(0.0f32, -0.0f32), (-0.0, 0.0)] {
        let mut config = HostConfig::default();
        config.do_min_score = exec_score;
        let f = script_fixture(&config);
        config.do_min_score = registry_score;
        let registry = Arc::new(config.function_registry(f.embedder.clone()).unwrap());
        let module = f.module("echo");
        let (mut ctx, _frame, _) = two_layer_ctx_with(f.embedder.clone());
        f.exec
            .invoke(&mut ctx, &registry, &module, &Outputs::new())
            .unwrap();
    }
}

// --- M3/05b: binding additions from handoff M3-05a ------------------------------------------

/// How long a paused caller waits to be resumed before it gives up and goes on.
const WAIT: Duration = Duration::from_secs(5);

/// How long the test thread waits for a concurrent cache scenario. It never calls into the
/// cache or joins a worker itself ([`within`]), so even a deadlocked cache fails the test.
const DEADLINE: Duration = Duration::from_secs(10);

/// A pause in [`PreCache`]'s link hook: the **first** caller to reach `stage` (where it holds
/// no lock) reports on `paused`, then waits until [`LinkPause::resume`] or for [`WAIT`] at most.
struct LinkPause {
    paused: mpsc::Receiver<()>,
    resume: mpsc::Sender<()>,
    /// Set when the paused caller's wait ran out instead of being resumed.
    timed_out: Arc<AtomicBool>,
}

impl LinkPause {
    fn install(pres: &PreCache, stage: LinkStage) -> Self {
        let (paused_tx, paused) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel::<()>();
        let resume_rx = Mutex::new(resume_rx);
        let (first, timed_out) = (AtomicBool::new(true), Arc::new(AtomicBool::new(false)));
        let flag = Arc::clone(&timed_out);
        pres.set_link_hook(Arc::new(move |at| {
            if at == stage && first.swap(false, Ordering::SeqCst) {
                paused_tx.send(()).unwrap();
                let waited = resume_rx.lock().unwrap().recv_timeout(WAIT);
                if waited == Err(mpsc::RecvTimeoutError::Timeout) {
                    flag.store(true, Ordering::SeqCst);
                }
            }
        }));
        Self {
            paused,
            resume,
            timed_out,
        }
    }

    /// Waits (bounded) until the first caller has paused.
    fn wait_paused(&self) {
        self.paused
            .recv_timeout(WAIT)
            .expect("the first caller reaches the pause");
    }

    fn resume(&self) {
        // The paused caller may already have given up waiting.
        let _ = self.resume.send(());
    }

    fn timed_out(&self) -> bool {
        self.timed_out.load(Ordering::SeqCst)
    }
}

#[test]
fn component_cache_links_outside_the_lock() {
    // While one caller is paused in the middle of linking, or after linking and before it
    // re-locks, another caller looks up, links and inserts into the same cache. If the lock
    // were held at the pause, this caller would block until the pause ran out (`WAIT`) and
    // then hit the first caller's entry, or block for good (a deadlock fails at `DEADLINE`).
    let f = Fixture::new(&HostConfig::default(), &[]);
    let (engine, module) = (f.exec.engine().engine().clone(), f.module("echo"));
    within(DEADLINE, move || {
        for stage in [LinkStage::Linking, LinkStage::Linked] {
            let pres = PreCache::new(8);
            let pause = LinkPause::install(&pres, stage);
            std::thread::scope(|scope| {
                let first = scope.spawn(|| pres.get(&engine, &module).map(drop));
                pause.wait_paused();
                pres.get(&engine, &module).unwrap();
                let second_linked = (pres.links(), pres.kept_existing());
                pause.resume();
                first.join().unwrap().unwrap();
                assert!(
                    !pause.timed_out(),
                    "{stage:?}: the second caller waited for the paused one: the lock is held"
                );
                assert_eq!(
                    second_linked,
                    (2, 0),
                    "{stage:?}: the second caller inserted"
                );
            });
            // The first caller re-locked, found the second one's entry and kept it.
            assert_eq!((pres.kept_existing(), pres.len()), (1, 1), "{stage:?}");
            pres.get(&engine, &module).unwrap();
            assert_eq!(pres.links(), 2, "{stage:?}: later uses hit the kept entry");
        }
    });
}

#[test]
fn component_cache_poisoned_during_concurrent_use_recovers() {
    let f = script_fixture(&HostConfig::default());
    let module = f.module("echo");
    let (pres, engine) = (Arc::clone(f.exec.pres()), f.exec.engine().engine().clone());
    let digest = module.digest();
    within(DEADLINE, move || {
        let pause = LinkPause::install(&pres, LinkStage::Linked);
        std::thread::scope(|scope| {
            let user = scope.spawn(|| pres.get(&engine, &module).map(drop));
            // While that user is between linking and re-locking, another thread panics
            // holding the lock.
            pause.wait_paused();
            pres.poison();
            pause.resume();
            user.join().unwrap().unwrap();
        });
        assert!(
            !pause.timed_out(),
            "the user was still paused when the lock was poisoned"
        );
    });
    let (pres, engine) = (f.exec.pres(), f.exec.engine().engine());
    assert!(pres.contains(&digest));
    // Later users on several threads: cached lookups, new links and whole invocations.
    std::thread::scope(|scope| {
        let users: Vec<_> = ["sum", "double", "script", "fanout"]
            .into_iter()
            .map(|package| {
                let f = &f;
                scope.spawn(move || {
                    f.run("echo", &Outputs::new()).unwrap();
                    pres.get(engine, &f.module(package)).map(drop).unwrap();
                })
            })
            .collect();
        for user in users {
            user.join().unwrap();
        }
    });
    assert_eq!(pres.len(), 5);
}

#[test]
fn unrecognised_callee_instantiation_error_aborts() {
    // Recognised: the host's own count check refuses a callee recoverably, before
    // instantiating it (`do_instances_are_bounded_by_max_instances`). Unrecognised: with that
    // check skipped, wasmtime's own count error (untyped) stops the callee; it is no longer
    // passed off as a recoverable `limit` but aborts the invocation (D31).
    let mut f = Fixture::new(
        &HostConfig::default(),
        &[("double the given number", "double")],
    );
    f.exec.hooks.skip_count_check = true;
    match f.run("fanout", &Outputs::new()) {
        Err(ExecError::Instantiate(msg)) => assert!(msg.contains("count"), "{msg}"),
        other => panic!("expected ExecError::Instantiate, got {other:?}"),
    }
}

#[test]
fn callee_instantiation_keeps_typed_errors() {
    // The other half of the catch-all: a typed failure while instantiating a callee (here the
    // total-memory cap refusing the callee's initial memory) keeps its D31 variant.
    let mut config = HostConfig::default();
    config.max_total_memory_bytes = 5 * 1024 * 1024;
    let f = Fixture::new(&config, &[("double the given number", "double")]);
    assert_eq!(
        f.run("fanout", &Outputs::new()).unwrap_err(),
        ExecError::ResourceLimit("total linear memory")
    );
}

#[test]
fn memory_and_table_counts_are_refused_recoverably() {
    type Set = fn(&mut HostConfig);
    // Each count binding on its own (the others are far above it) is the host's recoverable
    // refusal, never wasmtime's untyped count error (which would abort as `Instantiate`).
    // Each case needs an executor of its own (the limits are its config), so compiles of its own.
    let cases: [(&str, Set); 2] = [
        ("memories", |c| c.max_memories = 20),
        ("tables", |c| c.max_tables = 40),
    ];
    for (what, set) in cases {
        let mut config = HostConfig::default();
        set(&mut config);
        config.validate().unwrap();
        let f = Fixture::new(&config, &[("double the given number", "double")]);
        let inv = f
            .run("fanout", &Outputs::new())
            .unwrap_or_else(|e| panic!("{what}: {e:?}"));
        let report = &inv.narration.last().unwrap().text;
        let footprint = f.module("double").footprint();
        let guests = match what {
            "memories" => config.max_memories / footprint.memories,
            _ => config.max_tables / footprint.tables,
        };
        assert_eq!(
            report,
            &format!(
                "{} calls, then host error: limit exceeded: cannot instantiate the callee: \
                 instance, memory or table count limit",
                guests - 1
            ),
            "{what}"
        );
        assert!(inv.stats.instances < config.max_instances, "{what}");
    }
}

#[test]
fn footprint_matches_the_measured_counts() {
    // Instances, memories and tables as wasmtime counts them: the smallest limits under which
    // each guest instantiates in a fresh store.
    let f = script_fixture(&HostConfig::default());
    for package in ["echo", "script", "double", "self-recurse"] {
        let footprint = f.module(package).footprint();
        assert_eq!(
            footprint.instances,
            min_count(&f, package, true),
            "{package}"
        );
        assert_eq!(
            footprint.memories,
            min_count(&f, package, false),
            "{package}"
        );
        assert_eq!(footprint.tables, min_tables(&f, package), "{package}");
        assert_eq!(footprint.instances, crate::GUEST_INSTANCES, "{package}");
        assert_eq!(footprint.memories, crate::GUEST_MEMORIES, "{package}");
    }
    let compiles = f.exec.engine().compiles.load(Ordering::SeqCst);
    assert_eq!(
        compiles, 4,
        "each package compiled once, the registered script included"
    );
    let hand = CacheModule::compile(f.exec.engine(), &super::good_run_wat()).unwrap();
    let footprint = hand.footprint();
    assert_eq!(
        (footprint.instances, footprint.memories, footprint.tables),
        (1, 1, 0)
    );
}

#[test]
fn uncountable_components_are_rejected() {
    // A nested component (instantiated any number of times) and a lower of a function the
    // component lifts itself (wasmtime adds a hidden adapter instance) cannot be counted.
    let run = r#"(core module $m
            (memory (export "mem") 1)
            (func (export "run") (result i32) unreachable)
            (func (export "f")))
        (core instance $i (instantiate $m))
        (alias core export $i "mem" (core memory $mem))
        (func (export "run") (result (result (error string)))
            (canon lift (core func $i "run") (memory $mem)))"#;
    let nested = format!("(component (component $inner) (instance (instantiate $inner)) {run})");
    let adapter = format!(
        r#"(component {run}
            (func $f (canon lift (core func $i "f")))
            (core func $g (canon lower (func $f)))
            (core module $n (import "x" "g" (func)))
            (core instance (instantiate $n (with "x" (instance (export "g" (func $g)))))))"#
    );
    let engine = super::engine();
    for (what, wat) in [("nested", nested), ("adapter", adapter)] {
        let wasm = wat::parse_str(&wat).unwrap_or_else(|e| panic!("{what}: {e}"));
        match CacheModule::compile(&engine, &wasm) {
            Err(HostError::UncountableComponent) => {}
            other => panic!("{what}: expected UncountableComponent, got {other:?}"),
        }
    }
}

/// Smallest table count limit under which `package` instantiates in a fresh store.
fn min_tables(f: &Fixture, package: &str) -> u32 {
    let engine = f.exec.engine().engine();
    let module = f.module(package);
    let pre = crate::exec::linker(engine, &module)
        .unwrap()
        .instantiate_pre(module.component())
        .unwrap();
    (1..=64)
        .find(|&n| {
            let mut config = HostConfig::default();
            config.max_tables = n;
            let mut store = wasmtime::Store::new(engine, crate::imports::test_state(&config));
            store.limiter(|s| &mut s.limiter);
            store.set_fuel(u64::MAX).unwrap();
            store.set_epoch_deadline(u64::MAX / 2);
            pre.instantiate(&mut store).is_ok()
        })
        .unwrap_or_else(|| panic!("{package} does not instantiate"))
}

/// A state with `max_returned_bytes` = `budget` and a live `outputs` handle over 8 x 100 KB
/// values ("big value 0" … "big value 7").
fn big_outputs(budget: usize) -> (crate::imports::HostState, u32) {
    let mut config = HostConfig::default();
    config.max_returned_bytes = budget;
    let mut s = crate::imports::test_state(&config);
    let big: Outputs = (0..8)
        .map(|i| (format!("big value {i}"), json!("x".repeat(100_000))))
        .collect();
    let layer = arc_core::Layer::from_map(s.ctx.embedder().as_ref(), big).unwrap();
    let rep = s.push_outputs(layer).unwrap();
    (s, rep)
}

fn handle(rep: u32) -> wasmtime::component::Resource<OutputsRep> {
    wasmtime::component::Resource::new_own(rep)
}

fn assert_limit<T: std::fmt::Debug>(r: &Result<T, crate::imports::WitError>) {
    assert!(
        matches!(r, Err(crate::imports::WitError::Limit(_))),
        "{r:?}"
    );
}

#[test]
fn outputs_reads_serialise_only_within_the_returned_budget() {
    // Creating the handle serialises nothing; a refused read stops at the budget and uses it
    // up, so a later read, however small, is refused at its first write.
    let (mut s, rep) = big_outputs(10_000);
    assert_eq!(
        s.serialised_bytes, 0,
        "creating the handle serialises nothing"
    );
    assert_limit(&HostOutputs::to_json(&mut s, handle(rep)).unwrap());
    assert!(s.serialised_bytes <= 10_000, "{}", s.serialised_bytes);
    let after_refusal = s.serialised_bytes;
    let small = outputs(&[("a small value", json!([1, 2, 3]))]);
    let layer = arc_core::Layer::from_map(s.ctx.embedder().as_ref(), small).unwrap();
    let small = s.push_outputs(layer).unwrap();
    assert_limit(&HostOutputs::to_json(&mut s, handle(small)).unwrap());
    assert_eq!(
        s.serialised_bytes, after_refusal,
        "nothing serialised once used up"
    );

    // Within the budget a value is returned whole and charged.
    let (mut s, _) = big_outputs(10_000);
    let layer = arc_core::Layer::from_map(s.ctx.embedder().as_ref(), small_set()).unwrap();
    let small = s.push_outputs(layer).unwrap();
    assert_eq!(
        HostOutputs::to_json(&mut s, handle(small))
            .unwrap()
            .unwrap(),
        r#"{"a small value":[1,2,3]}"#
    );
}

fn small_set() -> Outputs {
    outputs(&[("a small value", json!([1, 2, 3]))])
}

#[test]
fn refused_reads_in_a_loop_serialise_at_most_the_budget() {
    // A guest looping on refused reads (`to-json`, `get`, `outputs.load`, context `load`)
    // makes the host serialise at most `max_returned_bytes` in total, not per call.
    let budget = 150_000;
    let (mut s, rep) = big_outputs(budget);
    s.ctx
        .store("a big context value", json!("y".repeat(200_000)))
        .unwrap();
    for i in 0..300 {
        let d = format!("big value {}", i % 8);
        match i % 4 {
            0 => assert_limit(&HostOutputs::to_json(&mut s, handle(rep)).unwrap()),
            1 => assert_limit(&HostOutputs::get(&mut s, handle(rep), d).unwrap()),
            2 => assert_limit(&HostOutputs::load(&mut s, handle(rep), d).unwrap()),
            _ => assert_limit(
                &crate::bindings::arc::cache::host::Host::load(
                    &mut s,
                    "a big context value".into(),
                )
                .unwrap(),
            ),
        }
    }
    // The first `to-json` fits two 100 KB values, refuses the second and uses up the budget.
    assert!(s.serialised_bytes <= budget, "{}", s.serialised_bytes);
}

#[test]
fn callee_written_set_over_the_returned_budget_is_a_recoverable_limit() {
    // The `do` itself succeeds; reading the 1.2 MB written set back is refused with `limit`,
    // which reaches the caller as a host error (the script stops there).
    let mut config = HostConfig::default();
    config.max_returned_bytes = 1024 * 1024;
    let f = script_fixture(&config);
    let callee = json!([{"repeat": [3, {"store": ["big {i}", "x".repeat(400_000)]}]}]);
    assert_eq!(
        guest_err(f.script(&json!([do_script(&callee), {"to_json": 0}]))),
        "op 1: limit"
    );
    // Within the budget the same read succeeds.
    config.max_returned_bytes = 2 * 1024 * 1024;
    let f = script_fixture(&config);
    f.script(&json!([do_script(&callee), {"to_json": 0}]))
        .unwrap();
}

/// `FunctionRegistry::search` (D13, D41 b): the `k` closest by descending score, below the
/// `do` threshold too, one embedding per search, nothing embedded when empty.
#[test]
fn function_registry_search_top_k_ignores_threshold() {
    let mut config = HostConfig::default();
    config.do_min_score = 1.0;
    let f = Fixture::new(
        &config,
        &[
            ("say hello to the user", "double"),
            ("double the given number", "double"),
            ("double a given value twice", "double"),
        ],
    );
    assert!(f.registry.resolve("double a number").unwrap().is_none());
    let before = f.embedder.calls.load(Ordering::SeqCst);
    let hits = f.registry.search("double a number", 2).unwrap();
    assert_eq!(f.embedder.calls.load(Ordering::SeqCst), before + 1);
    assert_eq!(hits.len(), 2);
    assert!(hits[0].score >= hits[1].score);
    assert!(hits.iter().all(|h| h.score < 1.0));
    assert!(
        hits.iter().all(|h| h.description.starts_with("double")),
        "{:?}",
        hits.iter().map(|h| h.description).collect::<Vec<_>>()
    );
    assert_eq!(f.registry.search("double a number", 10).unwrap().len(), 3);
    assert!(f.registry.search("double a number", 0).unwrap().is_empty());
    let empty = Fixture::new(&config, &[]);
    assert!(empty.registry.search("anything", 3).unwrap().is_empty());
    assert_eq!(empty.embedder.calls.load(Ordering::SeqCst), 0);
}
