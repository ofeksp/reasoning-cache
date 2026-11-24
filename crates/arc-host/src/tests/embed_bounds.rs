//! Slice M5/02b2 (D60 e): embedding bounds inside guest `do`/`load`. The per-text cap
//! `max_embed_text_bytes` at every call site (A1), the per-invocation embedding time budget
//! `max_embed_time` (A2) and their validation (A4). All on the counting fake embedder, made slow
//! where time matters.

// `HostConfig` is `#[non_exhaustive]`; the tests set fields on a default one.
#![allow(clippy::field_reassign_with_default)]

use std::sync::Arc;
use std::time::Duration;

use arc_core::{Layer, Outputs};
use serde_json::json;
use wasmtime::component::Resource;

use super::invoke::{
    CountingEmbedder, DIM, assert_ctx_unchanged, entries, executor_with, module, outputs,
    two_layer_ctx_with,
};
use crate::bindings::arc::cache::host::{Host, HostOutputs};
use crate::exec::classify;
use crate::imports::{HostState, OutputsRep, WitError, test_state_embedder};
use crate::{
    CacheModule, ENTRY_FUNCTION, ExecError, Executor, HostConfig, HostError, NoPrimitives,
};

/// The per-text cap of these tests.
const CAP: usize = 40;

/// The description the registry of [`state`] resolves.
const CALLEE: &str = "the registered callee";

fn config() -> HostConfig {
    let mut c = HostConfig::default();
    c.max_embed_text_bytes = CAP;
    c
}

/// A text of exactly `len` bytes.
fn text(len: usize) -> String {
    "x".repeat(len)
}

/// A state whose context, registry and one `outputs` handle (rep returned) embed with one
/// counting embedder; the registry holds a hand-written module under [`CALLEE`].
fn state(config: &HostConfig) -> (HostState, Arc<CountingEmbedder>, u32) {
    let embedder = CountingEmbedder::new(DIM);
    let mut s = test_state_embedder(
        config,
        ENTRY_FUNCTION,
        Arc::new(NoPrimitives),
        embedder.clone(),
    );
    let exec = executor_with(config);
    let callee = CacheModule::compile(exec.engine(), &super::good_run_wat()).unwrap();
    let mut registry = config.function_registry(embedder.clone()).unwrap();
    registry.register(CALLEE, Arc::new(callee)).unwrap();
    s.registry = Arc::new(registry);
    let written = outputs(&[("a written fact", json!(1))]);
    let layer = Layer::from_map(embedder.as_ref(), written).unwrap();
    let rep = s.push_outputs(layer).unwrap();
    (s, embedder, rep)
}

fn handle(rep: u32) -> Resource<OutputsRep> {
    Resource::new_own(rep)
}

/// The refusal names the per-text cap.
fn names_cap<T: std::fmt::Debug>(r: &Result<T, WitError>) {
    match r {
        Err(WitError::Limit(msg)) => {
            assert!(msg.contains("max_embed_text_bytes"), "{msg}");
            assert!(msg.contains(&(CAP + 1).to_string()), "{msg}");
        }
        other => panic!("expected limit naming max_embed_text_bytes, got {other:?}"),
    }
}

// A1: the per-text cap at every call site.

#[test]
fn load_query_is_capped_before_embedding() {
    let (mut s, embedder, _) = state(&config());
    let before = embedder.calls();
    names_cap(&Host::load(&mut s, text(CAP + 1)).unwrap());
    assert_eq!(embedder.calls(), before, "refused query was embedded");
    Host::load(&mut s, text(CAP)).unwrap().unwrap();
    assert_eq!(embedder.calls(), before + 1);
}

#[test]
fn outputs_load_query_is_capped_before_embedding() {
    let (mut s, embedder, rep) = state(&config());
    let before = embedder.calls();
    names_cap(&HostOutputs::load(&mut s, handle(rep), text(CAP + 1)).unwrap());
    assert_eq!(embedder.calls(), before, "refused query was embedded");
    HostOutputs::load(&mut s, handle(rep), text(CAP))
        .unwrap()
        .unwrap();
    assert_eq!(embedder.calls(), before + 1);
}

