//! 08e2: serve tests (1)–(13) end to end through [`ServeSession::serve`] (spec 08e, "Tests to
//! add first"), each asserting the outcome, the reason code and the calls per role; E1's
//! refusals at open; `MeterBusy` as its own error; S's cost never zero.
//!
//! T and S share one scripted [`FakeTransport`] (one client, E1), so the queue is FIFO: a T
//! call the flow must not make would eat S's scripted reply and fail the test. Calls per role
//! are counted by the request's model (T: Haiku 5.5, S: Opus 5.5, the role defaults).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use arc_build::{
    BuilderConfig, CacheStore, Condition, Contracts, DispatchError, EmbedderIdentity, EntryRecord,
    FunctionLibrary, Kind, MeterBusy, Provenance, Relation, ServeMeter, Shape, StoreKey,
};
use arc_core::DescriptionRegistry;
use arc_embed::{EmbedError, Embedder, Embedding, FakeEmbedder};
use arc_host::{CacheModule, HostConfig};
use arc_llm::wire::Usage;
use arc_llm::{
    BudgetConfig, BudgetGuard, FakeTransport, LlmClient, MicroUsd, PriceTable, Role, RoleConfigs,
};
use serde_json::{Value, json};

use super::calls::{
    REWORDED, free_client, paid_client, reply_blocks, roomy, s_reply, t_reply, worst,
};
use super::dispatch::guest;
use super::{contract, spec};
use crate::flow::busy;

mod opened;
mod record;
mod spans;
use crate::{
    Calibration, Call, Coverage, Hit, LogSetting, Logged, MaxServeCost, OpenError, Outcome, Reason,
    ServeEnv, ServeError, ServeLog, ServeSession, Served, SourceFallback, SourceProblem,
};

const T_MODEL: &str = "claude-haiku-5-5";
const S_MODEL: &str = "claude-opus-5-5";
const UNRELATED: &str = "What is the capital of France?";

/// IS1's test embedder: a text about a "capital" is orthogonal to every key, any other text
/// is the same direction as every key (score 1): exact IS1 scores. A text with `zero-norm`
/// fails to embed.
#[derive(Debug)]
struct TopicEmbedder;

impl Embedder for TopicEmbedder {
    fn dim(&self) -> usize {
        3
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        // B1: an event from inside IS1's blocking task, for the span tests (`spans.rs`).
        tracing::debug!(target: "arc_serve::tests", "TOPIC-EMBEDDED");
        (texts.iter())
            .map(|t| {
                if t.contains("zero-norm") {
                    return Err(EmbedError::ZeroNorm);
                }
                let v = if t.contains("capital") {
                    [0.0, 1.0, 0.0]
                } else {
                    [1.0, 0.0, 0.0]
                };
                Embedding::from_unit(v.to_vec())
            })
            .collect()
    }
}

fn identity() -> EmbedderIdentity {
    EmbedderIdentity::for_tests(64)
}

/// A cache of one entry whose root is the guest `package`.
struct Fixture {
    package: &'static str,
    root: &'static str,
    inputs: &'static [&'static str],
    outputs: Vec<&'static str>,
    record: EntryRecord,
}

fn whole() -> arc_build::Contract {
    contract(Kind::Integer, Shape::Scalar, Some(0), None)
}

fn record(
    template: &str,
    parameters: &[&str],
    contracts: Vec<arc_build::Contract>,
    answer: (arc_build::Contract, &str),
    tested: Vec<Value>,
) -> EntryRecord {
    let contracts = Contracts {
        parameters: contracts,
        answer: answer.0,
        conditions: Vec::new(),
        other_conditions: false,
    };
    let parameters = parameters.iter().map(|p| spec(p)).collect();
    EntryRecord::for_tests(
        template,
        parameters,
        contracts,
        Some(answer.1),
        vec![tested],
    )
}

const APPLES: &str = "Tom has {{1}} apples and buys {{2}} more. How many apples does he have?";
const SEED: &str = "Tom has 5 apples and buys 3 more. How many apples does he have?";

/// The `sum` root as the apples entry: two whole numbers, their sum the answer; seed (5, 3).
fn apples_with(answer: arc_build::Contract, output: &str) -> Fixture {
    let n = whole();
    Fixture {
        package: "sum",
        root: "add two numbers",
        inputs: &["the first number", "the second number"],
        outputs: vec!["the sum of the numbers"],
        record: record(
            APPLES,
            &["the first number", "the second number"],
            vec![n.clone(), n],
            (answer, output),
            vec![json!(5), json!(3)],
        ),
    }
}

fn apples() -> Fixture {
    apples_with(whole(), "the sum of the numbers")
}

/// `package` as the root of "Double {{1}}." (seed 21), its output `x`.
fn one_number(package: &'static str) -> Fixture {
    Fixture {
        package,
        root: "double a number",
        inputs: &["the number"],
        outputs: vec!["x"],
        record: record(
            "Double {{1}}.",
            &["the number"],
            vec![whole()],
            (whole(), "x"),
            vec![json!(21)],
        ),
    }
}

/// The `seed-half` root as "A pen costs {{1}} dollars. What is half the price?" (seed 8),
/// answering with `output` (its one planned output, as the loader requires of an answer
/// output, D67 b) under `answer`.
fn pen(answer: arc_build::Contract, output: &'static str) -> Fixture {
    let price = contract(Kind::Number, Shape::Scalar, Some(0), None);
    Fixture {
        package: "seed-half",
        root: "halve a price",
        inputs: &["the number"],
        outputs: vec![output],
        record: record(
            "A pen costs {{1}} dollars. What is half the price?",
            &["the number"],
            vec![price],
            (answer, output),
            vec![json!(8)],
        ),
    }
}

fn calibration() -> Calibration {
    Calibration::new(identity().profile(), 0.8, 0.1).unwrap()
}

