// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default, clippy::many_single_char_names)]

use std::num::NonZeroU32;

use arc_core::Value;
use arc_embed::FakeEmbedder;
use arc_host::HostConfig;
use arc_llm::wire::MessagesRequest;
use arc_llm::{FakeTransport, LlmClient, RoleConfigs};

use super::*;
use crate::BuilderConfig;
use crate::implement::Stage;
use crate::test_support::{
    ADD_DESC, ADD_RS, ENTRY_RS, Env, FRACTION, FailOn, GOLDEN, MORNING, MULTIPLY_DESC, MULTIPLY_RS,
    PASS, QUERY, ROOT_DESC, TRANSCRIPT, analysis, body, budget, builder_with, cost_of, data,
    env_with, estimate, extracted, fail, judge_with, patched, phase3_reply, reask_problems, script,
    seed_query, seed_texts, system_text, texts,
};

const TOTAL: &str = "total apples picked";

/// The seed analysis (`test_support`), with distinct format examples (to check slot order).
fn root_analysis() -> Analysis {
    let mut a = analysis();
    a.parameters.parameters[1].format_example = "0.5".into();
    a
}

/// The root and its callees in the library.
fn env() -> Env {
    let host = HostConfig::default();
    env_with(
        &host,
        &host,
        &[
            (MULTIPLY_DESC, MULTIPLY_RS),
            (ADD_DESC, ADD_RS),
            (ROOT_DESC, ENTRY_RS),
        ],
    )
}

/// N extraction rounds, `retries` format retries.
fn cfg(rounds: u8, retries: u32) -> BuilderConfig {
    let mut c = BuilderConfig::default();
    c.extraction_round_trips = rounds;
    c.max_format_retries = retries;
    c
}

/// One validation: its result and T's and J's requests.
struct Out {
    result: Result<RootValidation, RootError>,
    t: Vec<MessagesRequest>,
    j: Vec<MessagesRequest>,
}

/// The inputs of one validation, defaults from the tests' constants.
struct Case<'a> {
    analysis: Analysis,
    query: &'a str,
    transcript: &'a str,
    golden: &'a str,
}

impl Case<'_> {
    fn texts(&self) -> RootTexts<'_> {
        RootTexts {
            query: self.query,
            transcript: self.transcript,
            golden: self.golden,
        }
    }
}

/// The default case with `query`, which extends [`QUERY`]: the template gets the same tail, so
/// it still gives the query back (D68 d).
fn tail_case(query: &str) -> Case<'_> {
    let tail = query.strip_prefix(QUERY).unwrap();
    let mut case = Case {
        query,
        ..Case::default()
    };
    case.analysis.parameters.template.push_str(tail);
    case
}

impl Default for Case<'_> {
    fn default() -> Self {
        Self {
            analysis: root_analysis(),
            query: QUERY,
            transcript: TRANSCRIPT,
            golden: GOLDEN,
        }
    }
}

async fn validate(t_replies: &[&str], j_replies: &[&str], cfg: BuilderConfig, env: &Env) -> Out {
    validate_case(&Case::default(), t_replies, j_replies, cfg, env).await
}

async fn validate_case(
    case: &Case<'_>,
    t_replies: &[&str],
    j_replies: &[&str],
    cfg: BuilderConfig,
    env: &Env,
) -> Out {
    let (t_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&t_fake, t_replies);
    script(&j_fake, j_replies);
    let b = builder_with(&t_fake, RoleConfigs::defaults(), cfg.clone());
    let j = judge_with(&b, &j_fake, cfg);
    let (a, library) = (&case.analysis, env.library());
    let result = b.validate_root(a, case.texts(), env, &j, &library).await;
    Out {
        result,
        t: t_fake.requests(),
        j: j_fake.requests(),
    }
}

#[track_caller]
fn passed(r: Result<RootValidation, RootError>) -> ValidatedRoot {
    match r {
        Ok(RootValidation::Passed(root)) => root,
        other => panic!("expected a pass, got {other:?}"),
    }
}

#[track_caller]
fn failed(r: Result<RootValidation, RootError>) -> RootFailure {
    match r {
        Ok(RootValidation::Failed(f)) => f,
        other => panic!("expected a failure, got {other:?}"),
    }
}

fn spec(description: &str, format_example: &str) -> ParameterSpec {
    ParameterSpec {
        description: description.into(),
        format_example: format_example.into(),
        valid_range: "a non-negative number".into(),
    }
}

/// The record of the seed root in `env`'s library.
fn expected_record(env: &Env) -> EntryRecord {
    let library = env.library();
    let module = library.registry().get_exact(ROOT_DESC).unwrap();
    EntryRecord {
        root: ROOT_DESC.into(),
        component: library.entry(ROOT_DESC).unwrap().component.clone(),
        digest: module.digest(),
        template: root_analysis().parameters.template,
        parameters: vec![spec(MORNING, "3"), spec(FRACTION, "0.5")],
        contracts: crate::test_support::seed_contracts(),
        answer_output: Some(TOTAL.into()),
        tested: vec![vec![json!(24), json!(0.5)]],
    }
}

/// C0 (D67 b), with 09c's Stage 2 witness rule (D68 d, round-1 triage F1): the tested tuples
/// are the distinct value tuples, in slot order, of Stage 1 and each passing Stage 2 round
/// whose values render the seed query back. A round that passes with other values (`30` for
/// the seed's `24`) is still a passed round, but its tuple is never a fast-accept witness; a
/// tuple equal to the seed by value (`24.0`) is the seed's.
#[tokio::test]
async fn tested_tuples_are_the_seed_and_the_tuples_that_render_it_back() {
    let env = env();
    let seed = vec![json!(24), json!(0.5)];
    let (thirty, again) = (extracted(30, 0.5), extracted(24.0, 0.5));
    assert!(again.contains("24.0"), "{again}");
    let o = validate(
        &[&phase3_reply(), &thirty, &again],
        &[PASS; 4],
        cfg(3, 0),
        &env,
    )
    .await;
    // Every round ran (T once per round).
    assert_eq!(o.t.len(), 3);
    let tested = &passed(o.result).record().tested.clone();
    assert_eq!(tested, std::slice::from_ref(&seed));
    // All rounds with other values: the seed alone.
    let replies = [extracted(30, 0.5), extracted(40, 0.25), extracted(8, 2)];
    let replies: Vec<&str> = replies.iter().map(String::as_str).collect();
    let o = validate(&replies, &[PASS; 4], cfg(3, 0), &env).await;
    assert_eq!(passed(o.result).record().tested, vec![seed]);
}

/// D68 b's drop of a Stage 2 tuple that may hold a secret, on the validated root itself: since
/// 09c's witness rule (D68 d) a build keeps a Stage 2 tuple only when it renders the seed query
/// back, so the drop is shown here. The seed tuple is never dropped; the rest keep their order.
#[tokio::test]
async fn drop_tested_keeps_the_seed_and_the_order_of_the_rest() {
    let o = validate_case(
        &Case::default(),
        &[&phase3_reply()],
        &[PASS, PASS],
        cfg(1, 0),
        &env(),
    )
    .await;
    let mut root = passed(o.result);
    root.record.tested = vec![
        vec![json!("secret")],
        vec![json!("a")],
        vec![json!("secret")],
        vec![json!("b")],
    ];
    let dropped = root.drop_tested(|t| t[0] == json!("secret"));
    assert_eq!(dropped, 1);
    assert_eq!(
        root.record().tested,
        vec![vec![json!("secret")], vec![json!("a")], vec![json!("b")]]
    );
}

