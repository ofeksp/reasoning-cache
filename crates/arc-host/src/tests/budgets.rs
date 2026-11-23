//! Slice M4/13 (D51): host import budgets from the cross-vendor review (M1-triage group 2,
//! M3-triage group 1): returned descriptions charged with their value (A2), refused primitive
//! replies use their budget up (B1, B2), `outputs.get`'s text limit (C1), entry-payload
//! admission (D1, D2) and the embedding memory cap (E1).

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use arc_core::{Layer, Outputs, Value};
use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};
use serde_json::json;
use wasmtime::component::Resource;

use super::invoke::{DIM, assert_ctx_unchanged, entries, module, outputs, two_layer_ctx_with};
use crate::bindings::arc::cache::host::{Host, HostOutputs};
use crate::imports::{HostState, OutputsRep, WitError, test_state, test_state_with};
use crate::{ENTRY_FUNCTION, ExecError, Executor, FakePrimitives, HostConfig, PrimitiveCall};

fn limit<T: std::fmt::Debug>(r: &Result<T, WitError>) -> bool {
    matches!(r, Err(WitError::Limit(_)))
}

fn handle(rep: u32) -> Resource<OutputsRep> {
    Resource::new_own(rep)
}

// A. Returned descriptions (M1-triage m7).

/// A state whose context holds `description` → a 100-character string (102 JSON bytes), with
/// `max_returned_bytes` = `budget`.
fn loaded_state(budget: usize, description: &str) -> HostState {
    let mut config = HostConfig::default();
    config.max_returned_bytes = budget;
    let mut s = test_state(&config);
    s.ctx.store(description, json!("v".repeat(100))).unwrap();
    s
}

#[test]
fn load_charges_the_description_with_the_value() {
    let d = "the stored description";
    // Room for the value plus the description: returned, and both charged.
    let mut s = loaded_state(102 + d.len(), d);
    let hit = Host::load(&mut s, d.into()).unwrap().unwrap().unwrap();
    assert_eq!((hit.description.as_str(), hit.value.len()), (d, 102));
    assert_eq!(s.stats().returned_bytes, 102 + d.len());

    // Room for the value but not value plus description: refused, budget used up.
    let mut s = loaded_state(102 + d.len() - 1, d);
    assert!(limit(&Host::load(&mut s, d.into()).unwrap()));
    assert_eq!(s.stats().returned_bytes, 102 + d.len() - 1, "used up");
    // A later load is refused without serialising anything.
    let serialised = s.serialised_bytes;
    assert!(limit(&Host::load(&mut s, d.into()).unwrap()));
    assert_eq!(s.serialised_bytes, serialised, "nothing serialised");

    // Room for less than the description alone: the value is never serialised.
    let mut s = loaded_state(d.len() - 1, d);
    assert!(limit(&Host::load(&mut s, d.into()).unwrap()));
    assert_eq!(s.serialised_bytes, 0, "the value was not serialised");
    assert_eq!(s.stats().returned_bytes, d.len() - 1, "used up");
}

#[test]
fn outputs_load_charges_the_description_with_the_value() {
    let d = "the written description";
    let run = |budget: usize| {
        let mut config = HostConfig::default();
        config.max_returned_bytes = budget;
        let mut s = test_state(&config);
        let written = outputs(&[(d, json!("v".repeat(100)))]);
        let layer = Layer::from_map(s.ctx.embedder().as_ref(), written).unwrap();
        let rep = s.push_outputs(layer).unwrap();
        let first = HostOutputs::load(&mut s, handle(rep), d.into()).unwrap();
        let serialised = s.serialised_bytes;
        let second = HostOutputs::load(&mut s, handle(rep), d.into()).unwrap();
        (first, second, s.serialised_bytes - serialised, s.stats())
    };
    let (first, _, _, stats) = run(102 + d.len());
    let hit = first.unwrap().unwrap();
    assert_eq!((hit.description.as_str(), hit.value.len()), (d, 102));
    assert_eq!(stats.returned_bytes, 102 + d.len());

    let (first, second, later, stats) = run(102 + d.len() - 1);
    assert!(limit(&first));
    assert!(limit(&second));
    assert_eq!(later, 0, "the second load serialised nothing");
    assert_eq!(stats.returned_bytes, 102 + d.len() - 1);
}

