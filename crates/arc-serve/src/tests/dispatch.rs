//! 08e1: IS3, the dispatch of a loaded entry (spec E2's IS3, E3 through 08d's
//! `Checked::answer`, test 8; test 10's primitives case), on existing guest fixtures; r3's
//! metering, wiring and client-failure regressions (lead triage items 3–7).

use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use arc_build::{
    BuilderConfig, DispatchError, EntryRecord, FunctionLibrary, HostEnv, Kind, ServeMeter, Shape,
};
use arc_embed::{Embedder, FakeEmbedder};
use arc_host::{
    BuildOptions, CacheModule, CallMeter, ComponentDigest, ExecError, Executor,
    FunctionBuildConfig, HostConfig, LlmPrimitives, LlmPrimitivesConfig, SourceGate, build_guest,
};
use arc_llm::{FakeTransport, LlmClient, MicroUsd, RoleConfigs};
use serde_json::{Value, json};

use super::calls::{free_client, paid_client, roomy, s_reply};
use super::{contract, spec};
use crate::{MaxServeCost, Reason, ServeBudget, ServeError, SourceCall, check, dispatch};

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
/// `outputs`, compiled by `exec`'s engine; its host environment dispatches on `exec`.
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
    exec: Arc<Executor>,
) -> Loaded {
    let host = HostConfig::default();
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
    let env = env_on(exec, embedder);
    Loaded {
        library,
        env,
        module,
    }
}