fn env(client: &Arc<LlmClient>, cap: MaxServeCost) -> ServeEnv {
    ServeEnv {
        client: Arc::clone(client),
        embedder: Arc::new(FakeEmbedder::new(64).unwrap()),
        embedder_identity: identity(),
        host: HostConfig::default(),
        context: arc_core::ContextConfig::default(),
        config: BuilderConfig::default(),
        calibration: calibration(),
        max_serve_cost: cap,
        log: None,
        record_fixtures: false,
    }
}

#[derive(Debug)]
/// A test session: the session and the private directory its serve log is in (08f2: every
/// serve test's session logs, so each test can assert its record).
pub(super) struct TestSession {
    s: ServeSession,
    keep: Option<tempfile::TempDir>,
    log: Option<ServeLog>,
}

impl std::ops::Deref for TestSession {
    type Target = ServeSession;

    fn deref(&self) -> &ServeSession {
        &self.s
    }
}

impl TestSession {
    /// Serves `question`: the serve's own result; its record must have been written (when the
    /// session logs).
    async fn serve(&self, question: &str) -> Result<Served, ServeError> {
        let serving = self.s.serve(question).await;
        match (&serving.log, &self.log) {
            (Logged::Written(_), Some(_)) | (Logged::Off, None) => {}
            (other, _) => panic!("the serve log: {other:?}"),
        }
        serving.result
    }

    /// Every record in the live log file, in order.
    pub(super) fn records(&self) -> Vec<Value> {
        let log = self.log.as_ref().expect("a logging session");
        let text = std::fs::read_to_string(log.live_path()).unwrap_or_default();
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The last record.
    pub(super) fn record(&self) -> Value {
        self.records().pop().expect("a record")
    }
}

/// Gives `env` a serve log in a new private temporary directory, unless it has one: the
/// directory to keep alive.
pub(super) fn logging(env: &mut ServeEnv) -> Option<tempfile::TempDir> {
    if env.log.is_some() {
        return None;
    }
    let dir = opened::private_tempdir();
    let log = ServeLog::in_dir(dir.path().join("serve-log"));
    env.log = Some(LogSetting { log, raw: false });
    Some(dir)
}

/// The last record of `s`, checked for its outcome and reason (the one shared record helper
/// of the serve tests, 08f2).
#[track_caller]
pub(super) fn record_of(s: &TestSession, outcome: &str, reason: Option<&str>) -> Value {
    let rec = s.record();
    assert_eq!(rec["outcome"], json!(outcome), "{rec}");
    assert_eq!(rec.get("reason").and_then(Value::as_str), reason, "{rec}");
    rec
}

/// [`record_of`] and its per-role cost: T's (the cache path's calls) and S's, each absent
/// (`None`) when that role's cost was not obtained.
#[track_caller]
pub(super) fn assert_record(
    s: &TestSession,
    outcome: &str,
    reason: Option<&str>,
    target: Option<MicroUsd>,
    source: Option<MicroUsd>,
) -> Value {
    let rec = record_of(s, outcome, reason);
    let cost = |role: &str| rec["cost"].get(role).map(|v| MicroUsd(v.as_u64().unwrap()));
    assert_eq!((cost("target"), cost("source")), (target, source), "{rec}");
    rec
}

/// The provenance of a build whose B, J and T are `models`' roles, S declared as `source`.
fn provenance(models: &Arc<LlmClient>, source: Option<&str>) -> Provenance {
    Provenance::new(source, models, models, &identity(), false).unwrap()
}

/// `f`'s cache served by a session on `env`, built (per the manifest) by `built_with`'s roles.
fn session_built_by(
    f: Fixture,
    env: ServeEnv,
    built_with: &Provenance,
) -> Result<TestSession, OpenError> {
    build_session(f, env, built_with, true)
}

/// [`session_built_by`], given a serve log in a temporary directory only when `log` (and
/// `env` has none).
fn build_session(
    f: Fixture,
    env: ServeEnv,
    built_with: &Provenance,
    log: bool,
) -> Result<TestSession, OpenError> {
    let keys = |record: Arc<EntryRecord>, seed: String| {
        let mut entries = DescriptionRegistry::new(Arc::new(TopicEmbedder), 0.5).unwrap();
        let template = record.template.clone();
        entries.register(&template, Arc::clone(&record)).unwrap();
        entries.register(&seed, record).unwrap();
        entries
    };
    build_session_keyed(f, env, built_with, log, keys)
}

/// [`build_session`] with the entry points `keys` makes from the fixture's record and its
/// seed query.
fn build_session_keyed(
    f: Fixture,
    mut env: ServeEnv,
    built_with: &Provenance,
    log: bool,
    keys: impl FnOnce(Arc<EntryRecord>, String) -> DescriptionRegistry<Arc<EntryRecord>>,
) -> Result<TestSession, OpenError> {
    let tmp = if log { logging(&mut env) } else { None };
    let log = env.log.as_ref().map(|l| l.log.clone());
    let meter = Arc::new(ServeMeter::default());
    let exec = meter.executor(&env.host, None).unwrap();
    let module = Arc::new(CacheModule::compile(exec.engine(), &guest(f.package)).unwrap());
    let strings = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
    let library = FunctionLibrary::for_tests_with_entry_digests(
        Arc::clone(&env.embedder),
        &env.host,
        vec![(
            f.root.to_owned(),
            Arc::clone(&module),
            strings(f.inputs),
            strings(&f.outputs),
            module.digest(),
        )],
    )
    .unwrap();
    let mut record = f.record;
    record.root = f.root.to_owned();
    record.digest = module.digest();
    let seed = seed_query(&record);
    let entries = keys(Arc::new(record), seed);
    let parts = (library, Arc::new(entries), built_with);
    let s = ServeSession::assemble(env, meter, exec, parts, Path::new("/"))?;
    Ok(TestSession { s, keep: tmp, log })
}

fn session_with(f: Fixture, client: &Arc<LlmClient>, cap: MaxServeCost) -> TestSession {
    let built = provenance(client, Some(S_MODEL));
    session_built_by(f, env(client, cap), &built).unwrap()
}

fn session(f: Fixture, client: &Arc<LlmClient>) -> TestSession {
    session_with(f, client, roomy())
}

/// The entry's template rendered with its seed tuple (its second key).
fn seed_query(record: &EntryRecord) -> String {
    let mut q = record.template.clone();
    for (k, v) in record.tested[0].iter().enumerate() {
        q = q.replace(&format!("{{{{{}}}}}", k + 1), &v.to_string());
    }
    q
}

/// (T calls, S calls) sent so far.
fn roles(fake: &FakeTransport) -> (usize, usize) {
    let requests = fake.requests();
    let count = |m: &str| requests.iter().filter(|r| r.model == m).count();
    assert_eq!(count(T_MODEL) + count(S_MODEL), requests.len());
    (count(T_MODEL), count(S_MODEL))
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "test tables pass `json!` values"
)]
fn extraction(values: Value) -> String {
    t_reply(&json!({ "values": values }).to_string(), "end_turn")
}

