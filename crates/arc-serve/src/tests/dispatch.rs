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
use crate::{MaxServeCost, Reason, ServeBudget, ServeError, check, dispatch};

const CAP: usize = 32 * 1024;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The component bytes of the guest fixture `package` (`guests/`), built into arc-host's
/// shared fixture target under its lock (`arc-host`'s `tests::fixture_lock`: the same file,
/// so no reader sees a `.wasm` another process's cargo is writing).
pub(super) fn guest(package: &str) -> Vec<u8> {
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
    loaded_with(package, root, inputs, outputs, exec, None)
}

/// As [`loaded`], the library entry carrying `entry_digest` (default: the module's).
fn loaded_with(
    package: &str,
    root: &str,
    inputs: &[&str],
    outputs: &[&str],
    exec: Arc<Executor>,
    entry_digest: Option<ComponentDigest>,
) -> Loaded {
    let host = HostConfig::default();
    let module = Arc::new(CacheModule::compile(exec.engine(), &guest(package)).unwrap());
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(64).unwrap());
    let strings = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
    let library = FunctionLibrary::for_tests_with_entry_digests(
        Arc::clone(&embedder),
        &host,
        vec![(
            root.to_owned(),
            Arc::clone(&module),
            strings(inputs),
            strings(outputs),
            entry_digest.unwrap_or_else(|| module.digest()),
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
    ServeBudget::new(cap, "Run the script.", client, &BuilderConfig::default()).unwrap()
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
    // One micro-dollar left for the cache path: no `lm` call fits.
    let worst = super::calls::worst(&client, "Run the script.");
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
    let request = crate::model::SourceCall::new(&client, "hi")
        .unwrap()
        .request()
        .clone();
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
        let worst = super::calls::worst(&client, "Run the script.");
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

/// 08f2 r3 (A2, Codex B1): a primitive reply the guard settled above the primitive's estimate
/// is reported at that settlement (what the ledger charged T), not under it at the estimate;
/// a primitive the guard refused before transport is reported at nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_primitive_is_reported_at_what_the_guard_settled() {
    // The ledger refuses a group-writable directory (umask 002): private directories.
    let private = || {
        use std::os::unix::fs::PermissionsExt as _;
        let mut builder = tempfile::Builder::new();
        builder.permissions(std::fs::Permissions::from_mode(0o700));
        builder.tempdir().unwrap()
    };
    let dir = private();
    let fake = Arc::new(FakeTransport::new());
    let ledger_path = dir.path().join("ledger.jsonl");
    let guard = arc_llm::BudgetGuard::for_tests(arc_llm::BudgetConfig {
        run_cap: MicroUsd(100_000_000),
        monthly_cap: MicroUsd(100_000_000),
        run_id: format!("arc-serve-test:{}", ledger_path.display()),
        ledger_path,
        lock_timeout: Duration::from_secs(5),
    })
    .unwrap();
    let client = Arc::new(LlmClient::fake_paid(
        RoleConfigs::defaults(),
        Arc::clone(&fake),
        guard.clone(),
    ));
    let meter = Arc::new(ServeMeter::default());
    let exec = meter
        .executor(&HostConfig::default(), Some(primitives(&client)))
        .unwrap();
    let (cache, entry) = script_cache(exec);
    let first = budget(&client, roomy());
    // Far more output than the primitive's `max_tokens`: the guard settles over its estimate.
    let huge = json!({
        "id": "m", "type": "message", "role": "assistant", "model": "claude-haiku-5-5",
        "content": [{"type": "text", "text": "hi"}], "stop_reason": "end_turn",
        "usage": {"input_tokens": 10, "output_tokens": 200_000},
    });
    fake.push_raw(huge.to_string());
    let script = json!([{"lm": "say hi"}]);
    let r = run_script(&cache, &entry, &meter, &first, script).await;
    assert!(
        matches!(r, Err(ServeError::Dispatch(DispatchError::PrimitiveCall))),
        "{r:?}"
    );
    let charged = guard.report().unwrap().role(arc_llm::Role::Target).cost;
    assert!(charged > MicroUsd::ZERO);
    assert_eq!(first.cache_settled(), charged, "never under the charge");
    assert!(
        first.cache_spent() >= charged,
        "the cap at least as conservative"
    );

    // Refused by the guard before transport (a run cap below the estimate): nothing.
    let dir = private();
    let refusing = paid_client(&fake, &dir, 1_000);
    let meter = Arc::new(ServeMeter::default());
    let exec = meter
        .executor(&HostConfig::default(), Some(primitives(&refusing)))
        .unwrap();
    let (cache, entry) = script_cache(exec);
    let budget = budget(&refusing, roomy());
    let script = json!([{"lm": "say hi"}]);
    let sent = fake.calls();
    let r = run_script(&cache, &entry, &meter, &budget, script).await;
    assert!(
        matches!(r, Err(ServeError::Dispatch(DispatchError::PrimitiveCall))),
        "{r:?}"
    );
    assert_eq!(fake.calls(), sent, "refused before transport");
    assert_eq!(budget.cache_settled(), MicroUsd::ZERO);
}

/// A one-worker runtime for primitives whose only worker the test holds: a primitive call
/// spawned on it waits until [`Gate::open`], so a guest is held inside its call by a channel,
/// not by a delay (r4, tests n7).
struct Gate {
    rt: Option<tokio::runtime::Runtime>,
    release: Option<std::sync::mpsc::Sender<()>>,
}

impl Gate {
    fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let (started, running) = std::sync::mpsc::channel();
        rt.spawn(async move {
            started.send(()).unwrap();
            // Blocks the only worker until the sender is dropped.
            let _ = held.recv();
        });
        running.recv().unwrap();
        Self {
            rt: Some(rt),
            release: Some(release),
        }
    }

    fn handle(&self) -> tokio::runtime::Handle {
        self.rt.as_ref().unwrap().handle().clone()
    }

    /// Tasks spawned on the runtime besides the gate's own (held until [`Gate::open`]).
    fn waiting(&self) -> usize {
        let alive = self.rt.as_ref().unwrap().metrics().num_alive_tasks();
        alive.saturating_sub(1)
    }

    fn open(&mut self) {
        self.release.take();
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        self.release.take();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

/// Waits (polling, no fixed delay) until `cond` holds; fails after a minute.
async fn until(what: &str, cond: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !cond() {
        assert!(std::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelled_dispatch_cannot_charge_next_serve() {
    // r3, item 5: serve A's dispatch future is dropped while its guest is inside a primitive
    // call; its guest keeps running and makes a second call. Serve B, started meanwhile, must
    // not be metered (it gets `MeterBusy`) and is never charged. r4 (tests n7): A's guest is
    // held in its first call by a gate, so the order is fixed, not timed.
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut gate = Gate::new();
    let held = LlmPrimitives::new(
        Arc::clone(&client),
        gate.handle(),
        LlmPrimitivesConfig::default(),
    )
    .unwrap();
    let meter = Arc::new(ServeMeter::default());
    let exec = meter.executor(&HostConfig::default(), Some(held)).unwrap();
    let (cache, entry) = script_cache(exec);
    for _ in 0..3 {
        fake.push_raw(t_text("hi"));
    }
    let budget_a = budget(&client, roomy());
    let script_a = json!([{"lm": "first"}, {"lm": "second"}]);
    let mut a = Box::pin(run_script(&cache, &entry, &meter, &budget_a, script_a));
    tokio::select! {
        r = &mut a => panic!("A ended while its first call was held: {r:?}"),
        () = until("A's guest is inside its first call", || gate.waiting() == 1) => {}
    }
    drop(a);
    assert_eq!(fake.calls(), 0, "A's first call is still held");
    let budget_b = budget(&client, roomy());
    let script_b = json!([{"lm": "third"}]);
    let b = run_script(&cache, &entry, &meter, &budget_b, script_b).await;
    assert!(
        matches!(b, Err(ServeError::Dispatch(DispatchError::MeterBusy(_)))),
        "B must not be metered while A's guest runs: {b:?}"
    );
    // Let A's guest finish; then the meter is free again and B was charged nothing.
    gate.open();
    until("A's guest made both calls", || fake.calls() == 2).await;
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let r = run_script(&cache, &entry, &meter, &budget_b, json!([])).await;
        if !matches!(r, Err(ServeError::Dispatch(DispatchError::MeterBusy(_)))) {
            break;
        }
        let now = std::time::Instant::now();
        assert!(
            now < deadline,
            "the lease is released when A's guest run ends"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(budget_b.cache_spent(), MicroUsd::ZERO, "B paid nothing");
    assert!(
        budget_a.cache_spent() > MicroUsd::ZERO,
        "A paid for its calls"
    );
    assert_eq!(fake.calls(), 2, "only A's two calls were sent");
}

// ---- r4 cleanup (lead triage, round 2) ----

/// `package` dispatched as a one-parameter root on "Double 21.": the fallback, if any.
async fn fallback_of(package: &str) -> Option<crate::Fallback> {
    let root = "double a number";
    let (meter, exec) = session();
    let cache = loaded(package, root, &["the number"], &["x"], exec);
    let entry = record(root, cache.module.digest(), "the number", "x", whole());
    let values = [("the number".to_owned(), json!(21))].into_iter().collect();
    let checked = check(&entry, "Double 21.", values, CAP).unwrap();
    let fake = Arc::new(FakeTransport::new());
    let budget = budget(&free_client(&fake), roomy());
    let r = dispatch(checked, &cache.library, &cache.env, &meter, &budget);
    r.await.unwrap().err()
}

#[tokio::test]
async fn r4_a_cache_fault_keeps_its_cause_for_the_log() {
    // Item 1 (rust m2): the host fault's text reaches the fallback, escaped and bounded.
    for package in ["panic", "spin", "grow"] {
        let f = fallback_of(package).await.unwrap();
        assert_eq!(f.reason, Reason::CacheFault, "{package}");
        let detail = f.detail.unwrap_or_default();
        assert!(!detail.is_empty(), "{package}: the cause is kept");
        assert!(detail.len() <= crate::MAX_FAULT_DETAIL, "{package}");
        assert!(
            !detail.chars().any(char::is_control),
            "{package}: {detail:?}"
        );
    }
    // Other reasons carry no detail.
    let f = fallback_of("guest-err").await.unwrap();
    assert_eq!((f.reason, f.detail), (Reason::RunFailed, None));
}

#[tokio::test]
async fn r4_only_one_digest_differing_is_not_signed() {
    // Item 5 (tests n5): the module and the library entry are each checked on their own.
    // The library entry carries `other`; the record is signed with the module's digest (only
    // the entry differs) or with `other` (only the module differs).
    let root = "double a number";
    let other = ComponentDigest([7; 32]);
    for only_entry_differs in [true, false] {
        let (meter, exec) = session();
        let cache = loaded_with("double", root, &["n"], &["m"], exec, Some(other));
        let signed = if only_entry_differs {
            cache.module.digest()
        } else {
            other
        };
        let entry = record(root, signed, "n", "m", whole());
        let fake = Arc::new(FakeTransport::new());
        let budget = budget(&free_client(&fake), roomy());
        let r = run_script(&cache, &entry, &meter, &budget, json!(21)).await;
        assert!(
            matches!(r, Err(ServeError::Dispatch(DispatchError::NotSigned))),
            "only the entry differs: {only_entry_differs}: {r:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt2_a_timed_out_primitive_ends_the_serve() {
    // Item 3 (tests n1): a primitive the guest swallows after a timeout (its ticket dropped
    // unsettled) still ends the serve.
    let fake = Arc::new(FakeTransport::new().with_delay(Duration::from_millis(800)));
    let client = free_client(&fake);
    let mut cfg = LlmPrimitivesConfig::default();
    cfg.call_timeout = Duration::from_millis(100);
    let handle = tokio::runtime::Handle::current();
    let llm = LlmPrimitives::new(Arc::clone(&client), handle, cfg).unwrap();
    let meter = Arc::new(ServeMeter::default());
    let exec = meter.executor(&HostConfig::default(), Some(llm)).unwrap();
    let (cache, entry) = script_cache(exec);
    let budget = budget(&client, roomy());
    fake.push_raw(t_text("hi"));
    let r = run_script(&cache, &entry, &meter, &budget, json!([{"lm": "say hi"}])).await;
    assert!(
        matches!(r, Err(ServeError::Dispatch(DispatchError::PrimitiveCall))),
        "{r:?}"
    );
}

#[tokio::test]
async fn rt2_a_second_executor_on_the_meter_keeps_the_first_metered() {
    // Item 3 (tests n2): building a second executor does not evict the first, live one.
    let meter = Arc::new(ServeMeter::default());
    let first = meter.executor(&HostConfig::default(), None).unwrap();
    let _second = meter.executor(&HostConfig::default(), None).unwrap();
    let (cache, entry) = script_cache(first);
    let fake = Arc::new(FakeTransport::new());
    let budget = budget(&free_client(&fake), roomy());
    let r = run_script(&cache, &entry, &meter, &budget, json!([])).await;
    assert!(
        !matches!(r, Err(ServeError::Dispatch(DispatchError::Unmetered))),
        "{r:?}"
    );
}
