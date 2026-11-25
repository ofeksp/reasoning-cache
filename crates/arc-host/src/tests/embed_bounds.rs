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
fn spent<T>(r: wasmtime::Result<T>, what: &str) {
    let e = r
        .err()
        .unwrap_or_else(|| panic!("{what}: expected an abort"));
    match classify(&e) {
        Some(ExecError::ResourceLimit(msg)) => assert!(msg.contains("max_embed_time"), "{msg}"),
        other => panic!("{what}: expected ResourceLimit, got {other:?} ({e})"),
    }
}

/// Spends the budget of `s` with one slow `load`, which itself fails after its call (the
/// check after each call).
fn spend(s: &mut HostState, embedder: &CountingEmbedder, rep: u32) {
    embedder.set_delay(SLOW);
    spent(site_load(s, rep, 0), "the spending load");
    embedder.set_delay(Duration::ZERO);
    assert!(s.stats().embed_time >= SLOW, "{:?}", s.stats());
}

/// Each site is checked before it calls the embedder: once the budget is spent, it aborts
/// without starting a call.
#[test]
fn every_site_checks_the_budget_before_embedding() {
    for (what, site) in SITES {
        let (mut s, embedder, rep) = state(&timed_config());
        spend(&mut s, &embedder, rep);
        let before = embedder.calls();
        spent(site(&mut s, rep, 1), what);
        assert_eq!(embedder.calls(), before, "{what}: a call started");
    }
}

/// Each site's call counts, and is checked after it returns: one slow call there, over the
/// budget, fails the import itself, even with no later embedding (A2 amended).
#[test]
fn every_site_charges_and_checks_after_its_call() {
    for (what, site) in SITES {
        let (mut s, embedder, rep) = state(&timed_config());
        embedder.set_delay(SLOW);
        let before = embedder.calls();
        spent(site(&mut s, rep, 0), what);
        assert_eq!(embedder.calls(), before + 1, "{what}: the call ran");
        assert!(s.stats().embed_time >= SLOW, "{what}: {:?}", s.stats());
    }
}

/// Calls within the budget pass at every site, and their time adds up.
#[test]
fn calls_within_the_budget_pass() {
    let mut c = config();
    c.max_embed_time = Duration::from_secs(60);
    let (mut s, embedder, rep) = state(&c);
    embedder.set_delay(Duration::from_millis(5));
    for (n, (what, site)) in SITES.into_iter().enumerate() {
        site(&mut s, rep, n).unwrap_or_else(|e| panic!("{what}: {e}"));
    }
    assert!(
        s.stats().embed_time >= Duration::from_millis(20),
        "{:?}",
        s.stats()
    );
}

/// The `do` key embedding is checked before it starts and after it returns.
#[test]
fn do_payload_keys_check_and_charge_the_budget() {
    let payload = json!({"a payload key": 1, "another payload key": 2}).to_string();
    // Checked before: spent by a slow load between the resolve and the key call.
    let (mut s, embedder, rep) = state(&timed_config());
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap();
    spend(&mut s, &embedder, rep);
    let (before, depth) = (embedder.calls(), s.ctx.depth());
    spent(crate::dispatch::enter(&mut s, callee), "do keys");
    assert_eq!(embedder.calls(), before, "the key call started");
    assert_eq!(s.ctx.depth(), depth, "a frame was pushed");

    // Charged and checked after: a slow key call over the budget fails, pushing nothing.
    let (mut s, embedder, _) = state(&timed_config());
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap();
    embedder.set_delay(SLOW);
    let (before, depth) = (embedder.calls(), s.ctx.depth());
    spent(crate::dispatch::enter(&mut s, callee), "slow do keys");
    assert_eq!(embedder.calls(), before + 1);
    assert_eq!(s.ctx.depth(), depth, "a frame was pushed");
    assert!(s.stats().embed_time >= SLOW, "{:?}", s.stats());
}