fn verdict(same: bool, differences: &[&str]) -> String {
    let v = json!({"same_question": same, "differences": differences});
    t_reply(&v.to_string(), "end_turn")
}

fn hit(served: &Served) -> &Hit {
    match &served.outcome {
        Outcome::Hit(hit) => hit,
        Outcome::Source(s) => panic!("expected a hit, got S after {:?}", s.fallback),
    }
}

fn source(served: &Served) -> &SourceFallback {
    match &served.outcome {
        Outcome::Source(s) => s,
        Outcome::Hit(h) => panic!("expected S, got a hit {h:?}"),
    }
}

/// Serves `question` on `f` with T's `t` replies then S's answer: the reason S was asked.
async fn fallback_reason(f: Fixture, question: &str, t: &[String]) -> (Reason, (usize, usize)) {
    let fake = Arc::new(FakeTransport::new());
    let s = session(f, &free_client(&fake));
    fallback_on(&s, &fake, question, t).await
}

/// [`fallback_reason`] on `f`'s signed store, opened with [`ServeSession::open`].
async fn opened_fallback(f: Fixture, question: &str, t: &[String]) -> (Reason, (usize, usize)) {
    let fake = Arc::new(FakeTransport::new());
    let (_store, s) = opened::opened(f, &free_client(&fake)).await;
    fallback_on(&s, &fake, question, t).await
}

/// Serves `question` on `s` with T's `t` replies then S's answer.
async fn fallback_on(
    s: &TestSession,
    fake: &FakeTransport,
    question: &str,
    t: &[String],
) -> (Reason, (usize, usize)) {
    for reply in t {
        fake.push_raw(reply.clone());
    }
    fake.push_raw(s_reply("Some working.\nThe answer is 11.", "end_turn"));
    let served = s.serve(question).await.unwrap();
    let fallback = source(&served);
    assert_eq!(fallback.source.answer.as_deref(), Some("11"));
    let reason = fallback.fallback.reason;
    let target = served.role_cost.target;
    assert_record(
        s,
        "fallback",
        Some(reason.code()),
        Some(target),
        Some(fallback.source.cost),
    );
    assert_eq!(target.saturating_add(fallback.source.cost), served.cost);
    (reason, roles(fake))
}

// ---- (1), (2): hits ----

#[tokio::test]
async fn reworded_question_is_a_hit_with_two_t_calls_and_no_s() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(extraction(json!([7, 4])));
    fake.push_raw(verdict(true, &[]));
    let served = s.serve(REWORDED).await.unwrap();
    let hit = hit(&served);
    // E7: the entry, the values, every named result, the answer, the trace, coverage.
    assert_eq!(
        (hit.root.as_str(), hit.template.as_str()),
        ("add two numbers", APPLES)
    );
    assert_eq!(hit.values, vec![json!(7), json!(4)]);
    assert_eq!(hit.outputs, json!({"the sum of the numbers": 11}));
    assert_eq!(hit.answer_output, "the sum of the numbers");
    assert_eq!(hit.answer, json!(11));
    assert_eq!(hit.narration, vec!["added the two numbers: 11".to_owned()]);
    assert_eq!(hit.coverage, Coverage::Extrapolated);
    assert_eq!(roles(&fake), (2, 0));
    // IS1's numbers: one entry, so no runner-up and no margin.
    let m = served.matching.unwrap();
    assert!((m.best.unwrap().score - 1.0).abs() < 1e-6);
    assert_eq!((m.runner_up, m.margin), (None, None));
    // The cost is the two settled T calls.
    let usage: Usage =
        serde_json::from_value(json!({"input_tokens": 100, "output_tokens": 50})).unwrap();
    let one = PriceTable::bundled().unwrap().cost(&usage, T_MODEL).total();
    assert_eq!(served.cost, one.saturating_add(one));
    let rec = assert_record(&s, "hit", None, Some(served.cost), None);
    assert_eq!(served.role_cost.target, served.cost);
    assert_eq!(
        (rec["fast_accept"].clone(), rec["equivalence"].clone()),
        (json!(false), json!("same"))
    );
}