/// A root whose second planned output ("item count") holds the same number as the total.
fn two_output_root() -> String {
    let total = r#"store("total apples picked", &number_json(total))?;"#;
    assert!(ENTRY_RS.contains(total));
    let both = format!("store(\"item count\", &number_json(total))?;\n    {total}");
    ENTRY_RS.replace(total, &both)
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// C0 (spec review B6): with several planned outputs no output is picked by value, even when
/// one of them holds the golden label's number (a match by value could pick an output that
/// only coincides with the answer). Since M5/13 A3 (D72 a) such a plan is refused before any
/// call or run: the root stores exactly one output.
#[tokio::test]
async fn incidental_golden_match_does_not_select_item_count() {
    let source = two_output_root();
    let mut case = Case::default();
    let plan = &mut case.analysis.plan;
    let root_id = plan.root.clone();
    let root = plan.functions.iter_mut().find(|f| f.id == root_id).unwrap();
    root.outputs = vec!["item count".into(), TOTAL.into()];
    let functions = &case.analysis.plan.functions;
    let io = |desc: &str| {
        let f = functions.iter().find(|f| f.description == desc).unwrap();
        (strs(&f.inputs), strs(&f.outputs))
    };
    let (m, a, r) = (io(MULTIPLY_DESC), io(ADD_DESC), io(ROOT_DESC));
    let host = HostConfig::default();
    let env = crate::test_support::env_full(
        &host,
        &host,
        Arc::new(FakeEmbedder::new(256).unwrap()),
        &[
            (MULTIPLY_DESC, MULTIPLY_RS, &m.0, &m.1),
            (ADD_DESC, ADD_RS, &a.0, &a.1),
            (ROOT_DESC, &source, &r.0, &r.1),
        ],
    );
    let case = Case {
        golden: "36",
        ..case
    };
    let o = validate_case(&case, &[&phase3_reply()], &[PASS], cfg(1, 0), &env).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            let want = "lists 2 outputs: the root stores exactly one output, the final answer";
            assert!(problems.iter().any(|p| p.contains(want)), "{problems:?}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

/// D67 b (Codex r1 M6): a plan whose root outputs differ from the library entry's is refused
/// before any call or run, since the saved record would not load.
#[tokio::test]
async fn root_validation_refuses_library_output_mismatch() {
    let source = two_output_root();
    let case = Case::default();
    let functions = &case.analysis.plan.functions;
    let io = |desc: &str| {
        let f = functions.iter().find(|f| f.description == desc).unwrap();
        (strs(&f.inputs), strs(&f.outputs))
    };
    let (m, a, r) = (io(MULTIPLY_DESC), io(ADD_DESC), io(ROOT_DESC));
    let both = ["item count", TOTAL];
    let host = HostConfig::default();
    let env = crate::test_support::env_full(
        &host,
        &host,
        Arc::new(FakeEmbedder::new(256).unwrap()),
        &[
            (MULTIPLY_DESC, MULTIPLY_RS, &m.0, &m.1),
            (ADD_DESC, ADD_RS, &a.0, &a.1),
            (ROOT_DESC, &source, &r.0, &both),
        ],
    );
    assert_eq!(r.1, [TOTAL], "the plan lists one output");
    let o = validate_case(&case, &[&phase3_reply()], &[PASS], cfg(1, 0), &env).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            let want = "has other outputs in the library than in the plan";
            assert!(problems.iter().any(|p| p.contains(want)), "{problems:?}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

fn entry_points() -> EntryPoints {
    EntryPoints::new(Arc::new(FakeEmbedder::new(256).unwrap()), 0.5).unwrap()
}

/// The run J was asked to judge.
fn judged(req: &MessagesRequest) -> Value {
    data(req)["function"].clone()
}

#[tokio::test]
async fn passes_and_registers_both_keys() {
    // N = 3 rounds, a committee of 2: 3 T calls; T recovers the Phase 3 values, so only
    // Stage 1's 2 J calls are made (D56; the D44 i bound is (1 + 3) * 2).
    let mut c = cfg(3, 2);
    c.judge_committee_size = 2;
    let t = phase3_reply();
    let env = env();
    let o = validate(&[&t, &t, &t], &[PASS; 8], c, &env).await;
    assert_eq!((o.t.len(), o.j.len()), (3, 2));
    let root = passed(o.result);
    assert_eq!(root.record(), &expected_record(&env));
    assert!(root.record().component.is_file());
    assert_eq!(root.query(), QUERY);

    let mut entries = entry_points();
    entries.register(&root).await.unwrap();
    let reg = entries.registry();
    assert_eq!(reg.len(), 2);
    let template = &expected_record(&env).template;
    let (by_template, by_query) = (
        reg.get_exact(template).unwrap(),
        reg.get_exact(QUERY).unwrap(),
    );
    assert!(Arc::ptr_eq(by_template, by_query), "one shared record");
    assert_eq!(**by_template, expected_record(&env));
    // By similarity, at or above `min_score`.
    let near_query = QUERY.replace("QUERY-SENTINEL ", "");
    let near_template = template.replace("QUERY-SENTINEL ", "");
    for (near, key) in [
        (near_query.as_str(), QUERY),
        (near_template.as_str(), template.as_str()),
    ] {
        let hit = reg.resolve(near).unwrap().expect("close enough");
        assert_eq!(hit.description, key);
        // D49 b: the one threshold rule, never a raw comparison.
        assert!(arc_core::meets_threshold(hit.score, reg.min_score()));
        assert!(Arc::ptr_eq(hit.item, by_query));
    }
    assert!(reg.resolve("zebra xylophone quantum").unwrap().is_none());
}

#[tokio::test]
async fn stage1_uses_phase3_values_and_golden() {
    // T extracts other values, so Stage 2's evidence differs and J judges it.
    let o = validate(&[&extracted(10, 0.5)], &[PASS, PASS], cfg(1, 0), &env()).await;
    passed(o.result);
    assert_eq!(o.j.len(), 2);
    let run = judged(&o.j[0]);
    assert_eq!(run["description"], json!(ROOT_DESC));
    assert_eq!(run["inputs"], json!({MORNING: 24, FRACTION: 0.5}));
    assert_eq!(run["outputs"], json!({TOTAL: 36}));
    let reference = &data(&o.j[0])["reference"];
    assert_eq!(reference["expected_answer"], json!(GOLDEN));
    assert_eq!(reference["transcript"], json!(TRANSCRIPT));
    // Stage 2 judges against the same reference.
    assert_eq!(&data(&o.j[1])["reference"], reference);
}

/// D73 P5 (round-1 amendment, Codex r1 B1): root validation's J requests carry the host's
/// precision flag exactly when the template states a precision, in Stage 1 and Stage 2.
#[tokio::test]
async fn root_validation_tells_j_when_the_question_asks_a_precision() {
    let query = format!("{QUERY} Round the answer to the nearest apple.");
    let case = tail_case(&query);
    let o = validate_case(
        &case,
        &[&extracted(10, 0.5)],
        &[PASS, PASS],
        cfg(1, 0),
        &env(),
    )
    .await;
    passed(o.result);
    assert_eq!(o.j.len(), 2);
    for j in &o.j {
        assert_eq!(
            data(j)["reference"]["question_states_precision"],
            json!(true)
        );
        // Round-2 amendment (Codex r2 B1, row 1): both stages judge the root's run.
        assert_eq!(data(j)["reference"]["root"], json!(true));
    }
    let o = validate(&[&extracted(10, 0.5)], &[PASS, PASS], cfg(1, 0), &env()).await;
    passed(o.result);
    for j in &o.j {
        let reference = &data(j)["reference"];
        assert!(
            reference.get("question_states_precision").is_none(),
            "{reference}"
        );
    }
}

/// M5/13 A2 (D72 a): Stage 1 refuses a root whose answer on the seed values breaks the answer
/// contract (kind or bounds), before J and T, with feedback naming the rule; no entry.
#[tokio::test]
async fn stage1_refuses_an_answer_outside_the_answer_contract() {
    let env = env();
    // The root answers 36. A text contract has no bounds; the bounded one fits Phase 1's
    // expected output (Phase 3's own check) but not the root's answer.
    for (kind, min, max, needle) in [
        (crate::artifacts::Kind::Text, None, None, "not of kind text"),
        (
            crate::artifacts::Kind::Number,
            Some(0),
            Some(10),
            "above the maximum 10",
        ),
    ] {
        let mut case = Case::default();
        case.analysis.isolation.expected_output = "9".into();
        let answer = &mut case.analysis.contracts.answer;
        (answer.kind, answer.min, answer.max) = (kind, min.map(Into::into), max.map(Into::into));
        let o = validate_case(&case, &[&phase3_reply()], &[PASS], cfg(3, 2), &env).await;
        let f = failed(o.result);
        assert_eq!((f.stage, f.extracted), (RootStage::Correctness, None));
        // A distinct reason, not "the run failed" (review round 1, rust m1).
        match f.reason {
            RootFailReason::OutputsRefused { feedback } => {
                assert_eq!(feedback.len(), 1, "{feedback:?}");
                assert_eq!(feedback[0].stage, Stage::Outputs);
                let m = &feedback[0].message;
                assert!(m.contains("answer contract") && m.contains(needle), "{m}");
                assert!(m.contains(TOTAL), "{m}");
            }
            other => panic!("expected a refused answer, got {other:?}"),
        }
        assert_eq!((o.t.len(), o.j.len()), (0, 0), "{needle}");
    }
}

/// The afternoon amount, an intermediate of the seed root (12 on the seed values).
const AFTERNOON_OUT: &str = "apples picked in the afternoon";

/// The seed root, also storing [`AFTERNOON_OUT`] before the total when `when` (a Rust
/// condition on `morning`) holds.
fn extra_store_root(when: &str) -> String {
    let total = r#"store("total apples picked", &number_json(total))?;"#;
    let both = format!(
        "if {when} {{ store(\"{AFTERNOON_OUT}\", &number_json(afternoon))?; }}\n    {total}"
    );
    patched(ENTRY_RS, total, &both)
}

/// An environment whose library holds `source` as the root, with `case`'s planned inputs and
/// outputs for every function.
fn env_for(case: &Case<'_>, source: &str) -> Env {
    let functions = &case.analysis.plan.functions;
    let io = |desc: &str| {
        let f = functions.iter().find(|f| f.description == desc).unwrap();
        (strs(&f.inputs), strs(&f.outputs))
    };
    let (m, a, r) = (io(MULTIPLY_DESC), io(ADD_DESC), io(ROOT_DESC));
    let host = HostConfig::default();
    crate::test_support::env_full(
        &host,
        &host,
        Arc::new(FakeEmbedder::new(256).unwrap()),
        &[
            (MULTIPLY_DESC, MULTIPLY_RS, &m.0, &m.1),
            (ADD_DESC, ADD_RS, &a.0, &a.1),
            (ROOT_DESC, source, &r.0, &r.1),
        ],
    )
}

/// M5/13 A6 (D72 a; review round 1, security M1's PoC): one root source storing the afternoon
/// amount and the total, under two plans naming either as the root's one output. Before A6,
/// J's requests were byte-identical for both (J sees every stored output) and the plan naming
/// the intermediate was saved with it as the served answer. Now Stage 1 refuses both before J
/// and T, naming the output the plan does not list; no entry.
#[tokio::test]
async fn stage1_refuses_a_root_storing_other_outputs_than_planned() {
    let source = extra_store_root("true");
    for (planned, extra) in [(TOTAL, AFTERNOON_OUT), (AFTERNOON_OUT, TOTAL)] {
        let mut case = Case {
            golden: "36",
            ..Case::default()
        };
        let plan = &mut case.analysis.plan;
        let root_id = plan.root.clone();
        let root = plan.functions.iter_mut().find(|f| f.id == root_id).unwrap();
        root.outputs = vec![planned.into()];
        let env = env_for(&case, &source);
        let o = validate_case(&case, &[&phase3_reply()], &[PASS; 4], cfg(1, 0), &env).await;
        let f = failed(o.result);
        assert_eq!((f.stage, f.extracted), (RootStage::Correctness, None));
        match f.reason {
            RootFailReason::OutputsRefused { feedback } => {
                assert_eq!(feedback.len(), 1, "{feedback:?}");
                assert_eq!(feedback[0].stage, Stage::Outputs);
                let m = &feedback[0].message;
                assert!(m.contains(extra), "{planned}: {m}");
                assert!(m.contains("exactly one output"), "{planned}: {m}");
            }
            other => panic!("{planned}: expected refused outputs, got {other:?}"),
        }
        assert_eq!((o.t.len(), o.j.len()), (0, 0), "{planned}");
    }
}

/// M5/13 A6: a Stage 2 round whose run stores another output than the planned one fails
/// before J (here the root stores the afternoon amount only off the seed values, so Stage 1
/// passes and the first round, with 30 apples, fails).
#[tokio::test]
async fn stage2_round_fails_when_the_root_stores_other_outputs() {
    let case = Case::default();
    let env = env_for(&case, &extra_store_root("morning != 24.0"));
    let t = extracted(30, 0.5);
    let o = validate_case(&case, &[&t], &[PASS; 4], cfg(2, 0), &env).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Extraction { round: 0 });
    assert!(f.extracted.is_some());
    match f.reason {
        RootFailReason::OutputsRefused { feedback } => {
            assert_eq!(feedback.len(), 1, "{feedback:?}");
            assert!(feedback[0].message.contains(AFTERNOON_OUT), "{feedback:?}");
        }
        other => panic!("expected refused outputs, got {other:?}"),
    }
    // Stage 1's one J call; the failing round reaches neither J nor a second round.
    assert_eq!((o.t.len(), o.j.len()), (1, 1));
}

/// M5/13 A2 (review round 1, tests M1): "Stage 2 is unchanged": the answer-contract check runs
/// on the seed values only (Stage 2 checks the stored outputs, A6, not the contract). A Stage 2
/// round whose answer (100 + 50 = 150) is above the answer contract's max (100) but which J
/// passes still passes validation, as before 13a.
#[tokio::test]
async fn stage2_does_not_check_the_answer_contract() {
    let env = env();
    let mut case = Case::default();
    case.analysis.contracts.answer.max = Some(100.into());
    let t = extracted(100, 0.5);
    let o = validate_case(&case, &[&t], &[PASS; 2], cfg(1, 0), &env).await;
    passed(o.result);
    assert_eq!((o.t.len(), o.j.len()), (1, 2));
}

#[tokio::test]
async fn stage1_fail_makes_no_t_call() {
    let env = env();
    let o = validate(
        &[&phase3_reply()],
        &[&fail(&["wrong total"])],
        cfg(3, 2),
        &env,
    )
    .await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Correctness);
    let critiques = vec!["wrong total".to_owned()];
    let reason = RootFailReason::JudgeFailed {
        member: 0,
        critiques,
    };
    assert_eq!((f.reason, f.extracted), (reason, None));
    assert_eq!((o.t.len(), o.j.len()), (0, 1));

    // A failed run (a non-number value: the guest returns Err) fails Stage 1 without J or T.
    let mut case = Case::default();
    case.analysis.parameters.parameters[0].value = json!("many");
    // A text contract, so the caller checks (D67 a) let the guest see it.
    let text = &mut case.analysis.contracts.parameters[0];
    (text.kind, text.min) = (crate::artifacts::Kind::Text, None);
    let query = seed_query(&case.analysis);
    case.query = &query;
    let o = validate_case(&case, &[&phase3_reply()], &[PASS], cfg(3, 2), &env).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Correctness);
    match f.reason {
        RootFailReason::RunFailed { feedback } => {
            assert_eq!(feedback.len(), 1);
            assert_eq!(feedback[0].stage, Stage::Run);
        }
        other => panic!("expected a failed run, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

#[tokio::test]
async fn stage2_runs_on_extracted_values() {
    let t = extracted(10, 0.5);
    let o = validate(&[&t], &[PASS, PASS], cfg(1, 0), &env()).await;
    passed(o.result);
    let run = judged(&o.j[1]);
    assert_eq!(run["inputs"], json!({MORNING: 10, FRACTION: 0.5}));
    assert_eq!(run["outputs"], json!({TOTAL: 15}));
}

#[tokio::test]
async fn extracted_values_take_the_v_shapes() {
    // B9 (D61 e): a record, written as `{name, value}` pairs, is decoded to an object; under
    // the seed's scalar contract it then fails the contract check before the root runs
    // (D67 a, B4; before D67 the root ran on it and failed), which ends Stage 2 with the values.
    let record = json!([{"name": "children", "value": 1}, {"name": "adults", "value": 2}]);
    let t = extracted(&record, 0.5);
    let o = validate(&[&t, &t], &[PASS, PASS], cfg(2, 2), &env()).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Extraction { round: 0 });
    assert_eq!(
        f.reason,
        RootFailReason::ContractBroken {
            violations: vec![Violation {
                kind: crate::ViolationKind::Type,
                message: "parameter {{1}} is not a scalar".to_owned(),
            }]
        }
    );
    let values = json!({MORNING: {"children": 1, "adults": 2}, FRACTION: 0.5});
    assert_eq!(f.extracted.map(Value::Object), Some(values));
    assert_eq!((o.t.len(), o.j.len()), (1, 1));

    // B2, B4 (D61 f 2): a value outside `V` (an object, a list nested three deep) is a model
    // error after one T call, not a failed round, with retries at their ceiling.
    for odd in [json!({"children": [1, 2]}), json!([[[1]]])] {
        let t = extracted(&odd, 0.5);
        let ok = phase3_reply();
        let c = cfg(1, crate::config::MAX_FORMAT_RETRIES_CEILING);
        let o = validate(&[&t, &ok], &[PASS, PASS], c, &env()).await;
        match o.result {
            Err(RootError::Model { source }) => assert!(
                matches!(
                    *source,
                    PhaseError::Schema {
                        phase: Phase::Extraction { round: 0 },
                        ..
                    }
                ),
                "{source:?}"
            ),
            other => panic!("expected a model error, got {other:?}"),
        }
        assert_eq!((o.t.len(), o.j.len()), (1, 1), "{odd}");
    }
}

/// B4 (D61 e): T's positional values map to the parameter descriptions in slot order.
#[tokio::test]
async fn values_map_to_descriptions_in_slot_order() {
    let o = validate(&[&extracted(10, 0.25)], &[PASS, PASS], cfg(1, 0), &env()).await;
    passed(o.result);
    let run = judged(&o.j[1]);
    assert_eq!(run["inputs"], json!({MORNING: 10, FRACTION: 0.25}));
}

/// T's reply schema (D61 e), golden.
const T_SCHEMA: &str = r##"{"type":"object","properties":{"values":{"type":"array","items":{"$ref":"#/$defs/value"}}},"required":["values"],"additionalProperties":false,"$defs":{"scalar":{"type":["string","number","boolean","null"]},"pair":{"type":"object","properties":{"name":{"type":"string"},"value":{"$ref":"#/$defs/scalar"}},"required":["name","value"],"additionalProperties":false},"value":{"anyOf":[{"$ref":"#/$defs/scalar"},{"type":"array","items":{"$ref":"#/$defs/scalar"}},{"type":"array","items":{"type":"array","items":{"$ref":"#/$defs/scalar"}}},{"type":"array","items":{"$ref":"#/$defs/pair"}}]}}}"##;

#[tokio::test]
async fn t_request_carries_only_specs_and_round() {
    let t = phase3_reply();
    let o = validate(&[&t, &t, &t], &[PASS; 4], cfg(3, 0), &env()).await;
    passed(o.result);
    assert_eq!(o.t.len(), 3);
    let specs = json!([
        {"description": MORNING, "format_example": "3", "valid_range": "a non-negative number"},
        {"description": FRACTION, "format_example": "0.5", "valid_range": "a non-negative number"},
    ]);
    for (round, req) in o.t.iter().enumerate() {
        assert_eq!(req.model, "claude-haiku-5-5", "T's role config");
        assert!(system_text(req).starts_with("You are T"));
        let expected = json!({"round": round, "query": QUERY, "parameters": specs});
        assert_eq!(data(req), expected);
        // B1 (D61 e, g): T's schema, and a prompt describing positional values.
        let format = serde_json::to_string(req.format().unwrap()).unwrap();
        assert_eq!(
            format,
            format!(r#"{{"type":"json_schema","schema":{T_SCHEMA}}}"#)
        );
        let system = system_text(req);
        assert!(!system.contains("```"), "{system}");
        assert!(system.contains("\"values\" (array)"), "{system}");
        assert!(
            system.contains("in the order \"parameters\" lists them"),
            "{system}"
        );
        // The schema names `value` (its `$defs`); the messages must not carry Phase 3's values.
        let sent = serde_json::to_string(&req.messages).unwrap() + &system;
        for absent in [
            "picks {{1}} apples",
            "TRANSCRIPT-SENTINEL",
            "GOLDEN-SENTINEL",
            "\"value\"",
        ] {
            assert!(!sent.contains(absent), "{absent} in T's request");
        }
    }
}

#[tokio::test]
async fn invalid_extraction_is_reasked_then_fails_round() {
    // Semantic problems (D61 f 3): a wrong count, a repeated record name.
    let ok = phase3_reply();
    let missing = json!({"values": [24]}).to_string();
    let extra = json!({"values": [24, 0.5, 1]}).to_string();
    let pairs = json!([{"name": "a", "value": 1}, {"name": "a", "value": 2}]);
    let repeated = json!({"values": [24, pairs]}).to_string();
    let t = [ok.as_str(), &missing, &extra, &repeated, &ok];
    let o = validate(&t, &[PASS; 4], cfg(3, 2), &env()).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Extraction { round: 1 });
    let RootFailReason::ExtractionInvalid { problems } = f.reason else {
        panic!("expected an invalid extraction, got {:?}", f.reason);
    };
    assert_eq!(problems, ["value 2 repeats the record name \"a\""]);
    assert_eq!(f.extracted, None);
    // Round 0 (one call), round 1 (1 + 2 retries); J for Stage 1 only (round 0 recovered the
    // Phase 3 values: J's pass is reused, D56).
    assert_eq!((o.t.len(), o.j.len()), (4, 1));
    let reask = &texts(&o.t[2]);
    assert_eq!(reask.len(), 3);
    let problems = reask_problems(&reask[2].1);
    let count = "there are 1 values, but 2 parameters: write one value per parameter, in order";
    assert_eq!(problems, [count]);
    let reask = &texts(&o.t[3]);
    assert_eq!(reask.len(), 5);
    let problems = reask_problems(&reask[4].1);
    assert!(
        problems[0].starts_with("there are 3 values, but 2"),
        "{problems:?}"
    );
    // The re-ask keeps the schema (D61 f 3: the prompt cache survives).
    assert_eq!(o.t[3].format(), o.t[1].format());
}

#[tokio::test]
async fn first_failing_round_stops_stage2() {
    // Different values each round, so every round is judged (D56 reuses only identical runs).
    let t: Vec<String> = [10, 12, 14, 16, 18].map(|m| extracted(m, 0.5)).to_vec();
    let t: Vec<&str> = t.iter().map(String::as_str).collect();
    let j = [PASS, PASS, PASS, &fail(&["round two is wrong"]), PASS, PASS];
    let o = validate(&t, &j, cfg(5, 2), &env()).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Extraction { round: 2 });
    assert!(matches!(
        f.reason,
        RootFailReason::JudgeFailed { member: 0, .. }
    ));
    let values = json!({MORNING: 14, FRACTION: 0.5});
    assert_eq!(f.extracted.map(Value::Object), Some(values));
    assert_eq!(o.t.len(), 3);
}

#[tokio::test]
async fn t_calls_metered_by_build_budget() {
    // T dear (Opus, many output tokens), J cheap (few output tokens).
    let mut roles = RoleConfigs::defaults();
    let target = roles.get_mut(Role::Target);
    target.model = "claude-opus-5-5".into();
    target.max_tokens = NonZeroU32::new(32_000).unwrap();
    let mut j_roles = RoleConfigs::defaults();
    j_roles.get_mut(Role::Judge).max_tokens = NonZeroU32::new(256).unwrap();
    let env = env();
    let run = |cap: u64| {
        let (roles, j_roles, env) = (roles.clone(), j_roles.clone(), &env);
        async move {
            let (t_fake, j_fake) = (
                Arc::new(FakeTransport::new()),
                Arc::new(FakeTransport::new()),
            );
            script(&t_fake, &[&phase3_reply()]);
            script(&j_fake, &[PASS, PASS]);
            let mut config = cfg(1, 0);
            config.max_build_cost = arc_llm::MicroUsd(cap);
            let builder = builder_with(&t_fake, roles, config.clone());
            let client = LlmClient::fake(j_roles, Arc::clone(&j_fake));
            let judge = Judge::new(Arc::new(client), config, Arc::clone(builder.budget())).unwrap();
            let (lib, analysis) = (env.library(), root_analysis());
            let result = builder
                .validate_root(&analysis, seed_texts(), env, &judge, &lib)
                .await;
            (result, t_fake.requests(), j_fake.requests())
        }
    };
    let (r, t, j) = run(10_000_000).await;
    passed(r);
    let (j_est, t_est) = (estimate(&j[0]).0, estimate(&t[0]).0);
    // After Stage 1, J's reply is charged its actual cost; the cap leaves less than T needs.
    let cap = cost_of(50).0 + t_est - 1;
    assert!(cap >= j_est, "Stage 1's J call must fit");
    let (r, t, j) = run(cap).await;
    match r {
        Err(RootError::CostCap {
            phase: Phase::Extraction { round: 0 },
            source,
        }) => assert!(
            matches!(*source, CostCapError::OverCap { .. }),
            "{source:?}"
        ),
        other => panic!("expected a cost-cap refusal of T, got {other:?}"),
    }
    assert_eq!((t.len(), j.len()), (0, 1));
}

#[tokio::test]
async fn t_llm_error_is_error_not_failure() {
    let env = env();
    let run = |config: BuilderConfig, script_t: Box<dyn Fn(&FakeTransport)>| {
        let env = &env;
        async move {
            let (t_fake, j_fake) = (
                Arc::new(FakeTransport::new()),
                Arc::new(FakeTransport::new()),
            );
            script_t(&t_fake);
            script(&j_fake, &[PASS, PASS]);
            let builder = builder_with(&t_fake, RoleConfigs::defaults(), config.clone());
            let judge = judge_with(&builder, &j_fake, config);
            let (analysis, lib) = (root_analysis(), env.library());
            let result = builder
                .validate_root(&analysis, seed_texts(), env, &judge, &lib)
                .await;
            let source = match result {
                Err(RootError::Model { source }) => *source,
                other => panic!("expected a model error, got {other:?}"),
            };
            (source, t_fake.calls(), j_fake.calls())
        }
    };
    let error = r#"{"type": "error", "error": {"type": "invalid_request_error", "message": "no"}}"#;
    let (err, t_calls, j_calls) = run(
        cfg(3, 2),
        Box::new(move |f| {
            f.push_api_error(400, error);
        }),
    )
    .await;
    let phase = Phase::Extraction { round: 0 };
    assert!(matches!(err, PhaseError::Llm { .. }), "{err:?}");
    assert_eq!(err.phase(), phase);
    assert_eq!((t_calls, j_calls), (1, 1));

    let (err, t_calls, j_calls) = run(
        cfg(3, 2),
        Box::new(|f| {
            f.push_raw(body(&phase3_reply(), "max_tokens"));
        }),
    )
    .await;
    assert!(matches!(err, PhaseError::Truncated { .. }), "{err:?}");
    assert_eq!(err.phase(), phase);
    assert_eq!((t_calls, j_calls), (1, 1));

    // Oversized: not parsed, nothing dispatched or judged after it.
    let mut config = cfg(3, 2);
    config.max_reply_bytes = 1024;
    let padded = format!("{}{}", phase3_reply(), " ".repeat(1024));
    let (err, t_calls, j_calls) = run(config, Box::new(move |f| script(f, &[&padded]))).await;
    assert!(matches!(err, PhaseError::ReplyTooLarge { .. }), "{err:?}");
    assert_eq!(err.phase(), phase);
    assert_eq!((t_calls, j_calls), (1, 1));
}

#[tokio::test]
async fn caller_errors_before_any_call() {
    let env = env();
    let defaults = BuilderConfig::default();
    let long = |n: usize| "x".repeat(n + 1);
    let (long_query, long_transcript, long_golden) = (
        long(defaults.max_query_bytes),
        long(defaults.max_transcript_bytes),
        long(defaults.max_text_bytes),
    );
    let template = root_analysis().parameters.template;
    let mut bad_plan = root_analysis();
    bad_plan.plan.root = "nope".into();
    let cases = [
        (
            "blank query",
            Case {
                query: "  ",
                ..Case::default()
            },
        ),
        (
            "long query",
            Case {
                query: &long_query,
                ..Case::default()
            },
        ),
        (
            "blank transcript",
            Case {
                transcript: "",
                ..Case::default()
            },
        ),
        (
            "long transcript",
            Case {
                transcript: &long_transcript,
                ..Case::default()
            },
        ),
        (
            "blank golden",
            Case {
                golden: " \n",
                ..Case::default()
            },
        ),
        (
            "long golden",
            Case {
                golden: &long_golden,
                ..Case::default()
            },
        ),
        (
            "template is the query",
            Case {
                query: &template,
                ..Case::default()
            },
        ),
        (
            "invalid analysis",
            Case {
                analysis: bad_plan,
                ..Case::default()
            },
        ),
    ];
    for (name, case) in &cases {
        let o = validate_case(case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env).await;
        assert!(
            matches!(o.result, Err(RootError::InvalidInput { .. })),
            "{name}: {:?}",
            o.result
        );
        assert_eq!((o.t.len(), o.j.len()), (0, 0), "{name}");
    }

    root_and_budget_caller_errors(&env).await;
}

/// The (b) cases that need another library or judge.
async fn root_and_budget_caller_errors(env: &Env) {
    // The root is not registered in the library, or only under a similar description.
    let host = HostConfig::default();
    let similar = format!("{ROOT_DESC} today");
    let unregistered = [
        vec![(MULTIPLY_DESC, MULTIPLY_RS), (ADD_DESC, ADD_RS)],
        vec![
            (MULTIPLY_DESC, MULTIPLY_RS),
            (ADD_DESC, ADD_RS),
            (&similar, ENTRY_RS),
        ],
    ];
    for callees in unregistered {
        let env = env_with(&host, &host, &callees);
        let o = validate(&[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env).await;
        match o.result {
            Err(RootError::InvalidInput { problems }) => {
                assert!(
                    problems.iter().any(|p| p.contains("not registered")),
                    "{problems:?}"
                );
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
        assert_eq!((o.t.len(), o.j.len()), (0, 0));
    }
    // Precondition of the second case: the similar description resolves by similarity.
    let similar_env = env_with(&host, &host, &[(&similar, ENTRY_RS)]);
    let lib = similar_env.library();
    let hit = lib
        .registry()
        .resolve(ROOT_DESC)
        .unwrap()
        .map(|h| h.description.to_owned());
    assert_eq!(hit, Some(similar.clone()));

    // A judge on another budget.
    let (t_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&t_fake, &[&phase3_reply()]);
    script(&j_fake, &[PASS, PASS]);
    let b = builder_with(&t_fake, RoleConfigs::defaults(), cfg(1, 0));
    let client = LlmClient::fake(RoleConfigs::defaults(), Arc::clone(&j_fake));
    let j = Judge::new(Arc::new(client), cfg(1, 0), budget(&cfg(1, 0))).unwrap();
    let (a, lib) = (root_analysis(), env.library());
    let r = b.validate_root(&a, seed_texts(), env, &j, &lib).await;
    assert!(matches!(r, Err(RootError::InvalidInput { .. })), "{r:?}");
    assert_eq!((t_fake.calls(), j_fake.calls()), (0, 0));
}

#[tokio::test]
async fn registration_all_or_nothing() {
    let env = env();
    let validated = |case: Case<'static>| {
        let env = &env;
        async move {
            let o = validate_case(&case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), env).await;
            passed(o.result)
        }
    };
    let root = validated(Case::default()).await;
    // Since D68 d one validation gives a template and the query it gives back, so the
    // conflicting records are the validated one with another template or another query.
    let mut same_query = root.clone();
    same_query.record.template = "Another {{1}} and {{2}}.".into();
    let other_query = "Somebody picks 7 apples and 2 times as many. How many?";
    let mut same_template = root.clone();
    same_template.query = other_query.into();
    let template = expected_record(&env).template;

    // The query is taken: the template (registered first on the copy) is not kept either.
    let mut entries = entry_points();
    entries.register(&same_query).await.unwrap();
    let before = Arc::clone(entries.registry());
    let err = entries.register(&root).await.unwrap_err();
    assert!(
        matches!(err, EntryPointError::Registry(RegistryError::Duplicate { ref description })
            if description == QUERY),
        "{err:?}"
    );
    let reg = entries.registry();
    assert!(Arc::ptr_eq(reg, &before));
    assert_eq!(reg.len(), 2);
    assert!(reg.get_exact(&template).is_none());
    let record = reg.get_exact(QUERY).unwrap();
    assert_eq!(record.template, "Another {{1}} and {{2}}.");

    // The template is taken: nothing changes.
    let mut entries = entry_points();
    entries.register(&same_template).await.unwrap();
    let before = Arc::clone(entries.registry());
    let err = entries.register(&root).await.unwrap_err();
    assert!(
        matches!(err, EntryPointError::Registry(RegistryError::Duplicate { ref description })
            if *description == template),
        "{err:?}"
    );
    let reg = entries.registry();
    assert!(Arc::ptr_eq(reg, &before));
    assert_eq!(reg.len(), 2);
    assert!(reg.get_exact(QUERY).is_none());
    assert_eq!(reg.get_exact(other_query).unwrap().template, template);
}

/// 09c C1 (D68 d): a template that does not give back the query (here "loses" for the seed's
/// "picks") reaches the input check without Phase 3 and fails the attempt there, before any
/// call.
#[tokio::test]
async fn a_template_that_does_not_give_back_the_query_is_caller_error() {
    let mut case = Case::default();
    let template = &mut case.analysis.parameters.template;
    *template = template.replace("picks", "loses");
    let o = validate_case(&case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env()).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(
                problems[0].contains("does not give back the query"),
                "{problems:?}"
            );
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

/// Codex r1 M2 (09c): as in Phase 3, the seed match runs only on seeds that fit their
/// contracts, so a seed of the wrong shape (a list for a scalar) is refused by its contract
/// before it is rendered, and the input check carries that one problem.
#[tokio::test]
async fn a_seed_of_the_wrong_shape_is_refused_before_the_seed_match() {
    let mut case = Case::default();
    case.analysis.parameters.parameters[0].value = json!([24, 24, 24]);
    let o = validate_case(&case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env()).await;
    let Err(RootError::InvalidInput { problems }) = o.result else {
        panic!("expected InvalidInput, got {:?}", o.result)
    };
    assert!(!problems.is_empty(), "{problems:?}");
    assert!(
        problems
            .iter()
            .all(|p| !p.contains("does not give back the query")),
        "{problems:?}"
    );
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

/// rust m2, security N1 (09c): root validation's seed match withholds the template with
/// Phase 3's scan, B's client's (here a client that knows a test key, as a live client knows
/// its own), not the markers alone.
#[tokio::test]
async fn the_seed_match_withholds_a_template_bs_client_flags() {
    // Built at run time, as `secrets.rs` builds its test keys, so no source line holds it.
    let key = &["key", "root", "SYNTHETIC", "4242"].concat();
    let (t_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    let c = cfg(1, 0);
    let roles = RoleConfigs::defaults();
    let client = LlmClient::fake_with_test_key(roles, Arc::clone(&t_fake), key);
    let b = Builder::new(Arc::new(client), c.clone(), budget(&c)).unwrap();
    let j = judge_with(&b, &j_fake, c);
    let mut case = Case::default();
    let template = &mut case.analysis.parameters.template;
    *template = template.replace("picks", &format!("picks {key}"));
    let library = env().library();
    let result = (b.validate_root(&case.analysis, case.texts(), &env(), &j, &library)).await;
    let Err(RootError::InvalidInput { problems }) = result else {
        panic!("expected InvalidInput, got {result:?}")
    };
    let all = problems.join(" ");
    assert!(all.contains("does not give back the query"), "{all}");
    assert!(all.contains("not quoted") && !all.contains(key), "{all}");
}

#[tokio::test]
async fn invalid_parameters_are_caller_error() {
    // The template lost slot {{2}}; the root is still registered.
    let mut case = Case::default();
    case.analysis.parameters.template = "TEMPLATE-SENTINEL Maya picks {{1}} apples.".into();
    let o = validate_case(&case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env()).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            assert!(problems.iter().any(|p| p.contains("slot")), "{problems:?}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

#[tokio::test]
async fn j_cost_cap_is_its_own_error() {
    // The cap allows the Stage 1 run (no model call) but not J's call.
    let mut c = cfg(1, 0);
    c.max_build_cost = arc_llm::MicroUsd(1);
    let o = validate(&[&phase3_reply()], &[PASS, PASS], c, &env()).await;
    match o.result {
        Err(RootError::CostCap {
            phase: Phase::Judge { member: Some(0) },
            source,
        }) => assert!(
            matches!(*source, CostCapError::OverCap { .. }),
            "{source:?}"
        ),
        other => panic!("expected a cost-cap refusal of J, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

const API_ERROR: &str =
    r#"{"type": "error", "error": {"type": "invalid_request_error", "message": "no"}}"#;

/// The model error of a validation whose T and J fakes are scripted by `t` and `j`.
async fn model_error_of(
    t: impl Fn(&FakeTransport),
    j: impl Fn(&FakeTransport),
    config: BuilderConfig,
    env: &Env,
) -> (PhaseError, usize, usize) {
    let (t_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    t(&t_fake);
    j(&j_fake);
    let builder = builder_with(&t_fake, RoleConfigs::defaults(), config.clone());
    let judge = judge_with(&builder, &j_fake, config);
    let (analysis, lib) = (root_analysis(), env.library());
    let result = builder
        .validate_root(&analysis, seed_texts(), env, &judge, &lib)
        .await;
    match result {
        Err(RootError::Model { source }) => (*source, t_fake.calls(), j_fake.calls()),
        other => panic!("expected a model error, got {other:?}"),
    }
}

#[tokio::test]
async fn t_error_reports_its_round() {
    let env = env();
    let (err, t_calls, j_calls) = model_error_of(
        |f| {
            script(f, &[&extracted(10, 0.5), &extracted(12, 0.5)]);
            f.push_api_error(400, API_ERROR);
        },
        |f| script(f, &[PASS; 4]),
        cfg(3, 2),
        &env,
    )
    .await;
    assert!(matches!(err, PhaseError::Llm { .. }), "{err:?}");
    assert_eq!(err.phase(), Phase::Extraction { round: 2 });
    assert_eq!((t_calls, j_calls), (3, 3));
}

#[tokio::test]
async fn j_errors_are_errors_not_failures() {
    let env = env();
    // J's verdict stays invalid after its retries (Stage 1): schema-valid but inconsistent
    // (D61 f 3).
    let inconsistent = r#"{"pass": true, "critiques": ["but wrong"]}"#;
    let (err, t_calls, j_calls) = model_error_of(
        |f| script(f, &[&phase3_reply()]),
        |f| script(f, &[inconsistent; 3]),
        cfg(1, 2),
        &env,
    )
    .await;
    assert!(
        matches!(err, PhaseError::Invalid { attempts: 3, .. }),
        "{err:?}"
    );
    assert_eq!(err.phase(), Phase::Judge { member: Some(0) });
    assert_eq!((t_calls, j_calls), (0, 3));

    // A J client error in Stage 2 (T's values differ from Phase 3's, so J is asked).
    let (err, t_calls, j_calls) = model_error_of(
        |f| script(f, &[&extracted(10, 0.5)]),
        |f| {
            script(f, &[PASS]);
            f.push_api_error(400, API_ERROR);
        },
        cfg(1, 2),
        &env,
    )
    .await;
    assert!(matches!(err, PhaseError::Llm { .. }), "{err:?}");
    assert_eq!(err.phase(), Phase::Judge { member: Some(0) });
    assert_eq!((t_calls, j_calls), (1, 2));
}

#[tokio::test]
async fn text_caps_are_inclusive_and_in_bytes() {
    let env = env();
    let defaults = BuilderConfig::default();
    let (query_cap, golden_cap) = (defaults.max_query_bytes, defaults.max_text_bytes);
    let at_cap = |cap: usize| "x".repeat(cap);
    // Two-byte characters: no more chars than the cap, more bytes.
    let wide = |cap: usize| "\u{e9}".repeat(cap / 2 + 1);
    assert!(wide(query_cap).chars().count() <= query_cap && wide(query_cap).len() > query_cap);
    let (q_at, q_wide, g_at, g_wide) = (
        at_cap(query_cap),
        wide(query_cap),
        at_cap(golden_cap),
        wide(golden_cap),
    );
    // The accepted query at the cap extends the seed query; the template gets the same tail
    // (D68 d).
    let q_at = format!("{QUERY}{}", &q_at[QUERY.len()..]);
    let accepted = [
        tail_case(&q_at),
        Case {
            golden: &g_at,
            ..Case::default()
        },
    ];
    for case in &accepted {
        let o = validate_case(case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env).await;
        passed(o.result);
    }
    let refused = [
        Case {
            query: &q_wide,
            ..Case::default()
        },
        Case {
            golden: &g_wide,
            ..Case::default()
        },
    ];
    for case in &refused {
        let o = validate_case(case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env).await;
        assert!(
            matches!(o.result, Err(RootError::InvalidInput { .. })),
            "{:?}",
            o.result
        );
        assert_eq!((o.t.len(), o.j.len()), (0, 0));
    }
}

#[tokio::test]
async fn golden_checked_against_judge_caps_before_the_run() {
    // J caps the expected answer at `max_query_bytes`: with that below `max_text_bytes`, a
    // golden label between the two is refused up front, not by J after the paid root run.
    let mut c = cfg(1, 0);
    c.max_query_bytes = QUERY.len();
    let golden = "y".repeat(QUERY.len() + 1);
    assert!(golden.len() <= c.max_text_bytes);
    let case = Case {
        golden: &golden,
        ..Case::default()
    };
    let o = validate_case(&case, &[&phase3_reply()], &[PASS, PASS], c, &env()).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            assert!(
                problems.iter().any(|p| p.contains("expected answer")),
                "{problems:?}"
            );
            // Root's own check takes the same min as `build_cache` (D52 g).
            let own = format!("the golden label is at least {} bytes", golden.len());
            assert!(problems.iter().any(|p| p.starts_with(&own)), "{problems:?}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

#[tokio::test]
async fn registration_embedding_failure_changes_nothing() {
    let env = env();
    let o = validate(&[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env).await;
    let root = passed(o.result);
    // The template embeds; the query (registered second, on the copy) does not.
    let mut entries = EntryPoints::new(Arc::new(FailOn::new(QUERY)), 0.5).unwrap();
    let before = Arc::clone(entries.registry());
    let err = entries.register(&root).await.unwrap_err();
    assert!(
        matches!(err, EntryPointError::Registry(RegistryError::Embed(_))),
        "{err:?}"
    );
    assert!(Arc::ptr_eq(entries.registry(), &before));
    assert!(entries.registry().is_empty());
}

/// X1: root validation measures the query, transcript and golden label as sent (escaped):
/// exactly at the caps passes, one escaped byte more is refused before any T or J call.
#[tokio::test]
async fn escaped_texts_at_the_cap() {
    use crate::prompts::sent_text_len;
    use crate::test_support::MIXED;
    let env = env();
    let (q, t) = (format!("{QUERY}{MIXED}"), format!("{TRANSCRIPT}{MIXED}"));
    let mut c = cfg(1, 0);
    c.max_query_bytes = sent_text_len(&q);
    c.max_transcript_bytes = sent_text_len(&t);
    // The golden label is also J's expected answer: J's `max_query_bytes` binds it here.
    let g = format!(
        "{}{MIXED}",
        "y".repeat(c.max_query_bytes - sent_text_len(MIXED))
    );
    assert!(sent_text_len(&g) <= c.max_text_bytes);
    let case = |query, transcript, golden| Case {
        query,
        transcript,
        golden,
        ..Case::default()
    };
    let at_cap = Case {
        transcript: &t,
        golden: &g,
        ..tail_case(&q)
    };
    let o = validate_case(&at_cap, &[&phase3_reply()], &[PASS, PASS], c.clone(), &env).await;
    passed(o.result);
    let (q1, t1, g1) = (format!("{q}x"), format!("{t}x"), format!("{g}x"));
    let over = [
        (case(&q1, &t, &g), c.max_query_bytes),
        (case(&q, &t1, &g), c.max_transcript_bytes),
        (case(&q, &t, &g1), c.max_query_bytes),
    ];
    for (case, cap) in &over {
        let o = validate_case(case, &[&phase3_reply()], &[PASS, PASS], c.clone(), &env).await;
        match &o.result {
            Err(RootError::InvalidInput { problems }) => {
                let len = format!("{} bytes", cap + 1);
                assert!(problems.iter().any(|p| p.contains(&len)), "{problems:?}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!((o.t.len(), o.j.len()), (0, 0));
    }
}

/// quality/01 m2: root validation reports the analysis's problems first, then the texts'.
#[tokio::test]
async fn root_problem_order() {
    let env = env();
    let mut bad_plan = root_analysis();
    bad_plan.plan.root = "nope".into();
    let case = Case {
        analysis: bad_plan,
        query: "  ",
        ..Case::default()
    };
    let o = validate_case(&case, &[&phase3_reply()], &[PASS, PASS], cfg(1, 0), &env).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            assert!(problems.len() >= 2, "{problems:?}");
            let last = problems.last().map(String::as_str);
            assert_eq!(last, Some("the query is empty"), "{problems:?}");
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
}

// ---- M4/15b ----

/// One validation with the builder kept, so a test can read the build budget's counters.
async fn validate_counted(
    case: &Case<'_>,
    t_replies: &[&str],
    j_replies: &[&str],
    cfg: BuilderConfig,
    env: &Env,
) -> (Out, crate::PipelineUsage) {
    let (t_fake, j_fake) = (
        Arc::new(FakeTransport::new()),
        Arc::new(FakeTransport::new()),
    );
    script(&t_fake, t_replies);
    script(&j_fake, j_replies);
    let b = builder_with(&t_fake, RoleConfigs::defaults(), cfg.clone());
    let j = judge_with(&b, &j_fake, cfg);
    let (a, library) = (&case.analysis, env.library());
    let result = b.validate_root(a, case.texts(), env, &j, &library).await;
    let usage = b.budget().usage();
    let out = Out {
        result,
        t: t_fake.requests(),
        j: j_fake.requests(),
    };
    (out, usage)
}

/// G (D56): T recovers the Phase 3 values in every round: J is called for Stage 1 only, the
/// build budget counts (so reserves) no Stage 2 J call, and the outcome is `Passed`.
#[tokio::test]
async fn stage2_reuses_a_pass_for_identical_evidence() {
    let env = env();
    let t = phase3_reply();
    for committee in [1, 3] {
        let mut c = cfg(3, 0);
        c.judge_committee_size = committee;
        let case = Case::default();
        let (o, usage) = validate_counted(&case, &[&t, &t, &t], &[PASS; 12], c, &env).await;
        let root = passed(o.result);
        assert_eq!(root.record(), &expected_record(&env));
        assert_eq!((o.t.len(), o.j.len()), (3, usize::from(committee)));
        assert_eq!(
            usage.judge_calls,
            u32::from(committee),
            "no Stage 2 J reservation"
        );
        assert_eq!(usage.target_calls, 3);
        // Stage 1's members were the ones asked.
        for (member, req) in o.j.iter().enumerate() {
            assert_eq!(data(req)["member"], json!(member));
            assert_eq!(judged(req)["inputs"], json!({MORNING: 24, FRACTION: 0.5}));
        }
    }
}

/// G (D56): J judges whenever the evidence differs from every run it passed, and reuses a pass
/// for a later identical run: different values in round 0 (judged), the same again in round 1
/// (reused); `1` vs `1.0` and `0.0` vs `-0.0` in a number slot.
#[tokio::test]
async fn stage2_judges_when_evidence_differs() {
    let env = env();
    // Round 0: 10 (judged); round 1: 10 again (reused); round 2: Phase 3's 24 (reused).
    let (ten, phase3) = (extracted(10, 0.5), phase3_reply());
    let o = validate(&[&ten, &ten, &phase3], &[PASS; 4], cfg(3, 0), &env).await;
    passed(o.result);
    assert_eq!((o.t.len(), o.j.len()), (3, 2));
    assert_eq!(
        judged(&o.j[1])["inputs"],
        json!({MORNING: 10, FRACTION: 0.5})
    );

    // A number slot written differently is judged: `0.5` vs `0.50` are one value, but `1.0`
    // is not `1` (D56). An integer slot's `24.0` is dispatched as `24` (D67 a), so it is the
    // same evidence: see `typed::an_integer_written_as_a_float_is_dispatched_as_an_integer`.
    let (one, float) = (extracted(24, 1), extracted(24, 1.0));
    let o = validate(&[&one, &float], &[PASS; 3], cfg(2, 0), &env).await;
    passed(o.result);
    assert_eq!((o.t.len(), o.j.len()), (2, 3));
    let sent = serde_json::to_string(&judged(&o.j[2])["inputs"]).unwrap();
    assert!(sent.contains(":1.0"), "{sent}");

    // `0.0` and `-0.0` in the number slot: equal values, different evidence, so both are
    // judged.
    let (zero, negative) = (extracted(24, 0.0), extracted(24, -0.0));
    let o = validate(&[&zero, &negative], &[PASS; 3], cfg(2, 0), &env).await;
    passed(o.result);
    assert_eq!((o.t.len(), o.j.len()), (2, 3));
    let shown: Vec<String> = (o.j[1..].iter())
        .map(|r| serde_json::to_string(&judged(r)["inputs"]).unwrap())
        .collect();
    assert!(
        shown[0].contains(":0.0") && shown[1].contains(":-0.0"),
        "{shown:?}"
    );

    // A committee of 2 judging a differing round asks both members again.
    let mut c = cfg(1, 0);
    c.judge_committee_size = 2;
    let o = validate(&[&ten], &[PASS; 4], c, &env).await;
    passed(o.result);
    assert_eq!(o.j.len(), 4);
}

/// G (D56): only passes are reused. A failed verdict ends validation (Stage 1: no T call;
/// Stage 2: no later round), whether the first or a later committee member failed it.
#[tokio::test]
async fn a_failed_verdict_is_never_reused() {
    let env = env();
    let t = phase3_reply();
    let mut c = cfg(3, 0);
    c.judge_committee_size = 2;
    let critique = fail(&["no"]);
    let o = validate(
        &[&t, &t, &t],
        &[PASS, &critique, PASS, PASS],
        c.clone(),
        &env,
    )
    .await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Correctness);
    assert!(matches!(
        f.reason,
        RootFailReason::JudgeFailed { member: 1, .. }
    ));
    assert_eq!((o.t.len(), o.j.len()), (0, 2));

    // Stage 2: round 0's values are judged and failed; round 1 (the same values) never runs.
    let ten = extracted(10, 0.5);
    let o = validate(&[&ten, &ten, &ten], &[PASS, PASS, PASS, &critique], c, &env).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Extraction { round: 0 });
    assert_eq!((o.t.len(), o.j.len()), (1, 4));
}

/// A (C10): a caller-supplied analysis whose template is only slots for a multi-sentence input
/// is refused at root validation before any call (D44 b, D57 f).
#[tokio::test]
async fn revalidation_refuses_a_whole_problem_parameter() {
    let env = env();
    let mut case = Case::default();
    case.analysis.isolation.input = "Maya picks 24 apples. How many?".into();
    case.analysis.parameters.template = "{{1}} {{2}}".into();
    let o = validate_case(&case, &[&phase3_reply()], &[PASS; 2], cfg(1, 0), &env).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            assert!(
                problems
                    .iter()
                    .any(|p| p.starts_with("the template has no text besides its slots")),
                "{problems:?}"
            );
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
    // Round 1 (Codex 3): the isolation is re-validated too: a blank isolated input (which
    // would hide the input's sentences) is refused, with nothing sent.
    let mut case = Case::default();
    case.analysis.isolation.input = "  ".into();
    case.analysis.parameters.template = "{{1}} {{2}}".into();
    let o = validate_case(&case, &[&phase3_reply()], &[PASS; 2], cfg(1, 0), &env).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            assert!(
                problems.iter().any(|p| p == "input is empty"),
                "{problems:?}"
            );
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
    // B (C12): more parameters than `max_function_io` too.
    let mut c = cfg(1, 0);
    c.max_function_io = 1;
    let o = validate(&[&phase3_reply()], &[PASS; 2], c, &env).await;
    match o.result {
        Err(RootError::InvalidInput { problems }) => {
            assert!(
                problems
                    .iter()
                    .any(|p| p.contains("2 parameters, more than the cap of 1")),
                "{problems:?}"
            );
        }
        other => panic!("expected InvalidInput, got {other:?}"),
    }
    assert_eq!((o.t.len(), o.j.len()), (0, 0));
}

/// C (C13): a caller-supplied analysis with a blank `valid_range`: T's request and the entry
/// record carry `""`.
#[tokio::test]
async fn blank_valid_range_is_sent_and_stored_empty() {
    let env = env();
    for blank in ["\n".repeat(1025), "  ".to_owned()] {
        let mut case = Case::default();
        case.analysis.parameters.parameters[1]
            .valid_range
            .clone_from(&blank);
        let o = validate_case(&case, &[&phase3_reply()], &[PASS; 2], cfg(1, 0), &env).await;
        let root = passed(o.result);
        assert_eq!(root.record().parameters[1].valid_range, "");
        assert_eq!(
            root.record().parameters[0].valid_range,
            "a non-negative number"
        );
        let specs = &data(&o.t[0])["parameters"];
        assert_eq!(specs[1]["valid_range"], json!(""));
        assert_eq!(specs[0]["valid_range"], json!("a non-negative number"));
    }
}

/// G (D56, round 1 spec minor): a run at J's case cap is judged once and reused: with the cap
/// at exactly the run's size as sent, Stage 1 passes and both Stage 2 rounds reuse it; one
/// byte less and J refuses the case before any call.
#[tokio::test]
async fn reuse_holds_at_the_judge_case_cap() {
    let env = env();
    let t = phase3_reply();
    let o = validate(&[&t], &[PASS], cfg(1, 0), &env).await;
    passed(o.result);
    let size = prompts::escape(&serde_json::to_string(&judged(&o.j[0])).unwrap()).len();
    let mut c = cfg(2, 0);
    c.max_judge_case_bytes = size;
    let o = validate(&[&t, &t], &[PASS; 3], c.clone(), &env).await;
    passed(o.result);
    assert_eq!((o.t.len(), o.j.len()), (2, 1));
    c.max_judge_case_bytes = size - 1;
    let o = validate(&[&t, &t], &[PASS; 3], c, &env).await;
    assert!(
        matches!(o.result, Err(RootError::Model { .. })),
        "{:?}",
        o.result
    );
    assert_eq!(o.j.len(), 0);
}

/// A `lm` primitive that answers with each of its replies in turn (round 2).
#[derive(Debug)]
struct InTurn(std::sync::Mutex<Vec<&'static str>>);

impl arc_host::Primitives for InTurn {
    fn lm(&self, _prompt: &str) -> Result<String, arc_host::PrimitiveError> {
        Ok(self.0.lock().unwrap().remove(0).to_owned())
    }
    fn extract(&self, text: &str, d: &str) -> Result<String, arc_host::PrimitiveError> {
        arc_host::NoPrimitives.extract(text, d)
    }
    fn smart_convert_fallback(
        &self,
        value: &Value,
        target: &str,
    ) -> Result<String, arc_host::PrimitiveError> {
        arc_host::NoPrimitives.smart_convert_fallback(value, target)
    }
    fn invoke_tool(&self, name: &str, args: &Value) -> Result<String, arc_host::PrimitiveError> {
        arc_host::NoPrimitives.invoke_tool(name, args)
    }
}

/// G (D56, round 2 spec minor / Codex 6): through `validate_root`, a Stage 2 round with the
/// same values and outputs as Stage 1 but different narration (the primitive answers
/// differently) is judged, and J's fail fails the round.
#[tokio::test]
async fn a_narration_only_difference_is_judged_in_stage2() {
    let host = HostConfig::default();
    let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(256).unwrap());
    let root = crate::test_support::root_lm_rs();
    let said: Arc<dyn arc_host::Primitives> =
        Arc::new(InTurn(std::sync::Mutex::new(vec!["yes", "no"])));
    let env = crate::test_support::env_primitives(
        &host,
        &host,
        embedder,
        &[
            (MULTIPLY_DESC, MULTIPLY_RS, &[], &[]),
            (ADD_DESC, ADD_RS, &[], &[]),
            (ROOT_DESC, &root, &[], &[TOTAL]),
        ],
        said,
    );
    let mut case = Case::default();
    case.analysis.parameters.parameters[0].value = json!(26);
    let query = seed_query(&case.analysis);
    case.query = &query;
    let t = extracted(26, 0.5);
    let o = validate_case(&case, &[&t], &[PASS, &fail(&["no"])], cfg(1, 0), &env).await;
    let f = failed(o.result);
    assert_eq!(f.stage, RootStage::Extraction { round: 0 });
    assert!(
        matches!(f.reason, RootFailReason::JudgeFailed { .. }),
        "{f:?}"
    );
    assert_eq!(o.j.len(), 2);
    let (stage1, stage2) = (judged(&o.j[0]), judged(&o.j[1]));
    assert_eq!(stage1["inputs"], stage2["inputs"]);
    assert_eq!(stage1["outputs"], stage2["outputs"]);
    assert_ne!(stage1["narration"], stage2["narration"]);
}

mod entry;
mod pure_tests;
mod typed;