/// The keys are embedded in chunks of at most `EMBED_CHUNK` texts, each checked before it
/// starts and after it returns, so no chunk starts once the budget is spent.
#[test]
fn do_payload_keys_are_bounded_per_chunk() {
    let chunk = crate::imports::EMBED_CHUNK;
    assert_eq!(chunk, 8);
    let mut c = config();
    let delay = Duration::from_millis(60);
    // Spent by the third chunk of four.
    c.max_embed_time = Duration::from_millis(150);
    let (mut s, embedder, _) = state(&c);
    let payload: serde_json::Map<String, serde_json::Value> = (0..4 * chunk)
        .map(|i| (format!("key {i}"), json!(i)))
        .collect();
    let payload = serde_json::Value::Object(payload).to_string();
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap();
    embedder.set_delay(delay);
    let (before, texts, depth) = (embedder.calls(), embedder.texts().len(), s.ctx.depth());
    spent(crate::dispatch::enter(&mut s, callee), "four chunks");
    // Each call sleeps at least `delay`, so the budget is spent by the third call at the
    // latest (sooner on a loaded machine); the fourth never starts.
    let calls = embedder.calls() - before;
    assert!(
        (1..=3).contains(&calls),
        "{calls} calls: the fourth chunk started"
    );
    assert_eq!(
        embedder.texts().len() - texts,
        calls * chunk,
        "calls of {chunk} texts"
    );
    assert_eq!(s.ctx.depth(), depth, "a frame was pushed");
    let at_least = delay * u32::try_from(calls).unwrap();
    assert!(s.stats().embed_time >= at_least, "{:?}", s.stats());

    // Within the budget, a payload over one arc-core batch is embedded whole, in chunks.
    let (mut s, embedder, _) = state(&config());
    let keys = arc_core::MAX_EMBED_BATCH + 1;
    let payload: serde_json::Map<String, serde_json::Value> =
        (0..keys).map(|i| (format!("key {i}"), json!(i))).collect();
    let payload = serde_json::Value::Object(payload).to_string();
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap();
    let before = embedder.calls();
    let frame = crate::dispatch::enter(&mut s, callee).unwrap();
    assert_eq!(s.ctx.top().len(), keys);
    assert_eq!(embedder.calls() - before, keys.div_ceil(chunk));
    crate::dispatch::exit(&mut s, frame).unwrap();
}

/// An empty payload embeds nothing, so a spent budget does not stop the callee entering.
#[test]
fn an_empty_payload_do_needs_no_budget_to_enter() {
    let (mut s, embedder, rep) = state(&timed_config());
    let callee = crate::dispatch::prepare(&mut s, CALLEE, "{}")
        .unwrap()
        .unwrap();
    spend(&mut s, &embedder, rep);
    let before = embedder.calls();
    let frame = crate::dispatch::enter(&mut s, callee).expect("no embedding time needed");
    assert_eq!(embedder.calls(), before);
    crate::dispatch::exit(&mut s, frame).unwrap();
}

/// A resolve in an empty registry makes no embedder call, so it neither needs nor uses
/// embedding time: the guest gets `not-found`, not an abort.
#[test]
fn an_empty_registry_miss_needs_no_budget() {
    let mut c = config();
    c.max_embed_time = Duration::from_nanos(1);
    let embedder = CountingEmbedder::new(DIM);
    let mut s = test_state_embedder(&c, ENTRY_FUNCTION, Arc::new(NoPrimitives), embedder.clone());
    for _ in 0..3 {
        let missed = crate::dispatch::prepare(&mut s, CALLEE, "{}").unwrap();
        assert!(
            matches!(missed, Err(WitError::NotFound(_))),
            "{:?}",
            missed.err()
        );
    }
    assert_eq!(s.stats().embed_time, Duration::ZERO);
    assert_eq!(embedder.calls(), 0);
    // Still `not-found` once the budget is spent.
    spent(site_load(&mut s, 0, 0), "a load over a 1 ns budget");
    let missed = crate::dispatch::prepare(&mut s, CALLEE, "{}").unwrap();
    assert!(
        matches!(missed, Err(WitError::NotFound(_))),
        "{:?}",
        missed.err()
    );
}

/// An overwrite embeds nothing, so a spent budget does not refuse it.
#[test]
fn store_overwrite_needs_no_budget() {
    let (mut s, embedder, rep) = state(&timed_config());
    site_store(&mut s, rep, 0).unwrap();
    spend(&mut s, &embedder, rep);
    let before = embedder.calls();
    Host::store(&mut s, "new description 0".into(), "2".into())
        .unwrap()
        .unwrap();
    assert_eq!(embedder.calls(), before);
    spent(site_store(&mut s, rep, 1), "a new description");
}

/// The script guest's description in the executor tests below.
const SCRIPT: &str = "run a script";