#[tokio::test]
async fn seed_question_is_a_fast_accept_with_stage2_round0_bytes() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    // Stage 2's round 0 for the seed question, under the build's config.
    let f = apples();
    let cfg = BuilderConfig::default();
    let build_budget = Arc::new(arc_build::BuildBudget::new(&cfg).unwrap());
    let builder = arc_build::Builder::new(Arc::clone(&client), cfg, build_budget).unwrap();
    fake.push_raw(extraction(json!([5, 3])));
    let stage2 = builder.extract_parameters(SEED, &f.record.parameters, 0);
    stage2.await.unwrap().unwrap();
    let built = serde_json::to_string(&fake.last_request().unwrap()).unwrap();

    let s = session(f, &client);
    fake.push_raw(extraction(json!([5, 3])));
    let served = s.serve(SEED).await.unwrap();
    let hit = hit(&served);
    assert_eq!(hit.answer, json!(8));
    assert_eq!(hit.coverage, Coverage::Witnessed);
    // One T call for the serve (plus Stage 2's), no equivalence call, no S.
    assert_eq!(roles(&fake), (2, 0));
    let served_req = serde_json::to_string(&fake.last_request().unwrap()).unwrap();
    assert_eq!(served_req, built);
    let rec = assert_record(&s, "hit", None, Some(served.cost), None);
    assert_eq!(rec["fast_accept"], json!(true));
    assert_eq!(rec["coverage"], json!("witnessed"));
}

// ---- (3): unrelated ----

#[tokio::test]
async fn unrelated_question_goes_to_s_below_threshold_with_no_t_call() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(s_reply(
        "Paris is the capital.\nThe answer is Paris.",
        "end_turn",
    ));
    let served = s.serve(UNRELATED).await.unwrap();
    let fallback = source(&served);
    assert_eq!(fallback.fallback.reason, Reason::BelowThreshold);
    assert_eq!(fallback.fallback.reason.code(), "below-threshold");
    assert_eq!(fallback.source.answer.as_deref(), Some("Paris"));
    assert_eq!(fallback.source.model, S_MODEL);
    assert_eq!(roles(&fake), (0, 1));
    // E5: IS1's numbers ride along; the cost is S's.
    let best = served.matching.unwrap().best.unwrap();
    assert!(best.score.abs() < 1e-6);
    assert_eq!(served.cost, fallback.source.cost);
    assert!(served.cost > MicroUsd::ZERO);
    let reason = Some("below-threshold");
    assert_record(
        &s,
        "fallback",
        reason,
        Some(MicroUsd::ZERO),
        Some(served.cost),
    );
}

// ---- (4)–(7): the CPU checks ----

#[tokio::test]
async fn extra_quantity_falls_back_unexplained_number_without_an_equivalence_call() {
    // T would say "same", but the equivalence call is never made: had it been, it would have
    // taken S's reply off the queue and S's call would have failed.
    for question in [
        "Tom has 7 apples and buys 4 more, then eats 2. How many apples does he have?",
        "Tom has 7 apples and buys 4 more, then eats two. How many apples does he have?",
    ] {
        let got = fallback_reason(apples(), question, &[extraction(json!([7, 4]))]).await;
        assert_eq!(got, (Reason::UnexplainedNumber, (1, 1)), "{question}");
    }
}

#[tokio::test]
async fn different_unknown_is_not_equivalent_and_differences_are_uncertain() {
    let q = "Tom has 7 apples and buys 4 more. How many apples did he buy?";
    let cases = [
        (
            verdict(false, &["asks for the apples bought"]),
            Reason::NotEquivalent,
        ),
        (
            verdict(true, &["asks for the apples bought"]),
            Reason::EquivalenceUncertain,
        ),
    ];
    for (reply, want) in cases {
        let t = [extraction(json!([7, 4])), reply];
        let got = fallback_reason(apples(), q, &t).await;
        assert_eq!(got, (want, (2, 1)), "{want}");
    }
}

#[tokio::test]
async fn bad_values_fall_back_with_no_re_ask() {
    let cases = [
        (json!([-7, 4]), Reason::ValueRange),
        (json!(["seven", 4]), Reason::ValueType),
        (json!([9, 4]), Reason::ValueNotInQuestion),
    ];
    for (values, want) in cases {
        let got = fallback_reason(apples(), REWORDED, &[extraction(values.clone())]).await;
        assert_eq!(got, (want, (1, 1)), "{values}");
    }
}