fn env_on(exec: Arc<Executor>, embedder: Arc<dyn Embedder>) -> HostEnv {
    HostEnv::new(
        exec,
        embedder,
        SourceGate::default(),
        FunctionBuildConfig::new(Path::new("/")),
        PathBuf::new(),
    )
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

/// The session's meter and its executor with no primitives.
fn session() -> (Arc<ServeMeter>, Arc<Executor>) {
    let meter = Arc::new(ServeMeter::default());
    let exec = meter.executor(&HostConfig::default(), None).unwrap();
    (meter, exec)
}

/// `client`'s primitives (D29 defaults), not yet metered.
fn primitives(client: &Arc<LlmClient>) -> LlmPrimitives {
    let handle = tokio::runtime::Handle::current();
    LlmPrimitives::new(Arc::clone(client), handle, LlmPrimitivesConfig::default()).unwrap()
}

/// The serve budget of the question "Run the script." under `cap`.
fn budget(client: &Arc<LlmClient>, cap: MaxServeCost) -> ServeBudget {
    let source = SourceCall::new(client, "Run the script.").unwrap();
    ServeBudget::new(cap, source, client, &BuilderConfig::default()).unwrap()
}

/// T's reply `text` to a primitive call.
fn t_text(text: &str) -> String {
    json!({
        "id": "m", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
        "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
        "usage": {"input_tokens": 10, "output_tokens": 5},
    })
    .to_string()
}

const SCRIPT_ROOT: &str = "run a script of primitive calls";

/// The `use-primitives` root loaded on `exec`, and its entry.
fn script_cache(exec: Arc<Executor>) -> (Loaded, Arc<EntryRecord>) {
    let cache = loaded(
        "use-primitives",
        SCRIPT_ROOT,
        &["the script"],
        &["result 0"],
        exec,
    );
    let digest = cache.module.digest();
    let entry = record(SCRIPT_ROOT, digest, "the script", "result 0", whole());
    (cache, entry)
}

/// Dispatches `entry` on `script` (checked as the entry's one value).
async fn run_script(
    cache: &Loaded,
    entry: &Arc<EntryRecord>,
    meter: &Arc<ServeMeter>,
    budget: &ServeBudget,
    script: Value,
) -> Result<Result<Value, Reason>, ServeError> {
    let checked = check::checked_for_tests(entry, "Run the script.", vec![script]);
    let r = dispatch(checked, &cache.library, &cache.env, meter, budget).await?;
    Ok(r.map(|d| d.run.outputs).map_err(|f| f.reason))
}

/// `package` as the root of a one-parameter entry, dispatched on "Double 21.": the reason of
/// the fallback, or the answer served.
async fn serve_part(
    package: &str,
    outputs: &[&str],
    answer: &str,
    answer_contract: arc_build::Contract,
    digest: Option<ComponentDigest>,
) -> Result<Result<Value, Reason>, ServeError> {
    let root = "double a number";
    let (meter, exec) = session();
    let cache = loaded(package, root, &["the number"], outputs, exec);
    let digest = digest.unwrap_or_else(|| cache.module.digest());
    let entry = record(root, digest, "the number", answer, answer_contract);
    let values = [("the number".to_owned(), json!(21))].into_iter().collect();
    let checked = check(&entry, "Double 21.", values, CAP).unwrap();
    assert!(checked.fast_accept());
    let fake = Arc::new(FakeTransport::new());
    let budget = budget(&free_client(&fake), roomy());
    let dispatched = dispatch(checked, &cache.library, &cache.env, &meter, &budget).await?;
    let dispatched = match dispatched {
        Ok(d) => d,
        Err(f) => return Ok(Err(f.reason)),
    };
    assert_eq!(dispatched.run.description, root);
    assert!(
        (dispatched.run.narration.iter()).any(|n| n.contains("doubling 21")),
        "{:?}",
        dispatched.run.narration
    );
    // The fast accept: the equivalence call is never made.
    let served = crate::equivalence(&budget, dispatched.answered).await?;
    assert_eq!(fake.calls(), 0);
    Ok(served.map(|s| s.answer().clone()).map_err(|f| f.reason))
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
    assert_eq!(r.await.unwrap(), Ok(json!(42)));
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
    assert_eq!(r.await.unwrap(), Err(Reason::AnswerKind));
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
    assert_eq!(r.await.unwrap(), Err(Reason::AnswerMissing));
}

#[tokio::test]
async fn a_guest_error_is_run_failed() {
    let r = serve_part("guest-err", &["x"], "x", whole(), None);
    assert_eq!(r.await.unwrap(), Err(Reason::RunFailed));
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
    assert_eq!(r.await.unwrap(), Err(Reason::RunFailed));
}

#[tokio::test]
async fn traps_and_exhausted_limits_are_cache_fault() {
    // A trap (`panic`), fuel (`spin`) and memory (`grow`) (r3, tests m10).
    for package in ["panic", "spin", "grow"] {
        let r = serve_part(package, &["x"], "x", whole(), None);
        assert_eq!(r.await.unwrap(), Err(Reason::CacheFault), "{package}");
    }
}

#[tokio::test]
async fn a_library_root_other_than_the_signed_component_is_an_error() {
    // The guest would fail (`run-failed`) if it ran: the digest check comes first, and a
    // mismatch is a wiring error or tampering, not a fallback (r3, item 4).
    let r = serve_part(
        "guest-err",
        &["x"],
        "x",
        whole(),
        Some(ComponentDigest([7; 32])),
    );
    assert!(
        matches!(r.await, Err(ServeError::Dispatch(DispatchError::NotSigned))),
        "the digest mismatch is an error"
    );
}

#[tokio::test]
async fn a_caller_error_of_the_host_is_an_error_not_cache_fault() {
    // r3, item 4: the library was compiled by another engine than the dispatching executor's.
    let (meter, exec) = session();
    let other = meter.executor(&HostConfig::default(), None).unwrap();
    let mut cache = loaded("double", "double a number", &["n"], &["m"], exec);
    cache.env = env_on(other, Arc::new(FakeEmbedder::new(64).unwrap()));
    let entry = record("double a number", cache.module.digest(), "n", "m", whole());
    let fake = Arc::new(FakeTransport::new());
    let budget = budget(&free_client(&fake), roomy());
    let r = run_script(&cache, &entry, &meter, &budget, json!(21)).await;
    match r {
        Err(e @ ServeError::Dispatch(DispatchError::Host(ExecError::WrongEngine))) => {
            assert!(e.to_string().contains("engine"), "{e}");
        }
        other => panic!("expected a dispatch error, got {other:?}"),
    }
    // Not one value per parameter: an error, nothing runs (r3, tests m7).
    let r = entry
        .dispatch(&cache.library, &cache.env, &meter, &budget_spare(), &[])
        .await;
    assert!(
        matches!(
            r,
            Err(DispatchError::ValueCount {
                expected: 1,
                got: 0
            })
        ),
        "{r:?}"
    );
}

/// A spare build budget for calls that must not get as far as metering.
fn budget_spare() -> Arc<arc_build::BuildBudget> {
    Arc::new(arc_build::BuildBudget::new(&BuilderConfig::default()).unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primitives_exhausting_the_cache_share_are_cache_cap_and_s_is_still_paid() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let meter = Arc::new(ServeMeter::default());
    let exec = meter
        .executor(&HostConfig::default(), Some(primitives(&client)))
        .unwrap();
    let (cache, entry) = script_cache(exec);
    let source = SourceCall::new(&client, "Run the script.").unwrap();
    // One micro-dollar left for the cache path: no `lm` call fits.
    let worst = arc_llm::PriceTable::bundled()
        .unwrap()
        .max_cost(source.request())
        .unwrap();
    let budget = budget(&client, MaxServeCost::new(MicroUsd(worst.0 + 1)).unwrap());
    let script = json!([{"lm": "say hi"}]);
    let r = run_script(&cache, &entry, &meter, &budget, script).await;
    assert_eq!(r.unwrap(), Err(Reason::CacheCap));
    assert_eq!(fake.calls(), 0, "the primitive was not sent");
    // S is still paid, within the per-serve cap.
    fake.push_raw(s_reply("The answer is hi.", "end_turn"));
    let answer = budget.send_source().await.unwrap();
    assert_eq!(answer.answer.as_deref(), Some("hi"));
    assert_eq!(fake.calls(), 1);
}

#[tokio::test]
async fn without_a_serve_in_progress_the_session_meter_refuses_every_primitive() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let request = SourceCall::new(&client, "hi").unwrap().request().clone();
    let meter = ServeMeter::default();
    assert!(meter.reserve(&request).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_primitive_within_the_cache_share_is_sent_and_metered_and_the_lease_closes() {
    // r3, item 3 (tests M2): a primitive goes through with a lease open, is charged to the
    // cache share, and a second serve after the first is not `MeterBusy`.
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let meter = Arc::new(ServeMeter::default());
    let exec = meter
        .executor(&HostConfig::default(), Some(primitives(&client)))
        .unwrap();
    let (cache, entry) = script_cache(exec);
    for round in 0..2 {
        let budget = budget(&client, roomy());
        fake.push_raw(t_text("hi"));
        let before = fake.calls();
        let script = json!([{"lm": "say hi"}]);
        let r = run_script(&cache, &entry, &meter, &budget, script).await;
        // `use-primitives` narrates nothing: a failed Phase 5 check, but not a refusal.
        assert_eq!(r.unwrap(), Err(Reason::RunFailed), "round {round}");
        assert_eq!(
            fake.calls(),
            before + 1,
            "round {round}: the primitive was sent"
        );
        assert!(
            budget.cache_spent() > MicroUsd::ZERO,
            "round {round}: metered"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unmetered_executor_cannot_spend_cache_share() {
    // r3, item 6: an executor whose primitives are not this meter's is refused before the
    // guest runs: zero transport calls.
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let meter = Arc::new(ServeMeter::default());
    let plain = Executor::with_primitives(&HostConfig::default(), Arc::new(primitives(&client)));
    let other = Arc::new(ServeMeter::default());
    let foreign = other.executor(&HostConfig::default(), Some(primitives(&client)));
    for exec in [Arc::new(plain.unwrap()), foreign.unwrap()] {
        let (cache, entry) = script_cache(exec);
        let source = SourceCall::new(&client, "Run the script.").unwrap();
        let worst = arc_llm::PriceTable::bundled()
            .unwrap()
            .max_cost(source.request())
            .unwrap();
        let budget = budget(&client, MaxServeCost::new(MicroUsd(worst.0 + 1)).unwrap());
        fake.push_raw(t_text("hi"));
        let script = json!([{"lm": "say hi"}]);
        let r = run_script(&cache, &entry, &meter, &budget, script).await;
        assert!(
            matches!(r, Err(ServeError::Dispatch(DispatchError::Unmetered))),
            "{r:?}"
        );
        assert_eq!(fake.calls(), 0);
        assert_eq!(budget.cache_spent(), MicroUsd::ZERO);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn primitive_client_failure_ends_serve() {
    // r3, item 7: a guard refusal or a missing T fixture of a primitive call is an error that
    // ends the serve, whatever the guest made of it; S is never asked.
    let dir = tempfile::tempdir().unwrap();
    let fake = Arc::new(FakeTransport::new());
    let refusing = paid_client(&fake, &dir, 1_000);
    let replay_dir = tempfile::tempdir().unwrap();
    let replay = Arc::new(LlmClient::replay(
        RoleConfigs::defaults(),
        replay_dir.path(),
    ));
    for client in [refusing, replay] {
        let meter = Arc::new(ServeMeter::default());
        let exec = meter
            .executor(&HostConfig::default(), Some(primitives(&client)))
            .unwrap();
        let (cache, entry) = script_cache(exec);
        let budget = budget(&client, roomy());
        let script = json!([{"lm": "say hi"}]);
        let r = run_script(&cache, &entry, &meter, &budget, script).await;
        assert!(
            matches!(r, Err(ServeError::Dispatch(DispatchError::PrimitiveCall))),
            "{r:?}"
        );
    }
    assert_eq!(
        fake.calls(),
        0,
        "nothing was sent past the guard, S included"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_dispatch_cannot_charge_next_serve() {
    // r3, item 5: serve A's dispatch future is dropped while its guest is inside a slow
    // primitive call; its guest keeps running and makes a second call. Serve B, started
    // meanwhile, must not be metered (it gets `MeterBusy`) and is never charged.
    let fake = Arc::new(FakeTransport::new().with_delay(Duration::from_millis(400)));
    let client = free_client(&fake);
    let meter = Arc::new(ServeMeter::default());
    let exec = meter
        .executor(&HostConfig::default(), Some(primitives(&client)))
        .unwrap();
    let (cache, entry) = script_cache(exec);
    for _ in 0..3 {
        fake.push_raw(t_text("hi"));
    }
    let budget_a = budget(&client, roomy());
    let script_a = json!([{"lm": "first"}, {"lm": "second"}]);
    let a = run_script(&cache, &entry, &meter, &budget_a, script_a);
    assert!(
        tokio::time::timeout(Duration::from_millis(100), a)
            .await
            .is_err(),
        "A's dispatch is still waiting on its first call"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let budget_b = budget(&client, roomy());
    let script_b = json!([{"lm": "third"}]);
    let b = run_script(&cache, &entry, &meter, &budget_b, script_b).await;
    assert!(
        matches!(b, Err(ServeError::Dispatch(DispatchError::MeterBusy(_)))),
        "B must not be metered while A's guest runs: {b:?}"
    );
    // Once A's guest has finished, the meter is free again; B was charged nothing.
    let mut freed = false;
    for _ in 0..50 {
        let r = run_script(&cache, &entry, &meter, &budget_b, json!([])).await;
        if !matches!(r, Err(ServeError::Dispatch(DispatchError::MeterBusy(_)))) {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(freed, "the lease is released when A's guest run ends");
    assert_eq!(budget_b.cache_spent(), MicroUsd::ZERO, "B paid nothing");
    assert!(
        budget_a.cache_spent() > MicroUsd::ZERO,
        "A paid for its calls"
    );
    assert_eq!(fake.calls(), 2, "only A's two calls were sent");
}