#[test]
fn store_description_is_capped_before_embedding() {
    let (mut s, embedder, _) = state(&config());
    let before = embedder.calls();
    names_cap(&Host::store(&mut s, text(CAP + 1), "1".into()).unwrap());
    assert_eq!(embedder.calls(), before, "refused description was embedded");
    Host::store(&mut s, text(CAP), "1".into()).unwrap().unwrap();
    assert_eq!(embedder.calls(), before + 1);
}

#[test]
fn do_description_is_capped_before_resolving() {
    let mut c = config();
    // A description longer than the cap that still resolves, were it embedded.
    c.max_embed_text_bytes = CALLEE.len() - 1;
    let (mut s, embedder, _) = state(&c);
    let before = embedder.calls();
    match crate::dispatch::prepare(&mut s, CALLEE, "{}").unwrap() {
        Err(WitError::Limit(msg)) => assert!(msg.contains("max_embed_text_bytes"), "{msg}"),
        other => panic!("expected limit, got {:?}", other.err()),
    }
    assert_eq!(embedder.calls(), before, "refused description was embedded");

    c.max_embed_text_bytes = CALLEE.len();
    let (mut s, embedder, _) = state(&c);
    let before = embedder.calls();
    let callee = crate::dispatch::prepare(&mut s, CALLEE, "{}").unwrap();
    assert!(callee.is_ok(), "{:?}", callee.err());
    assert_eq!(embedder.calls(), before + 1, "the resolve");
}

#[test]
fn do_payload_keys_are_capped_before_any_embedding() {
    let (mut s, embedder, _) = state(&config());
    let before = embedder.calls();
    // One key at the cap and one over: refused before the description is resolved.
    let payload = json!({ text(CAP): 1, text(CAP + 1): 2 }).to_string();
    names_cap(
        &crate::dispatch::prepare(&mut s, CALLEE, &payload)
            .unwrap()
            .map(drop),
    );
    assert_eq!(embedder.calls(), before, "nothing may be embedded");

    let payload = json!({ text(CAP): 1, "y".repeat(CAP): 2 }).to_string();
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap_or_else(|e| panic!("refused: {e:?}"));
    assert_eq!(embedder.calls(), before + 1, "the resolve");
    let frame = crate::dispatch::enter(&mut s, callee).unwrap();
    assert_eq!(
        embedder.calls(),
        before + 2,
        "one batched call for both keys"
    );
    crate::dispatch::exit(&mut s, frame).unwrap();
}

#[test]
fn entry_payload_keys_are_capped_before_embedding() {
    let exec = executor_with(&config());
    let echo = module(&exec, "echo");
    let embedder = CountingEmbedder::new(DIM);
    let (mut ctx, frame, root) = two_layer_ctx_with(embedder.clone());
    let outer = entries(&ctx);
    let registry = Arc::new(exec.config().function_registry(embedder.clone()).unwrap());
    let before = embedder.calls();
    let payload = outputs(&[(text(CAP + 1).as_str(), json!(1))]);
    let result = exec.invoke(&mut ctx, &registry, &echo, &payload);
    match &result {
        Err(ExecError::EntryPayload { limit, size, max }) => {
            assert_eq!(
                (*limit, *size, *max),
                ("max_embed_text_bytes", CAP + 1, CAP)
            );
        }
        other => panic!("expected EntryPayload, got {other:?}"),
    }
    assert_eq!(embedder.calls(), before, "refused payload was embedded");
    let payload = outputs(&[(text(CAP).as_str(), json!(1))]);
    exec.invoke(&mut ctx, &registry, &echo, &payload).unwrap();
    assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
}

// A2: the embedding time budget.

/// Longer than [`BUDGET`], so one slow call spends it.
const SLOW: Duration = Duration::from_millis(60);
const BUDGET: Duration = Duration::from_millis(50);

fn timed_config() -> HostConfig {
    let mut c = config();
    c.max_embed_time = BUDGET;
    c
}

/// One embedder call at a call site; `n` keeps texts distinct.
type Site = fn(&mut HostState, u32, usize) -> wasmtime::Result<()>;

fn site_load(s: &mut HostState, _: u32, n: usize) -> wasmtime::Result<()> {
    Host::load(s, format!("query {n}"))?.unwrap();
    Ok(())
}

fn site_outputs_load(s: &mut HostState, rep: u32, n: usize) -> wasmtime::Result<()> {
    HostOutputs::load(s, handle(rep), format!("query {n}"))?.unwrap();
    Ok(())
}