#[tokio::test]
async fn fractional_apple_count_falls_back_even_if_guest_rounds() {
    let mut f = apples();
    let number = contract(Kind::Number, Shape::Scalar, Some(0), None);
    f.record.template = "Maya picks {{1}} apples and {{2}} times as many in the afternoon. \
                         How many apples does she pick in the afternoon?"
        .to_owned();
    f.record.contracts.parameters[1] = number;
    f.record.contracts.conditions = vec![Condition {
        relation: Relation::IntegralProduct,
        first: 1,
        second: 2,
    }];
    f.record.tested = vec![vec![json!(24), json!(0.5)]];
    let q = "Maya picks 40 apples and 0.33 times as many in the afternoon. How many apples \
             does she pick in the afternoon?";
    // `condition` before IS3: the root never runs (`sum` would have failed on 0.33, which is
    // `run-failed`), and no equivalence call.
    let got = fallback_reason(f, q, &[extraction(json!([40, 0.33]))]).await;
    assert_eq!(got, (Reason::Condition, (1, 1)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn answer_outside_its_contract_or_missing_falls_back_after_the_run() {
    // Both on signed stores the loader accepts (D67 b), opened with `ServeSession::open`.
    let small = contract(Kind::Integer, Shape::Scalar, Some(0), Some(10));
    let t = [extraction(json!([7, 4]))];
    let got = opened_fallback(apples_with(small, "the sum of the numbers"), REWORDED, &t).await;
    assert_eq!(got, (Reason::AnswerKind, (1, 1)));
    // A root with two planned outputs has no answer output (D67 b): `answer-missing`.
    let number = contract(Kind::Number, Shape::Scalar, Some(0), None);
    let mut f = pen(number, "the half");
    f.outputs = vec!["the half", "the seed half"];
    f.record.answer_output = None;
    let q = "A pen costs 7 dollars. What is half the price?";
    let fake = Arc::new(FakeTransport::new());
    let (_store, s) = opened::opened(f, &free_client(&fake)).await;
    let got = fallback_on(&s, &fake, q, &[extraction(json!([7]))]).await;
    assert_eq!(got, (Reason::AnswerMissing, (1, 1)));
    // The acceptance step never ran: no fast accept claimed (Codex r1b #3).
    let rec = s.record();
    assert_eq!(rec["answer_check"], json!("answer-missing"), "{rec}");
    assert!(rec.get("fast_accept").is_none(), "{rec}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn integral_seed_price_allows_fractional_variant() {
    let fake = Arc::new(FakeTransport::new());
    let number = contract(Kind::Number, Shape::Scalar, Some(0), None);
    let (_store, s) = opened::opened(pen(number, "the half"), &free_client(&fake)).await;
    fake.push_raw(extraction(json!([7])));
    let served = s
        .serve("A pen costs 7 dollars. What is half the price?")
        .await;
    // The seed's answer (4) is whole, the contract (from B) allows a fraction.
    let served = served.unwrap();
    assert_eq!(hit(&served).answer, json!(3.5));
    assert_eq!(roles(&fake), (1, 0));
    assert_record(&s, "hit", None, Some(served.cost), None);
}

// ---- (8): IS3 ----

#[tokio::test]
async fn guest_error_is_run_failed_and_trap_is_cache_fault() {
    let t = [extraction(json!([21]))];
    let got = fallback_reason(one_number("guest-err"), "Double 21.", &t).await;
    assert_eq!(got, (Reason::RunFailed, (1, 1)));
    let got = fallback_reason(one_number("panic"), "Double 21.", &t).await;
    assert_eq!(got, (Reason::CacheFault, (1, 1)));
}

// ---- (9): T failures ----

#[tokio::test]
async fn recorded_t_failures_go_to_s() {
    let refusal = reply_blocks(T_MODEL, json!([{"type": "text", "text": ""}]), "refusal");
    let cases = [
        (
            t_reply(r#"{"values": [7, 4"#, "max_tokens"),
            Reason::ExtractionError,
        ),
        (refusal, Reason::ExtractionError),
        (extraction(json!([7])), Reason::ExtractionInvalid),
    ];
    for (reply, want) in cases {
        let got = fallback_reason(apples(), REWORDED, &[reply]).await;
        assert_eq!(got, (want, (1, 1)), "{want}");
    }
}

#[tokio::test]
async fn missing_t_fixture_with_present_s_fixture_exits_one() {
    let fixtures = crate::tests::private_tempdir();
    let ledger = crate::tests::private_tempdir();
    // Record S's exchange for the question (and nothing else).
    let fake = Arc::new(FakeTransport::new());
    fake.push_raw(s_reply("The answer is 11.", "end_turn"));
    let ledger_path = ledger.path().join("ledger.jsonl");
    let guard = BudgetGuard::for_tests(BudgetConfig {
        run_cap: MicroUsd(5_000_000),
        monthly_cap: MicroUsd(100_000_000),
        run_id: format!("arc-serve-test:{}", ledger_path.display()),
        ledger_path,
        lock_timeout: Duration::from_secs(5),
    })
    .unwrap();
    let secret = secrecy::SecretString::from("not-a-real-key-0123456789".to_owned());
    let recording = LlmClient::fake_paid_recording(
        RoleConfigs::defaults(),
        Arc::clone(&fake),
        guard,
        fixtures.path(),
        secret,
    )
    .unwrap();
    let recording = Arc::new(recording);
    let budget = crate::ServeBudget::new(roomy(), REWORDED, &recording, &BuilderConfig::default());
    budget.unwrap().send_source().await.unwrap();
    Arc::try_unwrap(recording).unwrap().finish().await.unwrap();

    // Replay: S's fixture is there, T's is not. The miss is an error, never S.
    let replay = Arc::new(LlmClient::replay(RoleConfigs::defaults(), fixtures.path()));
    let s = session(apples(), &replay);
    match s.serve(REWORDED).await {
        Err(ServeError::Model {
            call: Call::Extraction,
            source,
        }) => assert!(
            source.to_string().contains("no recorded response"),
            "{source}"
        ),
        other => panic!("expected T's replay miss, got {other:?}"),
    }
    let rec = record_of(&s, "error", Some("model"));
    assert_eq!(rec["call"], json!("extraction"));
    assert!(rec["cost"]["target"].as_u64().is_some(), "{rec}");
    assert!(rec["cost"].get("source").is_none(), "{rec}");
}

// ---- (10): money ----

#[tokio::test]
async fn exhausted_cache_share_is_cache_cap_and_s_is_still_paid() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    // One micro-dollar for the cache path: T's extraction cannot fit.
    let cap = MaxServeCost::new(MicroUsd(worst(&client, REWORDED).0 + 1)).unwrap();
    let s = session_with(apples(), &client, cap);
    fake.push_raw(s_reply("The answer is 11.", "end_turn"));
    let served = s.serve(REWORDED).await.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::CacheCap);
    assert_eq!(roles(&fake), (0, 1));
    let reason = Some("cache-cap");
    assert_record(
        &s,
        "fallback",
        reason,
        Some(MicroUsd::ZERO),
        Some(served.cost),
    );
}

#[tokio::test]
async fn s_worst_case_above_the_cap_is_refused_before_any_call() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let cap = MaxServeCost::new(MicroUsd(worst(&client, REWORDED).0 - 1)).unwrap();
    let s = session_with(apples(), &client, cap);
    let r = s.serve(REWORDED).await;
    assert!(matches!(r, Err(ServeError::CapTooSmall { .. })), "{r:?}");
    assert_eq!(fake.calls(), 0);
    // Nothing was priced into a call: no per-role cost.
    assert_record(&s, "error", Some("cap-too-small"), None, None);
}

/// A reply of `model` with `text`, `input` and `output` tokens.
fn priced_reply(model: &str, text: &str, input: u64, output: u64) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": model,
        "content": [{"type": "text", "text": text}], "stop_reason": "end_turn",
        "usage": {"input_tokens": input, "output_tokens": output},
    })
    .to_string()
}