/// Runs the `script` guest as the entry function with `script` as "the script", its registry
/// holding the `script` guest under [`SCRIPT`], on one counting embedder that sleeps `delay`
/// in calls with a text containing "slow" (every call when `all_slow`). Returns the result and
/// the texts embedded during the invocation.
fn run_script(
    exec: &Executor,
    script: serde_json::Value,
    delay: Duration,
    all_slow: bool,
) -> (Result<crate::Invocation, ExecError>, Vec<String>) {
    run_payload(exec, &outputs(&[("the script", script)]), delay, all_slow)
}

/// As [`run_script`], with the whole entry payload given.
fn run_payload(
    exec: &Executor,
    payload: &Outputs,
    delay: Duration,
    all_slow: bool,
) -> (Result<crate::Invocation, ExecError>, Vec<String>) {
    let embedder = CountingEmbedder::new(DIM);
    let mut registry = exec.config().function_registry(embedder.clone()).unwrap();
    registry
        .register(SCRIPT, Arc::new(module(exec, "script")))
        .unwrap();
    let registry = Arc::new(registry);
    let (mut ctx, frame, root) = two_layer_ctx_with(embedder.clone());
    let outer = entries(&ctx);
    let entry = module(exec, "script");
    if !all_slow {
        embedder.set_slow_marker("slow");
    }
    embedder.set_delay(delay);
    let before = embedder.texts().len();
    let result = exec.invoke(&mut ctx, &registry, &entry, payload);
    let texts = embedder.texts().split_off(before);
    embedder.set_delay(Duration::ZERO);
    assert_ctx_unchanged(ctx, frame, &root, &outer, &result);
    (result, texts)
}

fn resource_limit(result: &Result<crate::Invocation, ExecError>) {
    match result {
        Err(ExecError::ResourceLimit(msg)) => assert!(msg.contains("max_embed_time"), "{msg}"),
        other => panic!("expected ResourceLimit, got {other:?}"),
    }
}

/// A2: one budget for the whole `do` tree. The caller's slow `load` uses most of it; the
/// callee's first slow `load` then passes it and fails the invocation with the guest-caused
/// `ResourceLimit` (fed back by arc-build's `run_feedback`), so its later loads never start.
/// A budget reset per callee would let the run succeed.
#[test]
fn embed_time_is_shared_by_the_do_tree() {
    let delay = Duration::from_millis(100);
    let callee = json!([{"repeat": [3, {"load": "slow callee query {i}"}]}]);
    let script = json!([
        {"load": "slow caller query"},
        {"do": [SCRIPT, {"the script": callee}]},
    ]);
    let mut c = HostConfig::default();
    c.max_embed_time = Duration::from_millis(150);
    let (result, texts) = run_script(&executor_with(&c), script.clone(), delay, false);
    resource_limit(&result);
    let slow: Vec<&String> = texts.iter().filter(|t| t.contains("slow")).collect();
    assert_eq!(
        slow,
        ["slow caller query", "slow callee query 0"],
        "{texts:?}"
    );

    // Control: with the default budget the same tree runs every call.
    let exec = executor_with(&HostConfig::default());
    let (result, texts) = run_script(&exec, script, delay, false);
    let inv = result.unwrap();
    assert_eq!(texts.iter().filter(|t| t.contains("slow")).count(), 4);
    assert!(inv.stats.embed_time >= 4 * delay, "{:?}", inv.stats);
}

/// A2 (amended): an invocation whose last embedding passed the budget fails, though no call
/// follows it: the script's only op is one slow `load`.
#[test]
fn an_over_budget_last_call_fails_the_invocation() {
    let script = json!([{"load": "slow query"}]);
    let mut c = HostConfig::default();
    c.max_embed_time = BUDGET;
    let (result, texts) = run_script(&executor_with(&c), script.clone(), SLOW, false);
    resource_limit(&result);
    // The entry payload's key call, the guest's load of its script, then the slow load.
    assert_eq!(texts, ["the script", "the script", "slow query"]);

    // Control: under the budget the same run succeeds.
    let mut c = HostConfig::default();
    c.max_embed_time = 4 * SLOW;
    let (result, _) = run_script(&executor_with(&c), script, SLOW, false);
    result.unwrap();
}