fn site_store(s: &mut HostState, _: u32, n: usize) -> wasmtime::Result<()> {
    Host::store(s, format!("new description {n}"), "1".into())?.unwrap();
    Ok(())
}

fn site_resolve(s: &mut HostState, _: u32, _: usize) -> wasmtime::Result<()> {
    if let Err(e) = crate::dispatch::prepare(s, CALLEE, "{}")? {
        panic!("refused: {e:?}");
    }
    Ok(())
}

const SITES: [(&str, Site); 4] = [
    ("load", site_load),
    ("outputs.load", site_outputs_load),
    ("store", site_store),
    ("do resolve", site_resolve),
];

/// The import aborted the invocation with the guest-caused `ResourceLimit` naming the budget.
fn spent(r: wasmtime::Result<()>, what: &str) {
    let e = r
        .err()
        .unwrap_or_else(|| panic!("{what}: expected an abort"));
    match classify(&e) {
        Some(ExecError::ResourceLimit(msg)) => assert!(msg.contains("max_embed_time"), "{msg}"),
        other => panic!("{what}: expected ResourceLimit, got {other:?} ({e})"),
    }
}

/// Each site is checked before it calls the embedder: once a slow `load` spent the budget,
/// it aborts without starting a call.
#[test]
fn every_site_checks_the_budget_before_embedding() {
    for (what, site) in SITES {
        let (mut s, embedder, rep) = state(&timed_config());
        embedder.set_delay(SLOW);
        site_load(&mut s, rep, 0).unwrap();
        embedder.set_delay(Duration::ZERO);
        assert!(s.stats().embed_time >= SLOW, "{what}: {:?}", s.stats());
        let before = embedder.calls();
        spent(site(&mut s, rep, 1), what);
        assert_eq!(embedder.calls(), before, "{what}: a call started");
    }
}

/// Each site's call counts: one slow call there spends the budget for a later `load`.
#[test]
fn every_site_charges_its_embedding_time() {
    for (what, site) in SITES {
        let (mut s, embedder, rep) = state(&timed_config());
        embedder.set_delay(SLOW);
        site(&mut s, rep, 0).unwrap_or_else(|e| panic!("{what}: {e}"));
        embedder.set_delay(Duration::ZERO);
        assert!(s.stats().embed_time >= SLOW, "{what}: {:?}", s.stats());
        let before = embedder.calls();
        spent(site_load(&mut s, rep, 1), what);
        assert_eq!(embedder.calls(), before, "{what}: a call started");
    }
}

/// The batched key call of `do` is checked and charged too.
#[test]
fn do_payload_keys_check_and_charge_the_budget() {
    let payload = json!({"a payload key": 1, "another payload key": 2}).to_string();
    // Checked: spent by a slow load between the resolve and the key call.
    let (mut s, embedder, rep) = state(&timed_config());
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap();
    embedder.set_delay(SLOW);
    site_load(&mut s, rep, 0).unwrap();
    embedder.set_delay(Duration::ZERO);
    let before = embedder.calls();
    spent(crate::dispatch::enter(&mut s, callee).map(drop), "do keys");
    assert_eq!(embedder.calls(), before, "the key call started");

    // Charged: a slow key call spends it for a later load.
    let (mut s, embedder, rep) = state(&timed_config());
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap();
    embedder.set_delay(SLOW);
    let frame = crate::dispatch::enter(&mut s, callee).unwrap();
    embedder.set_delay(Duration::ZERO);
    assert!(s.stats().embed_time >= SLOW, "{:?}", s.stats());
    crate::dispatch::exit(&mut s, frame).unwrap();
    spent(site_load(&mut s, rep, 1), "after do keys");
}

/// An overwrite embeds nothing, so a spent budget does not refuse it.
#[test]
fn store_overwrite_needs_no_budget() {
    let (mut s, embedder, rep) = state(&timed_config());
    site_store(&mut s, rep, 0).unwrap();
    embedder.set_delay(SLOW);
    site_load(&mut s, rep, 0).unwrap();
    embedder.set_delay(Duration::ZERO);
    let before = embedder.calls();
    Host::store(&mut s, "new description 0".into(), "2".into())
        .unwrap()
        .unwrap();
    assert_eq!(embedder.calls(), before);
    spent(site_store(&mut s, rep, 1), "a new description");
}