fn price(model: &str, input: u64, output: u64) -> MicroUsd {
    let usage = json!({"input_tokens": input, "output_tokens": output});
    let usage: Usage = serde_json::from_value(usage).unwrap();
    PriceTable::bundled().unwrap().cost(&usage, model).total()
}

/// Spends `spent` in the run with an unrelated question (S only), then serves REWORDED with
/// an invalid extraction (T settled) under a guard run cap of `spent + t + s_worst + slack`.
async fn serve_with_run_headroom(
    slack: i64,
) -> (Result<Served, ServeError>, (usize, usize), Value) {
    let fake = Arc::new(FakeTransport::new());
    let dir = crate::tests::private_tempdir();
    let probe = free_client(&fake);
    let spent = price(S_MODEL, 10, 16_000);
    let t = price(T_MODEL, 100, 50);
    let w = worst(&probe, REWORDED);
    let run_cap = (spent.0 + t.0 + w.0).checked_add_signed(slack).unwrap();
    let client = paid_client(&fake, &dir, run_cap);
    let s = session_with(
        apples(),
        &client,
        MaxServeCost::new(MicroUsd(run_cap)).unwrap(),
    );
    fake.push_raw(priced_reply(S_MODEL, "The answer is Paris.", 10, 16_000));
    let first = s.serve(UNRELATED).await.unwrap();
    assert_eq!(first.cost, spent);
    fake.push_raw(priced_reply(T_MODEL, r#"{"values": [7]}"#, 100, 50));
    fake.push_raw(s_reply("The answer is 11.", "end_turn"));
    let r = s.serve(REWORDED).await;
    (r, roles(&fake), s.record())
}

#[tokio::test]
async fn fallback_with_run_headroom_equal_to_source_estimate() {
    // The guard's run headroom, with T settled, is exactly S's worst case: the guard admits
    // S (it refuses only `spent + estimate > cap`), and S answers.
    let (r, calls, rec) = serve_with_run_headroom(0).await;
    let served = r.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::ExtractionInvalid);
    // The first serve's S, then T and S.
    assert_eq!(calls, (1, 2));
    let t = price(T_MODEL, 100, 50);
    assert_eq!(rec["outcome"], json!("fallback"), "{rec}");
    let cost = json!({"target": t.0, "source": source(&served).source.cost.0});
    assert_eq!(rec["cost"], cost);
    // One micro-dollar less: the guard refuses S, a `budget` error, nothing served; S's
    // fixture is never sent.
    let (r, calls, rec) = serve_with_run_headroom(-1).await;
    assert!(
        matches!(
            r,
            Err(ServeError::Budget {
                call: Call::Source,
                ..
            })
        ),
        "{r:?}"
    );
    assert_eq!(calls, (1, 1));
    // The guard refused S before sending it: it settled nothing for S (08e2 addition to F1).
    assert_eq!(
        (rec["outcome"].as_str(), rec["reason"].as_str()),
        (Some("error"), Some("budget"))
    );
    assert_eq!(rec["call"], json!("source"));
    assert_eq!(rec["fallback_reason"], json!("extraction-invalid"));
    assert_eq!(rec["cost"], json!({"target": t.0, "source": 0}));
}

// ---- (11): S failures ----

#[tokio::test]
async fn s_truncated_refused_empty_or_oversized_is_an_error() {
    let big = "x".repeat(crate::MAX_SOURCE_TEXT + 1);
    let refusal = reply_blocks(S_MODEL, json!([{"type": "text", "text": ""}]), "refusal");
    let cases = [
        (
            s_reply("The answer is", "max_tokens"),
            SourceProblem::Truncated,
        ),
        (refusal, SourceProblem::Refused),
        (s_reply("   ", "end_turn"), SourceProblem::Empty),
        (
            s_reply(&big, "end_turn"),
            SourceProblem::TooLarge {
                len: big.len(),
                cap: crate::MAX_SOURCE_TEXT,
            },
        ),
    ];
    for (reply, want) in cases {
        let fake = Arc::new(FakeTransport::new());
        let s = session(apples(), &free_client(&fake));
        fake.push_raw(reply);
        match s.serve(UNRELATED).await {
            Err(ServeError::Source(ref got)) => assert_eq!(got, &want),
            other => panic!("expected {want:?}, got {other:?}"),
        }
        assert_eq!(roles(&fake), (0, 1));
        // A reply S sent is reported at its usage; a free client's refusal carries no charge.
        let s_cost = if want == SourceProblem::Refused {
            MicroUsd::ZERO
        } else {
            price(S_MODEL, 100, 50)
        };
        let rec = assert_record(
            &s,
            "error",
            Some("source"),
            Some(MicroUsd::ZERO),
            Some(s_cost),
        );
        assert_eq!(rec["fallback_reason"], json!("below-threshold"), "{want:?}");
        assert_eq!(rec["s_model"], json!(S_MODEL), "{want:?}: {rec}");
        assert_eq!(rec["source_problem"], json!(want.code()), "{want:?}: {rec}");
        assert_eq!(rec["call"], json!("source"), "{want:?}: {rec}");
    }
}

#[tokio::test]
async fn s_stop_reason_stays_escaped_in_the_error() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fake.push_raw(s_reply("The answer is 1.", "pause\u{1b}[31m\nturn"));
    let e = s.serve(UNRELATED).await.unwrap_err();
    let text = e.to_string();
    assert!(!text.contains('\u{1b}') && !text.contains('\n'), "{text:?}");
    assert!(text.contains(r"pause\u{1b}[31m\nturn"), "{text}");
    assert_eq!(roles(&fake), (0, 1));
    // The record names the problem by its code; the stop reason's text never reaches it.
    let rec = record_of(&s, "error", Some("source"));
    assert_eq!(rec["source_problem"], json!("not-end-turn"), "{rec}");
    assert_eq!(rec["call"], json!("source"), "{rec}");
    assert_eq!(rec["fallback_reason"], json!("below-threshold"), "{rec}");
    assert!(!rec.to_string().contains("pause"), "{rec}");
}