/// The entry payload's keys are embedded in calls of at most `EMBED_CHUNK` texts within
/// `max_embed_time` too (D60 e): the invocation fails before the guest runs, after three of
/// four chunks, with the caller's context unchanged.
#[test]
fn entry_payload_keys_are_metered_per_chunk() {
    let chunk = crate::imports::EMBED_CHUNK;
    let mut payload = outputs(&[("the script", json!([]))]);
    payload.extend((1..4 * chunk).map(|i| (format!("key {i}"), json!(i))));
    let mut c = HostConfig::default();
    c.max_embed_time = Duration::from_millis(150);
    let (result, texts) = run_payload(&executor_with(&c), &payload, SLOW, true);
    resource_limit(&result);
    // Three chunks of keys, and the guest never ran (it would load "the script").
    // At most three calls (each sleeps at least `SLOW`, so 150 ms is spent by the third),
    // each of `chunk` texts; the fourth never starts.
    assert!(
        [chunk, 2 * chunk, 3 * chunk].contains(&texts.len()),
        "the fourth chunk started, or calls were not chunked: {texts:?}"
    );

    // Within the budget the same payload runs, and its time is in the stats.
    let (result, _) = run_payload(&executor_with(&HostConfig::default()), &payload, SLOW, true);
    let inv = result.unwrap();
    assert!(inv.stats.embed_time >= 4 * SLOW, "{:?}", inv.stats);
}

/// The entry payload's key time and the guest's embedding share one budget: a slow entry key
/// and one slow guest `load`, each under the budget alone, fail the invocation together.
#[test]
fn entry_payload_time_counts_toward_the_guest_budget() {
    let payload = outputs(&[
        ("the script", json!([{"load": "slow query"}])),
        ("a slow entry key", json!(1)),
    ]);
    let mut c = HostConfig::default();
    c.max_embed_time = Duration::from_millis(150);
    let (result, texts) = run_payload(
        &executor_with(&c),
        &payload,
        Duration::from_millis(100),
        false,
    );
    resource_limit(&result);
    assert_eq!(
        texts.last().map(String::as_str),
        Some("slow query"),
        "{texts:?}"
    );
}

/// An embedder failure in the call that also crosses the budget is the embedder's error (a
/// host fault), not the guest-caused `ResourceLimit`.
#[test]
fn an_embedder_error_crossing_the_budget_is_a_host_fault() {
    let payload = json!({"a payload key": 1}).to_string();
    let (mut s, embedder, _) = state(&timed_config());
    let callee = crate::dispatch::prepare(&mut s, CALLEE, &payload)
        .unwrap()
        .unwrap();
    embedder.set_delay(SLOW);
    embedder.set(CountingEmbedder::FAIL);
    let Err(e) = crate::dispatch::enter(&mut s, callee) else {
        panic!("the embedder failed, so nothing may be entered");
    };
    embedder.set(CountingEmbedder::WORK);
    assert!(matches!(classify(&e), Some(ExecError::Host(_))), "{e}");
}

/// The per-text cap counts UTF-8 bytes, not characters (the 2000-byte default rests on
/// bytes).
#[test]
fn the_cap_counts_bytes_not_chars() {
    let two_byte = "\u{e9}";
    let (mut s, embedder, _) = state(&config());
    let before = embedder.calls();
    let over = two_byte.repeat(CAP / 2 + 1);
    assert_eq!((over.len(), over.chars().count()), (CAP + 2, CAP / 2 + 1));
    let refused = Host::load(&mut s, over.clone()).unwrap();
    assert!(
        matches!(&refused, Err(WitError::Limit(m)) if m.contains("max_embed_text_bytes")),
        "{refused:?}"
    );
    assert_eq!(embedder.calls(), before);
    Host::load(&mut s, two_byte.repeat(CAP / 2))
        .unwrap()
        .unwrap();

    // The entry payload's keys likewise.
    let exec = executor_with(&config());
    let echo = module(&exec, "echo");
    let mut ctx =
        arc_core::Context::new(embedder.clone(), arc_core::ContextConfig::default()).unwrap();
    let registry = Arc::new(exec.config().function_registry(embedder.clone()).unwrap());
    let before = embedder.calls();
    let payload = outputs(&[(over.as_str(), json!(1))]);
    match exec.invoke(&mut ctx, &registry, &echo, &payload) {
        Err(ExecError::EntryPayload { limit, size, .. }) => {
            assert_eq!((limit, size), ("max_embed_text_bytes", CAP + 2));
        }
        other => panic!("expected EntryPayload, got {other:?}"),
    }
    assert_eq!(embedder.calls(), before);
}

// A4: validation and defaults.

#[test]
fn embed_bounds_are_validated() {
    let d = HostConfig::default();
    assert_eq!(d.max_embed_text_bytes, 2000);
    assert_eq!(d.max_embed_time, Duration::from_secs(30));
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
