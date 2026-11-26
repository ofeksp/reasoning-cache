//! 08e1: IS3, the dispatch of a loaded entry (spec E2's IS3, E3 through 08d's
//! `Checked::answer`, test 8; test 10's primitives case), on existing guest fixtures.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_build::{
    BuilderConfig, EntryRecord, EntryRun, FunctionLibrary, HostEnv, Kind, ServeMeter, Shape,
};
use arc_embed::{Embedder, FakeEmbedder};
use arc_host::{
    BuildOptions, CacheModule, ComponentDigest, Executor, FunctionBuildConfig, HostConfig,
    LlmPrimitives, LlmPrimitivesConfig, NoPrimitives, Primitives, SourceGate, build_guest,
};
use arc_llm::{FakeTransport, LlmClient, MicroUsd, RoleConfigs};
use serde_json::{Value, json};

use super::{contract, spec};
use crate::{MaxServeCost, Reason, ServeBudget, SourceCall, check, dispatch};

const CAP: usize = 32 * 1024;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The component bytes of the guest fixture `package` (`guests/`), built into arc-host's
/// shared fixture target under its lock (`arc-host`'s `tests::fixture_lock`: the same file,
/// so no reader sees a `.wasm` another process's cargo is writing).
fn guest(package: &str) -> Vec<u8> {
    let target = workspace_root().join("target/guests");
    let meta = target.join(".arc-fixture");
    std::fs::create_dir_all(&meta).unwrap();
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(meta.join("lock"))
        .unwrap();
    lock.lock().unwrap();
    let manifest = workspace_root().join("guests/Cargo.toml");
    let wasm = build_guest(&manifest, package, &target, &BuildOptions::default())
        .unwrap_or_else(|e| panic!("building guest {package}: {e}"));
    std::fs::read(wasm).unwrap()
}

/// A loaded cache of one root: `package` registered under `root` with `inputs` and
/// `outputs`, its host environment dispatching with `primitives`.
struct Loaded {
    library: FunctionLibrary,
    env: HostEnv,
    module: Arc<CacheModule>,
}

fn loaded(
    package: &str,
    root: &str,
    inputs: &[&str],
    outputs: &[&str],
    primitives: Arc<dyn Primitives>,
) -> Loaded {
    let host = HostConfig::default();
    let exec = Arc::new(Executor::with_primitives(&host, primitives).unwrap());
    let module = Arc::new(CacheModule::compile(exec.engine(), &guest(package)).unwrap());
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(64).unwrap());
    let strings = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
    let library = FunctionLibrary::for_tests(
        Arc::clone(&embedder),
        &host,
        vec![(
            root.to_owned(),
            Arc::clone(&module),
            strings(inputs),
            strings(outputs),
        )],
    )
    .unwrap();
    let env = HostEnv::new(
        exec,
        embedder,
        SourceGate::default(),
        FunctionBuildConfig::new(Path::new("/")),
        PathBuf::new(),
    );
    Loaded {
        library,
        env,
        module,
    }
}

/// An entry whose root is `root` (signed `digest`), one integer parameter described as
/// `input`, answer output `answer` with `answer_contract`.
fn record(
    root: &str,
    digest: ComponentDigest,
    input: &str,
    answer: &str,
    answer_contract: arc_build::Contract,
) -> Arc<EntryRecord> {
    let n = contract(Kind::Integer, Shape::Scalar, Some(0), None);
    let contracts = arc_build::Contracts {
        parameters: vec![n],
        answer: answer_contract,
        conditions: Vec::new(),
        other_conditions: false,
    };
    let mut record = EntryRecord::for_tests(
        "Double {{1}}.",
        vec![spec(input)],
        contracts,
        Some(answer),
        vec![vec![json!(21)]],
    );
    record.root = root.to_owned();
    record.digest = digest;
    Arc::new(record)
}

fn whole() -> arc_build::Contract {
    contract(Kind::Integer, Shape::Scalar, Some(0), None)
}

fn none() -> Arc<dyn Primitives> {
    Arc::new(NoPrimitives)
}

/// `package` as the root of a one-parameter entry, dispatched on "Double 21.": the reason of
/// the fallback, or the answer served.
async fn serve_part(
    package: &str,
    outputs: &[&str],
    answer: &str,
    answer_contract: arc_build::Contract,
    digest: Option<ComponentDigest>,
) -> Result<Value, Reason> {
    let root = "double a number";
    let cache = loaded(package, root, &["the number"], outputs, none());
    let digest = digest.unwrap_or_else(|| cache.module.digest());
    let entry = record(root, digest, "the number", answer, answer_contract);
    let values = [("the number".to_owned(), json!(21))].into_iter().collect();
    let checked = check(&entry, "Double 21.", values, CAP).unwrap();
    assert!(checked.fast_accept());
    let dispatched = dispatch(checked, &cache.library, &cache.env, None).await;
    let dispatched = dispatched.map_err(|f| f.reason)?;
    assert_eq!(dispatched.run.description, root);
    assert!(
        (dispatched.run.narration.iter()).any(|n| n.contains("doubling 21")),
        "{:?}",
        dispatched.run.narration
    );
    let served = dispatched.answered.accept(None).map_err(|f| f.reason)?;
    Ok(served.answer().clone())
}

#[tokio::test]
async fn a_loaded_entry_runs_its_signed_root_and_serves_the_checked_answer() {
    let r = serve_part(
        "double",
        &["the doubled number"],
        "the doubled number",
        whole(),
        None,
    );
    assert_eq!(r.await, Ok(json!(42)));
}