// B. Primitive budgets (M3-triage M4, M5).

#[test]
fn refused_lm_reply_uses_the_returned_budget_up() {
    let mut config = HostConfig::default();
    config.max_returned_bytes = 10;
    let fake = Arc::new(FakePrimitives::new());
    for reply in ["123456", "12345", "1"] {
        fake.push_lm(Ok(reply.into()));
    }
    let mut s = test_state_with(&config, ENTRY_FUNCTION, fake.clone());
    assert_eq!(s.lm("a".into()).unwrap().unwrap(), "123456");
    // 6 + 5 > 10: refused, and the budget is used up.
    assert!(limit(&s.lm("b".into()).unwrap()));
    assert_eq!(s.stats().returned_bytes, 10);
    // So the next `lm` (with a 1-byte reply that would fit the 4 bytes left before) and any
    // other primitive are refused before the implementation is called.
    assert!(limit(&s.lm("c".into()).unwrap()));
    assert!(limit(&s.extract("t".into(), "d".into()).unwrap()));
    assert_eq!(
        fake.calls(),
        [
            PrimitiveCall::Lm { prompt: "a".into() },
            PrimitiveCall::Lm { prompt: "b".into() },
        ]
    );
}

#[test]
fn json_primitives_are_not_called_without_parse_room() {
    // No room at all: nothing is called.
    let mut config = HostConfig::default();
    config.max_parsed_json_bytes = 4;
    let fake = Arc::new(FakePrimitives::new());
    fake.push_extract(Ok("1".into()))
        .push_smart_convert(Ok("1".into()))
        .push_invoke_tool(Ok("1".into()));
    let mut s = test_state_with(&config, ENTRY_FUNCTION, fake.clone());
    // `"ab"` is 4 JSON bytes: a guest argument that uses the parse budget exactly.
    assert!(s.convert("\"ab\"".into(), "string".into()).unwrap().is_ok());
    assert_eq!(s.stats().parsed_json_bytes, 4);
    assert!(limit(&s.extract("t".into(), "d".into()).unwrap()));
    // `smart-convert`'s and `invoke-tool`'s own JSON arguments use the budget up exactly.
    config.max_parsed_json_bytes = 3;
    let mut s = test_state_with(&config, ENTRY_FUNCTION, fake.clone());
    assert!(limit(
        &s.smart_convert("\"x\"".into(), "integer".into()).unwrap()
    ));
    config.max_parsed_json_bytes = 2;
    let mut s = test_state_with(&config, ENTRY_FUNCTION, fake.clone());
    assert!(limit(&s.invoke_tool("tool".into(), "{}".into()).unwrap()));
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
    // `lm` returns text, not JSON: no parse room needed.
    fake.push_lm(Ok("ok".into()));
    assert_eq!(s.lm("p".into()).unwrap().unwrap(), "ok");
}

#[test]
fn reply_refused_by_the_parse_budget_uses_it_up() {
    let mut config = HostConfig::default();
    config.max_parsed_json_bytes = 5;
    let fake = Arc::new(FakePrimitives::new());
    fake.push_extract(Ok("[1,2,3]".into())) // 7 bytes: refused, budget used up
        .push_extract(Ok("1".into()));
    let mut s = test_state_with(&config, ENTRY_FUNCTION, fake.clone());
    assert!(limit(&s.extract("t".into(), "d1".into()).unwrap()));
    assert_eq!(s.stats().parsed_json_bytes, 5, "used up");
    assert!(limit(&s.extract("t".into(), "d2".into()).unwrap()));
    assert_eq!(fake.calls().len(), 1, "the second extract was not called");

    // With a little room the call is made: 1 byte left, a 1-byte reply is accepted.
    let mut config = HostConfig::default();
    config.max_parsed_json_bytes = 5;
    let fake = Arc::new(FakePrimitives::new());
    fake.push_extract(Ok("1234".into()))
        .push_extract(Ok("5".into()))
        .push_extract(Ok("6".into()));
    let mut s = test_state_with(&config, ENTRY_FUNCTION, fake.clone());
    assert_eq!(s.extract("t".into(), "a".into()).unwrap().unwrap(), "1234");
    assert_eq!(s.extract("t".into(), "b".into()).unwrap().unwrap(), "5");
    assert!(limit(&s.extract("t".into(), "c".into()).unwrap()));
    assert_eq!(fake.calls().len(), 2, "no room: the third is not called");
}