// ---- (12): E1, refusals at open ----

#[tokio::test]
async fn t_model_mismatch_is_refused_at_open_and_s_may_differ() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Target).model = "claude-sonnet-5-5".to_owned();
    let other_t = Arc::new(LlmClient::fake(roles, Arc::clone(&fake)));
    let r = session_built_by(apples(), env(&client, roomy()), &provenance(&other_t, None));
    assert!(matches!(r, Err(OpenError::TargetMismatch)), "{r:?}");
    // A fallback chain T was not validated with is refused too.
    let mut roles = RoleConfigs::defaults();
    roles.get_mut(Role::Target).fallbacks = vec![S_MODEL.to_owned()];
    let chained = Arc::new(LlmClient::fake(roles, Arc::clone(&fake)));
    let r = session_built_by(apples(), env(&chained, roomy()), &provenance(&client, None));
    assert!(matches!(r, Err(OpenError::TargetMismatch)), "{r:?}");
    // S may differ: allowed and reported.
    let undeclared = provenance(&client, None);
    let s = session_built_by(apples(), env(&client, roomy()), &undeclared).unwrap();
    assert!(s.source_differs());
    assert!(!session(apples(), &client).source_differs());
    assert_eq!(fake.calls(), 0);
}

/// Opens a missing store under `env` (M5/15b: `open` reads no environment).
async fn open_missing(env: ServeEnv) -> Result<ServeSession, OpenError> {
    let keys = crate::tests::private_tempdir();
    let key = StoreKey::at(&keys.path().join("store.key")).unwrap();
    let store = CacheStore::new(keys.path().join("no-such-store"), key);
    ServeSession::open(store, env).await
}

/// A paid client over `fake` that records every exchange into `fixtures` (M5/15b A2), its
/// guard capped at `run_cap` micro-dollars, its ledger in `ledger`.
fn recording_client(
    fake: &Arc<FakeTransport>,
    ledger: &tempfile::TempDir,
    fixtures: &tempfile::TempDir,
    run_cap: u64,
) -> Arc<LlmClient> {
    let ledger_path = ledger.path().join("ledger.jsonl");
    let guard = BudgetGuard::for_tests(BudgetConfig {
        run_cap: MicroUsd(run_cap),
        monthly_cap: MicroUsd(100_000_000),
        run_id: format!("arc-serve-test:{}", ledger_path.display()),
        ledger_path,
        lock_timeout: Duration::from_secs(5),
    })
    .unwrap();
    let secret = secrecy::SecretString::from("not-a-real-key-0123456789".to_owned());
    let client = LlmClient::fake_paid_recording(
        RoleConfigs::defaults(),
        Arc::clone(fake),
        guard,
        fixtures.path(),
        secret,
    );
    Arc::new(client.unwrap())
}

/// E1 and M5/15b (D75 a): the recording and run-cap refusals judge the client the session
/// will use, never an environment (`open` takes none, so a lookup saying `ARC_RECORD=0` or
/// `ARC_BUDGET_USD=5` cannot lift them).
#[tokio::test]
async fn live_session_refuses_recording_and_a_run_cap_below_the_serve_cap() {
    let fake = Arc::new(FakeTransport::new());
    let dir = crate::tests::private_tempdir();
    let fixtures = crate::tests::private_tempdir();
    let cap = MaxServeCost::from_usd(0.5).unwrap();
    // A2: a client that records is refused, whatever anything else says.
    let recording = recording_client(&fake, &dir, &fixtures, 5_000_000);
    assert!(recording.records_fixtures());
    let r = open_missing(env(&recording, cap));
    assert!(matches!(r.await, Err(OpenError::Recording)));
    // A3: a client whose own guard is capped below the per-serve cap is refused with its cap.
    let low = paid_client(&fake, &dir, 10_000);
    match open_missing(env(&low, cap)).await {
        Err(OpenError::RunCapBelowServeCap { run_cap, cap }) => {
            assert_eq!((run_cap, cap), (MicroUsd(10_000), MicroUsd(500_000)));
        }
        other => panic!("expected RunCapBelowServeCap, got {other:?}"),
    }
    // A4: not recording and within its own cap (exactly the serve cap), the open goes on to
    // the store (missing here), with no environment at all.
    let paid = paid_client(&fake, &dir, 500_000);
    let r = open_missing(env(&paid, cap));
    assert!(matches!(r.await, Err(OpenError::Store(_))));
    // M5/10b2 B7: the explicit setting (`arc serve --record-fixtures`) lifts E1's refusal, and
    // only that one: the client's run cap is still checked.
    let mut lifted = env(&recording, cap);
    lifted.record_fixtures = true;
    let r = open_missing(lifted);
    assert!(matches!(r.await, Err(OpenError::Store(_))));
    let low_recording = recording_client(&fake, &dir, &fixtures, 100_000);
    let mut lifted = env(&low_recording, cap);
    lifted.record_fixtures = true;
    match open_missing(lifted).await {
        Err(OpenError::RunCapBelowServeCap { run_cap, .. }) => {
            assert_eq!(run_cap, MicroUsd(100_000));
        }
        other => panic!("expected RunCapBelowServeCap, got {other:?}"),
    }
    // A free client never records and has no guard.
    let free = free_client(&fake);
    let r = open_missing(env(&free, cap));
    assert!(matches!(r.await, Err(OpenError::Store(_))));
    // A calibration of another profile is refused before the store is read.
    let mut other = env(&free, cap);
    other.embedder_identity = EmbedderIdentity::for_tests(32);
    assert!(matches!(
        open_missing(other).await,
        Err(OpenError::CalibrationProfile)
    ));
    assert_eq!(fake.calls(), 0);
}