#[tokio::test]
async fn an_answer_outside_the_answer_contract_is_answer_kind() {
    let small = contract(Kind::Integer, Shape::Scalar, Some(0), Some(10));
    let r = serve_part(
        "double",
        &["the doubled number"],
        "the doubled number",
        small,
        None,
    );
    assert_eq!(r.await, Err(Reason::AnswerKind));
}

#[tokio::test]
async fn an_unplanned_answer_output_is_answer_missing() {
    // The run passes Phase 5's checks (it stores every planned output), but the entry's
    // answer output is not among them.
    let r = serve_part(
        "double",
        &["the doubled number"],
        "the tripled number",
        whole(),
        None,
    );
    assert_eq!(r.await, Err(Reason::AnswerMissing));
}

#[tokio::test]
async fn a_guest_error_is_run_failed() {
    let r = serve_part("guest-err", &["x"], "x", whole(), None);
    assert_eq!(r.await, Err(Reason::RunFailed));
}

#[tokio::test]
async fn a_failed_phase_5_check_is_run_failed() {
    // `echo` narrates and succeeds, but stores none of its planned outputs.
    let r = serve_part(
        "echo",
        &["the doubled number"],
        "the doubled number",
        whole(),
        None,
    );
    assert_eq!(r.await, Err(Reason::RunFailed));
}

#[tokio::test]
async fn a_trap_is_cache_fault() {
    let r = serve_part("panic", &["x"], "x", whole(), None);
    assert_eq!(r.await, Err(Reason::CacheFault));
}

#[tokio::test]
async fn a_library_root_other_than_the_signed_component_is_cache_fault() {
    // The guest would fail (`run-failed`) if it ran: the digest check comes first.
    let r = serve_part(
        "guest-err",
        &["x"],
        "x",
        whole(),
        Some(ComponentDigest([7; 32])),
    );
    assert_eq!(r.await, Err(Reason::CacheFault));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primitives_exhausting_the_cache_share_are_cache_cap_and_s_is_still_paid() {
    let fake = Arc::new(FakeTransport::new());
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake)));
    let meter = Arc::new(ServeMeter::default());
    let handle = tokio::runtime::Handle::current();
    let llm = LlmPrimitives::new(Arc::clone(&client), handle, LlmPrimitivesConfig::default())
        .unwrap()
        .with_meter(Arc::clone(&meter) as Arc<dyn arc_host::CallMeter>);
    let root = "run a script of primitive calls";
    let cache = loaded(
        "use-primitives",
        root,
        &["the script"],
        &["result 0"],
        Arc::new(llm),
    );
    let question = "Run the script.";
    let source = SourceCall::new(&client, question).unwrap();
    // One micro-dollar left for the cache path: no `lm` call fits.
    let worst = arc_llm::PriceTable::bundled()
        .unwrap()
        .max_cost(source.request())
        .unwrap();
    let cap = MaxServeCost::new(MicroUsd(worst.0 + 1)).unwrap();
    let budget = ServeBudget::new(cap, &source, &client, &BuilderConfig::default()).unwrap();
    let scope = budget.meter(&meter).unwrap();
    let entry = record(
        root,
        cache.module.digest(),
        "the script",
        "result 0",
        whole(),
    );
    let script = json!([{"lm": "say hi"}]);
    let run = entry
        .dispatch(&cache.library, &cache.env, scope.as_ref(), &[script])
        .await;
    assert!(matches!(run, EntryRun::CostCap(_)), "{run:?}");
    assert_eq!(crate::run::classify(run).unwrap_err(), Reason::CacheCap);
    assert_eq!(fake.calls(), 0, "the primitive was not sent");
    // A second scope cannot open while this serve is metered.
    assert!(budget.meter(&meter).is_err());
    drop(scope);
    // S is still paid, within the per-serve cap.
    fake.push_raw(
        json!({
            "id": "m", "type": "message", "role": "assistant", "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": "The answer is hi."}], "stop_reason": "end_turn",
            "usage": {"input_tokens": 10, "output_tokens": 5},
        })
        .to_string(),
    );
    let answer = source.send(&client).await.unwrap();
    assert_eq!(answer.answer.as_deref(), Some("hi"));
    assert_eq!(fake.calls(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_serve_in_progress_the_session_meter_refuses_every_primitive() {
    let fake = Arc::new(FakeTransport::new());
    let client = Arc::new(LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&fake)));
    let meter = Arc::new(ServeMeter::default());
    let handle = tokio::runtime::Handle::current();
    let llm = LlmPrimitives::new(Arc::clone(&client), handle, LlmPrimitivesConfig::default())
        .unwrap()
        .with_meter(Arc::clone(&meter) as Arc<dyn arc_host::CallMeter>);
    let root = "run a script of primitive calls";
    let cache = loaded(
        "use-primitives",
        root,
        &["the script"],
        &["result 0"],
        Arc::new(llm),
    );
    let entry = record(
        root,
        cache.module.digest(),
        "the script",
        "result 0",
        whole(),
    );
    let script = json!([{"lm": "say hi"}]);
    let run = entry
        .dispatch(&cache.library, &cache.env, None, &[script])
        .await;
    // No call was sent and no refusal is reported (no scope): the guest got `llm("budget")`
    // and the run itself decides (`use-primitives` narrates nothing: a failed Phase 5 check).
    assert_eq!(fake.calls(), 0);
    assert!(matches!(run, EntryRun::Failed(_)), "{run:?}");
}