#[test]
fn refused_guest_argument_does_not_use_the_parse_budget_up() {
    let mut config = HostConfig::default();
    config.max_parsed_json_bytes = 10;
    let fake = Arc::new(FakePrimitives::new());
    fake.push_extract(Ok("1".into()));
    let mut s = test_state_with(&config, ENTRY_FUNCTION, fake.clone());
    // An 11-byte store value is refused by the parse budget, which stays at 0.
    assert!(limit(&s.store("d".into(), "\"123456789\"".into()).unwrap()));
    assert_eq!(s.stats().parsed_json_bytes, 0);
    assert_eq!(s.extract("t".into(), "d".into()).unwrap().unwrap(), "1");
}

#[test]
fn smart_convert_of_a_whole_float_to_boolean_calls_no_primitive() {
    // M3-triage m3 (F2): `convert` now succeeds, so the model is not asked.
    let fake = Arc::new(FakePrimitives::new());
    let mut s = test_state_with(&HostConfig::default(), ENTRY_FUNCTION, fake.clone());
    for (value, want) in [("1.0", "true"), ("0.0", "false"), ("-0.0", "false")] {
        let got = s.smart_convert(value.into(), "boolean".into()).unwrap();
        assert_eq!(got.unwrap(), want, "{value}");
    }
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

// C. `outputs.get` (M3-triage m1).

#[test]
fn outputs_get_with_a_description_over_the_text_limit_is_limit() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 8;
    let mut s = test_state(&config);
    let written = outputs(&[("a", json!(1))]);
    let layer = Layer::from_map(s.ctx.embedder().as_ref(), written).unwrap();
    let rep = s.push_outputs(layer).unwrap();
    assert!(limit(
        &HostOutputs::get(&mut s, handle(rep), "x".repeat(9)).unwrap()
    ));
    assert_eq!(
        HostOutputs::get(&mut s, handle(rep), "x".repeat(8))
            .unwrap()
            .unwrap(),
        None
    );
    assert_eq!(
        HostOutputs::get(&mut s, handle(rep), "a".into())
            .unwrap()
            .unwrap()
            .as_deref(),
        Some("1")
    );
}

// D, E. Entry-payload admission and the embedding memory cap (M3-triage M2, M1-triage M5).

/// A [`FakeEmbedder`] of any dimension that counts `embed` calls.
#[derive(Debug)]
struct Counting {
    inner: FakeEmbedder,
    calls: AtomicUsize,
}