/// M5/15b A4 (fix r2, reviewer-tests m5): the refusal order is unchanged: a client that both
/// records and is capped below the serve cap is refused for recording first.
#[tokio::test]
async fn recording_is_refused_before_the_run_cap() {
    let fake = Arc::new(FakeTransport::new());
    let dir = crate::tests::private_tempdir();
    let fixtures = crate::tests::private_tempdir();
    let cap = MaxServeCost::from_usd(0.5).unwrap();
    let both = recording_client(&fake, &dir, &fixtures, 10_000);
    assert!(matches!(
        open_missing(env(&both, cap)).await,
        Err(OpenError::Recording)
    ));
    assert_eq!(fake.calls(), 0);
}

#[test]
fn open_without_tokio_returns_runtime_error() {
    let fake = Arc::new(FakeTransport::new());
    let e = env(&free_client(&fake), roomy());
    let mut fut = std::pin::pin!(open_missing(e));
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(Err(OpenError::Runtime(_))) => {}
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

// ---- (13): the residual ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_root_right_only_on_its_seed_is_served_on_a_new_numbers_variant() {
    // Nothing at serve recomputes the answer, and Stage 2 only ran the seed question: a root
    // that returns the seed's answer (4) for every input is served when the answer has the
    // recorded kind (D67 residual, out of scope).
    let fake = Arc::new(FakeTransport::new());
    let (_store, s) = opened::opened(pen(whole(), "the seed half"), &free_client(&fake)).await;
    fake.push_raw(extraction(json!([10])));
    let served = s
        .serve("A pen costs 10 dollars. What is half the price?")
        .await;
    let served = served.unwrap();
    let hit = hit(&served);
    assert_eq!(
        hit.answer,
        json!(4),
        "half of 10 is 5, but the cache serves 4"
    );
    assert_eq!(hit.coverage, Coverage::Extrapolated);
    assert_eq!(roles(&fake), (1, 0));
    let rec = assert_record(&s, "hit", None, Some(price(T_MODEL, 100, 50)), None);
    assert_eq!(rec["answer_check"], json!("ok"));
}

// ---- E2: the question checks; 08e1 review: MeterBusy; SourceAnswer.cost ----

#[tokio::test]
async fn blank_or_oversized_question_is_an_input_error_with_nothing_sent() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = env(&client, roomy());
    e.config.max_query_bytes = 64;
    let s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    for q in ["", "  \n ", &"7 ".repeat(40)] {
        let r = s.serve(q).await;
        assert!(matches!(r, Err(ServeError::Input { .. })), "{q:?}: {r:?}");
    }
    assert_eq!(fake.calls(), 0);
}

#[test]
fn a_busy_meter_is_its_own_error() {
    let e = busy(ServeError::Dispatch(DispatchError::MeterBusy(MeterBusy)));
    assert!(matches!(e, ServeError::Busy), "{e:?}");
    assert!(e.to_string().contains("still running"), "{e}");
    let other = busy(ServeError::Dispatch(DispatchError::NotLoaded));
    assert!(matches!(
        other,
        ServeError::Dispatch(DispatchError::NotLoaded)
    ));
}

#[tokio::test]
async fn source_cost_is_never_zero_for_an_unpriced_model_or_zero_usage() {
    // A served model outside the price table: priced at the table's dearest rates.
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let s = session(apples(), &client);
    fake.push_raw(priced_reply(
        "claude-mystery-9",
        "The answer is Paris.",
        100,
        50,
    ));
    let served = s.serve(UNRELATED).await.unwrap();
    let cost = source(&served).source.cost;
    // The dearest rates are Opus 5.5's: 100 x $4 + 50 x $20 per million tokens.
    assert_eq!(cost, MicroUsd(1_400));
    assert_eq!((served.cost, roles(&fake)), (cost, (0, 1)));
    // A reply whose usage prices to zero: S's worst case, never zero.
    fake.push_raw(priced_reply(S_MODEL, "The answer is Paris.", 0, 0));
    let served = s.serve(UNRELATED).await.unwrap();
    let w = worst(&client, UNRELATED);
    assert_eq!(source(&served).source.cost, w);
    assert_eq!(served.cost, w);
    // 08f2 r3 (A6): the per-role report and the record say the same (D67 d), and the total
    // is the sum of the roles.
    assert_eq!(served.role_cost.source, Some(w));
    assert_eq!(served.cost, served.role_cost.target.saturating_add(w));
    assert_record(
        &s,
        "fallback",
        Some("below-threshold"),
        Some(MicroUsd::ZERO),
        Some(w),
    );
    assert_eq!(roles(&fake), (0, 2));
    // On a paid client the guard flags the unknown model: an error, nothing served.
    let dir = crate::tests::private_tempdir();
    let paid = paid_client(&fake, &dir, 5_000_000);
    let s = session(apples(), &paid);
    fake.push_raw(priced_reply(
        "claude-mystery-9",
        "The answer is Paris.",
        100,
        50,
    ));
    let r = s.serve(UNRELATED).await;
    assert!(
        matches!(
            r,
            Err(ServeError::Budget {
                call: Call::Source,
                ..
            })
        ),
        "{r:?}"
    );
    // Sent, then flagged: the unknown model is in the reply.
    assert_eq!(roles(&fake), (0, 3));
}

mod r2;