/// The script guest's description in [`do_tree`].
const SCRIPT: &str = "run a script";

/// Runs the `script` guest as the entry function with a `do` of itself whose script makes 20
/// loads, on an embedder that sleeps `delay` per call, and returns the result and the number of
/// embedder calls the guest started (the entry payload's one key call is the caller's).
fn do_tree(exec: &Executor, delay: Duration) -> (Result<crate::Invocation, ExecError>, usize) {
    let embedder = CountingEmbedder::new(DIM);
    let mut registry = exec.config().function_registry(embedder.clone()).unwrap();
    registry
        .register(SCRIPT, Arc::new(module(exec, "script")))
        .unwrap();
    let registry = Arc::new(registry);
    let (mut ctx, frame, root) = two_layer_ctx_with(embedder.clone());
    let outer = entries(&ctx);
    let inner = json!([{"repeat": [20, {"load": "query {i}"}]}]);
    let script = json!([{"do": [SCRIPT, {"the script": inner}]}]);
    let payload: Outputs = outputs(&[("the script", script)]);
    let entry = module(exec, "script");
    embedder.set_delay(delay);
    let before = embedder.calls();
    let result = exec.invoke(&mut ctx, &registry, &entry, &payload);
    let started = embedder.calls() - before - 1;
    embedder.set_delay(Duration::ZERO);
    assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
    (result, started)
}

/// A2: the budget is spent across several calls of a `do` tree (the entry's load, the `do`
/// resolve and key call, the callee's loads); the invocation then fails with the guest-caused
/// `ResourceLimit` (fed back by arc-build's `run_feedback`) and no further call starts.
#[test]
fn embed_time_is_shared_by_the_do_tree() {
    let delay = Duration::from_millis(30);
    let budget = Duration::from_millis(100);
    let mut c = HostConfig::default();
    c.max_embed_time = budget;
    let exec = executor_with(&c);
    let (result, started) = do_tree(&exec, delay);
    match &result {
        Err(ExecError::ResourceLimit(msg)) => assert!(msg.contains("max_embed_time"), "{msg}"),
        other => panic!("expected ResourceLimit, got {other:?}"),
    }
    // Each call takes at least `delay` and none starts once `budget` is spent, so at most
    // ceil(budget / delay) start: the entry's load, the resolve, the key call and the callee's
    // load of its script.
    let most = budget.as_millis().div_ceil(delay.as_millis());
    assert!(started <= usize::try_from(most).unwrap(), "{started} calls");
    assert!(
        started >= 2,
        "{started} calls: the budget was spent across the tree"
    );

    // Control: with the default budget the same tree runs every call.
    let exec = executor_with(&HostConfig::default());
    let (result, started) = do_tree(&exec, Duration::ZERO);
    let inv = result.unwrap();
    assert_eq!(started, 4 + 20);
    assert!(inv.stats.embed_time > Duration::ZERO, "{:?}", inv.stats);
}

// A4: validation and defaults.

#[test]
fn embed_bounds_are_validated() {
    let d = HostConfig::default();
    assert_eq!(d.max_embed_text_bytes, 2000);
    assert_eq!(d.max_embed_time, Duration::from_secs(60));
    // Unchanged by this slice (D60 e).
    assert_eq!(d.max_embed_calls, 4096);
    assert_eq!(d.max_embed_bytes, 16 * 1024 * 1024);
    assert_eq!(d.max_embedding_memory_bytes, 64 * 1024 * 1024);
    let field = |f: &dyn Fn(&mut HostConfig)| {
        let mut c = HostConfig::default();
        f(&mut c);
        match c.validate() {
            Err(HostError::InvalidConfig { field, problem }) => (field, problem),
            other => panic!("expected InvalidConfig, got {other:?}"),
        }
    };
    assert_eq!(
        field(&|c| c.max_embed_text_bytes = 0),
        ("max_embed_text_bytes", "must not be zero")
    );
    assert_eq!(
        field(&|c| c.max_embed_time = Duration::ZERO),
        ("max_embed_time", "must not be zero")
    );
    let mut c = HostConfig::default();
    c.max_embed_text_bytes = 1;
    c.max_embed_time = Duration::from_nanos(1);
    c.validate().unwrap();
}