impl Counting {
    fn new(dim: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: FakeEmbedder::new(dim).unwrap(),
            calls: AtomicUsize::new(0),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl Embedder for Counting {
    fn dim(&self) -> usize {
        self.inner.dim()
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.embed(texts)
    }
}

/// Invokes `echo` with `payload` under `config` in a two-layer context over a counting
/// embedder of dimension `dim`; checks that a refusal left the embedder untouched and the
/// context unchanged.
fn admit(config: &HostConfig, dim: usize, payload: &Outputs) -> Result<(), ExecError> {
    let exec = Executor::new(config).unwrap();
    let echo = module(&exec, "echo");
    let embedder = Counting::new(dim);
    let (mut ctx, frame, root) = two_layer_ctx_with(embedder.clone());
    let outer = entries(&ctx);
    let registry = Arc::new(
        config
            .function_registry(Arc::new(FakeEmbedder::new(DIM).unwrap()))
            .unwrap(),
    );
    let before = embedder.calls();
    let result = exec.invoke(&mut ctx, &registry, &echo, payload).map(|_| ());
    if result.is_err() {
        assert_eq!(embedder.calls(), before, "the embedder saw a call");
    }
    assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
    result
}

fn refused(config: &HostConfig, payload: &Outputs) -> (&'static str, usize, usize) {
    match admit(config, DIM, payload) {
        Err(ExecError::EntryPayload { limit, size, max }) => {
            let e = ExecError::EntryPayload { limit, size, max };
            let msg = e.to_string();
            assert!(
                msg.contains(limit) && msg.contains(&size.to_string()),
                "{msg}"
            );
            (limit, size, max)
        }
        other => panic!("expected EntryPayload, got {other:?}"),
    }
}

#[test]
fn entry_payload_over_max_json_bytes_is_refused() {
    let mut config = HostConfig::default();
    let fits = outputs(&[("k", json!("x".repeat(20)))]);
    let len = serde_json::to_string(&fits).unwrap().len();
    config.max_json_bytes = len;
    admit(&config, DIM, &fits).unwrap();
    config.max_json_bytes = len - 1;
    let (limit, size, max) = refused(&config, &fits);
    assert_eq!((limit, max), ("max_json_bytes", len - 1));
    assert!(size > max, "{size}");
    // The message never quotes the value.
    let e = admit(
        &config,
        DIM,
        &outputs(&[("k", json!("SECRET-VALUE-91".repeat(4)))]),
    )
    .unwrap_err();
    assert!(!e.to_string().contains("SECRET-VALUE-91"), "{e}");
}

#[test]
fn entry_payload_over_max_json_depth_is_refused() {
    let mut config = HostConfig::default();
    config.max_json_depth = 3;
    // The object is depth 1, so `[[1]]` makes 3 and `[[[1]]]` 4.
    admit(&config, DIM, &outputs(&[("k", json!([[1]]))])).unwrap();
    let (limit, size, max) = refused(&config, &outputs(&[("k", json!([[[1]]]))]));
    assert_eq!((limit, size, max), ("max_json_depth", 4, 3));
    let (limit, ..) = refused(&config, &outputs(&[("k", json!([[{}]]))]));
    assert_eq!(limit, "max_json_depth");
}

/// `[[[ … ]]]` nested `n` deep, built without recursion.
fn deep(n: usize) -> Value {
    let mut v = Value::Null;
    for _ in 0..n {
        v = Value::Array(vec![v]);
    }
    v
}

/// Drops a [`deep`] value without recursion.
fn dismantle(mut v: Value) {
    while let Value::Array(mut items) = v {
        v = items.pop().unwrap_or(Value::Null);
    }
}

#[test]
fn entry_payload_depth_check_is_stack_safe() {
    // Far deeper than serde_json's 128 levels: a recursive check or serialisation would
    // overflow this thread's stack before refusing.
    let mut payload = outputs(&[]);
    payload.insert("k".into(), deep(200_000));
    let (limit, size, max) = refused(&HostConfig::default(), &payload);
    assert_eq!((limit, size, max), ("max_json_depth", 65, 64));
    dismantle(payload.remove("k").unwrap());
}

#[test]
fn entry_payload_key_over_max_text_bytes_is_refused() {
    let mut config = HostConfig::default();
    config.max_text_bytes = 10;
    admit(&config, DIM, &outputs(&[(&"k".repeat(10), json!(1))])).unwrap();
    let (limit, size, max) = refused(&config, &outputs(&[(&"k".repeat(11), json!(1))]));
    assert_eq!((limit, size, max), ("max_text_bytes", 11, 10));
}

#[test]
fn entry_payload_keys_over_max_embed_calls_are_refused() {
    let mut config = HostConfig::default();
    config.max_embed_calls = 3;
    let keys = |n: usize| -> Outputs { (0..n).map(|i| (format!("key {i}"), json!(i))).collect() };
    admit(&config, DIM, &keys(3)).unwrap();
    let (limit, size, max) = refused(&config, &keys(4));
    assert_eq!((limit, size, max), ("max_embed_calls", 4, 3));
}

#[test]
fn entry_payload_keys_over_max_embed_bytes_are_refused() {
    let mut config = HostConfig::default();
    config.max_embed_bytes = 10;
    admit(
        &config,
        DIM,
        &outputs(&[("12345", json!(1)), ("67890", json!(2))]),
    )
    .unwrap();
    let (limit, size, max) = refused(
        &config,
        &outputs(&[("12345", json!(1)), ("678901", json!(2))]),
    );
    assert_eq!((limit, size, max), ("max_embed_bytes", 11, 10));
}

#[test]
fn entry_payload_keys_count_against_the_guests_embed_budget() {
    // `script` loads "the script" (one embed call), then runs `k` loads. With `max_embed_calls`
    // = M and a payload of n keys, the guest has exactly M − n embed calls.
    let (m, n) = (12usize, 4usize);
    let mut config = HostConfig::default();
    config.max_embed_calls = m;
    let exec = Executor::new(&config).unwrap();
    let script = module(&exec, "script");
    let registry = Arc::new(
        config
            .function_registry(Arc::new(FakeEmbedder::new(DIM).unwrap()))
            .unwrap(),
    );
    let run = |loads: usize| {
        let mut payload = outputs(&[("the script", json!([{"repeat": [loads, {"load": "x"}]}]))]);
        for i in 1..n {
            payload.insert(format!("extra input {i}"), json!(i));
        }
        let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let mut ctx = arc_core::Context::new(embedder, arc_core::ContextConfig::default()).unwrap();
        exec.invoke(&mut ctx, &registry, &script, &payload)
    };
    let inv = run(m - n - 1).unwrap();
    assert_eq!(inv.stats.embed_calls, m);
    let keys = "the script".len()
        + (1..n)
            .map(|i| format!("extra input {i}").len())
            .sum::<usize>();
    assert_eq!(
        inv.stats.embed_bytes,
        keys + "the script".len() + (m - n - 1)
    );
    match run(m - n) {
        Err(ExecError::Guest(msg)) => assert!(msg.ends_with("limit"), "{msg}"),
        other => panic!("expected the last load refused, got {other:?}"),
    }
}

#[test]
fn embedding_memory_cap_is_checked_first() {
    // 4096 calls x 768 dims x 4 bytes = 12 MiB: within the 64 MiB default.
    let config = HostConfig::default();
    assert_eq!(config.max_embedding_memory_bytes, 64 * 1024 * 1024);
    admit(&config, 768, &Outputs::new()).unwrap();
    // 4096 x 4097 x 4 is just over 64 MiB: refused before anything runs, with the numbers.
    let dim = 4097;
    let bytes = 4096 * dim * 4;
    match admit(&config, dim, &Outputs::new()) {
        Err(e @ ExecError::EmbeddingMemory { .. }) => {
            assert_eq!(
                e,
                ExecError::EmbeddingMemory {
                    dim,
                    max_embed_calls: 4096,
                    bytes,
                    max: 64 * 1024 * 1024,
                }
            );
            let msg = e.to_string();
            for n in [dim, 4096, bytes, 64 * 1024 * 1024] {
                assert!(msg.contains(&n.to_string()), "{msg}");
            }
        }
        other => panic!("expected EmbeddingMemory, got {other:?}"),
    }
    // Before the payload rules: a payload over `max_json_depth` still gets EmbeddingMemory.
    let deep_payload = outputs(&[("k", deep(100))]);
    assert!(matches!(
        admit(&config, dim, &deep_payload),
        Err(ExecError::EmbeddingMemory { .. })
    ));
    // Zero is rejected by `validate`.
    let mut zero = HostConfig::default();
    zero.max_embedding_memory_bytes = 0;
    assert!(zero.validate().is_err());
}

// Review round 1 (PR #96).

#[test]
fn embedding_memory_cap_boundary_and_overflow() {
    // Exactly 64 MiB (4096 dims x 4096 calls x 4 bytes) fits.
    admit(&HostConfig::default(), 4096, &Outputs::new()).unwrap();
    // An overflowing product counts as over the cap, even a usize::MAX one.
    let mut config = HostConfig::default();
    config.max_embed_calls = usize::MAX;
    config.max_embedding_memory_bytes = usize::MAX;
    match admit(&config, 1, &Outputs::new()) {
        Err(ExecError::EmbeddingMemory { bytes, .. }) => assert_eq!(bytes, usize::MAX),
        other => panic!("expected EmbeddingMemory, got {other:?}"),
    }
}

#[test]
fn entry_payload_nested_objects_count_toward_depth() {
    let mut config = HostConfig::default();
    config.max_json_depth = 3;
    admit(&config, DIM, &outputs(&[("k", json!({"a": {"b": 1}}))])).unwrap();
    let (limit, size, max) = refused(&config, &outputs(&[("k", json!({"a": {"b": {"c": 1}}}))]));
    assert_eq!((limit, size, max), ("max_json_depth", 4, 3));
    // Siblings deeper in a later object are found too.
    let mixed = json!({"a": 1, "b": [{"c": {}}]});
    let (limit, size, _) = refused(&config, &outputs(&[("k", mixed)]));
    assert_eq!((limit, size), ("max_json_depth", 4));
}

#[test]
fn wide_entry_payload_is_refused_by_its_minimum_length() {
    // 1 000 nulls take at least 5 001 bytes: refused by the pre-pass, measured in bytes.
    let mut config = HostConfig::default();
    config.max_json_bytes = 1000;
    let (limit, size, max) = refused(&config, &outputs(&[("k", json!(vec![Value::Null; 1000]))]));
    assert_eq!((limit, max), ("max_json_bytes", 1000));
    assert!(size > 1000, "{size}");
    // One byte of room under the exact length is refused by the counting check.
    let fits = outputs(&[("k", json!([1, 2, 3]))]);
    config.max_json_bytes = serde_json::to_string(&fits).unwrap().len() - 1;
    let (limit, size, max) = refused(&config, &fits);
    assert_eq!(limit, "max_json_bytes");
    assert!(size > max);
}

#[test]
fn call_admits_the_payload_before_resolving() {
    // One counting embedder for the registry and the context: a refused payload costs no
    // embedder call, whether the description would resolve or not.
    let mut config = HostConfig::default();
    config.max_text_bytes = 40;
    let exec = Executor::new(&config).unwrap();
    let embedder = Counting::new(DIM);
    let mut registry = config.function_registry(embedder.clone()).unwrap();
    registry
        .register("narrate the word echo", Arc::new(module(&exec, "echo")))
        .unwrap();
    let registry = Arc::new(registry);
    let mut ctx =
        arc_core::Context::new(embedder.clone(), arc_core::ContextConfig::default()).unwrap();
    let bad = outputs(&[(&"k".repeat(41), json!(1))]);
    for description in ["narrate the word echo", "zebra quantum harmonica"] {
        let before = embedder.calls();
        let r = exec.call(&mut ctx, &registry, description, &bad);
        assert!(matches!(r, Err(ExecError::EntryPayload { .. })), "{r:?}");
        assert_eq!(embedder.calls(), before, "{description}");
    }
    // Control: a good payload resolves (one embed) and runs.
    exec.call(
        &mut ctx,
        &registry,
        "narrate the word echo",
        &Outputs::new(),
    )
    .unwrap();
    assert_eq!(ctx.depth(), 1);
}

/// Runs `f` on a thread with a large stack (a deeply nested value is dropped recursively).
fn big_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn huge_borrowed_value_is_refused_without_serialising() {
    // A 16 MiB string with 4 KiB of room: refused by the pre-pass before serde sees it, and
    // the budget is used up.
    let mut s = loaded_state(4096, "the small description");
    s.ctx
        .store("enormous blob payload", json!("x".repeat(16 << 20)))
        .unwrap();
    assert!(limit(
        &Host::load(&mut s, "enormous blob payload".into()).unwrap()
    ));
    assert_eq!(s.serialised_bytes, 0, "serde never ran");
    assert_eq!(s.returned_stopped_at, Some(0));
    assert_eq!(s.stats().returned_bytes, 4096, "used up");
    // `outputs.get` and `outputs.to-json` too.
    let mut config = HostConfig::default();
    config.max_returned_bytes = 4096;
    let mut s = test_state(&config);
    let big = outputs(&[("blob", json!("x".repeat(1 << 20)))]);
    let layer = Layer::from_map(s.ctx.embedder().as_ref(), big).unwrap();
    let rep = s.push_outputs(layer).unwrap();
    assert!(limit(
        &HostOutputs::get(&mut s, handle(rep), "blob".into()).unwrap()
    ));
    assert!(limit(&HostOutputs::to_json(&mut s, handle(rep)).unwrap()));
    assert_eq!(s.serialised_bytes, 0);
}

#[test]
fn deeply_nested_borrowed_value_is_refused_without_recursion() {
    big_stack(|| {
        let config = HostConfig::default();
        let mut s = test_state(&config);
        s.ctx.store("deeply nested arrays", deep(200_000)).unwrap();
        let r = Host::load(&mut s, "deeply nested arrays".into()).unwrap();
        assert!(limit(&r), "{r:?}");
        assert_eq!(s.serialised_bytes, 0);
        // Too deep is not too long: the budget is not used up.
        assert_eq!(s.stats().returned_bytes, 0);
        let nested = outputs(&[("nested", deep(200_000))]);
        let layer = Layer::from_map(s.ctx.embedder().as_ref(), nested).unwrap();
        let rep = s.push_outputs(layer).unwrap();
        assert!(limit(
            &HostOutputs::get(&mut s, handle(rep), "nested".into()).unwrap()
        ));
        assert!(limit(&HostOutputs::to_json(&mut s, handle(rep)).unwrap()));
    });
}

#[test]
fn deeply_nested_root_value_is_refused_by_a_guest_load() {
    // The caller's root layer (trusted, never depth-checked on store) holds 200 000 nested
    // arrays; the guest's `load` gets `limit`, and the host neither recurses nor overflows.
    big_stack(|| {
        let config = HostConfig::default();
        let exec = Executor::new(&config).unwrap();
        let script = module(&exec, "script");
        let registry = Arc::new(
            config
                .function_registry(Arc::new(FakeEmbedder::new(DIM).unwrap()))
                .unwrap(),
        );
        let embedder = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let mut ctx = arc_core::Context::new(embedder, arc_core::ContextConfig::default()).unwrap();
        ctx.store("deeply nested arrays", deep(200_000)).unwrap();
        let payload = outputs(&[("the script", json!([{"load": "deeply nested arrays"}]))]);
        match exec.invoke(&mut ctx, &registry, &script, &payload) {
            Err(ExecError::Guest(msg)) => assert_eq!(msg, "op 0: limit"),
            other => panic!("expected the load refused, got {other:?}"),
        }
    });
}

// reviewer-tests (PR #96 round 2)
#[test]
fn reviewer_borrowed_value_depth_boundary() {
    // `load`, `outputs.get` and `outputs.to-json` return a value nested exactly
    // `max_json_depth` deep and refuse one level more (the value itself is level 1; inside
    // `to-json`'s object it is level 2).
    let mut config = HostConfig::default();
    config.max_json_depth = 3;
    let mut s = test_state(&config);
    s.ctx.store("depth three", deep(3)).unwrap();
    s.ctx.store("depth four", deep(4)).unwrap();
    let hit = Host::load(&mut s, "depth three".into())
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(hit.value, "[[[null]]]");
    assert!(limit(&Host::load(&mut s, "depth four".into()).unwrap()));
    let written = outputs(&[("two", deep(2)), ("three", deep(3))]);
    let layer = Layer::from_map(s.ctx.embedder().as_ref(), written).unwrap();
    let rep = s.push_outputs(layer).unwrap();
    assert_eq!(
        HostOutputs::get(&mut s, handle(rep), "three".into())
            .unwrap()
            .unwrap()
            .as_deref(),
        Some("[[[null]]]")
    );
    assert!(limit(&HostOutputs::to_json(&mut s, handle(rep)).unwrap()));
    let ok = outputs(&[("two", deep(2))]);
    let layer = Layer::from_map(s.ctx.embedder().as_ref(), ok).unwrap();
    let rep = s.push_outputs(layer).unwrap();
    assert_eq!(
        HostOutputs::to_json(&mut s, handle(rep)).unwrap().unwrap(),
        r#"{"two":[[null]]}"#
    );
}
