//! The Q6 spike (D65, slice M5/06) on paid fakes: the real guard over a [`FakeTransport`] and a
//! temp ledger, recording through the real `RecordingTransport` into a temp directory
//! (`LlmClient::fake_paid_recording`), no network. Proofs of A1–A8 and A10; `e2e_q6_spike` runs
//! the same driver against the real API and `q6_spike_replay` replays what it records.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

mod live_lite;
mod q6_spike;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arc_build::BuilderConfig;
use arc_llm::wire::{InputBlock, MessagesRequest};
use arc_llm::{
    BudgetConfig, BudgetGuard, FakeTransport, LlmClient, MicroUsd, PriceTable, Role, RoleConfig,
    RoleConfigs,
};
use live_lite::Outcome;
use q6_spike::{Q6Run, Recording, Replayed};
use serde_json::{Value, json};

/// Never a real key: the tests check that this exact text never leaks.
const SENTINEL: &str = "SENTINEL-KEY-do-not-leak-7c3b";
/// In S's scripted reply: B Phase 1's request must carry it (A1).
const S_MARK: &str = "Q6-S-REPLY-MARK";
/// In the scripted isolation, decomposition and parameters: A5 finds each carried artifact by
/// its marker and pads it to its cap in the requests that carry it.
const ISO_MARK: &str = "Q6ISOMARK";
const DEC_MARK: &str = "Q6DECMARK";
const PAR_MARK: &str = "Q6PARMARK";
/// Phase 3's scripted parameters: T's request must carry them (A1).
const P_MORNING: &str = "q6 apples picked before noon";
const P_FRACTION: &str = "q6 afternoon share of the morning apples";
const TOTAL: &str = "q6 total apples picked";
const TEMPLATE: &str = "Maya picks {{1}} apples in the morning and {{2}} times as many in the \
                        afternoon. How many apples does she pick in total?";
const OPUS: &str = "claude-opus-5-5";
const HAIKU: &str = "claude-haiku-5-5";

/// A temp directory only its owner can use, whatever the umask (the ledger refuses others).
fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

/// One Opus-shaped fake reply: an omitted-display thinking block (signature only), then the
/// text.
fn reply(model: &str, text: &str, stop: &str, usage: &Value) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": model,
        "content": [
            {"type": "thinking", "thinking": "", "signature": "c2lnbmF0dXJl"},
            {"type": "text", "text": text},
        ],
        "stop_reason": stop, "usage": usage,
    })
    .to_string()
}

fn usage(input: u64, output: u64) -> Value {
    json!({"input_tokens": input, "output_tokens": output})
}

/// B's usage: the whole prompt written to the 5-minute cache, nothing read.
fn cached(write: u64, output: u64) -> Value {
    json!({"input_tokens": 3, "output_tokens": output,
           "cache_creation_input_tokens": write, "cache_read_input_tokens": 0,
           "cache_creation": {"ephemeral_5m_input_tokens": write, "ephemeral_1h_input_tokens": 0}})
}

/// The texts of a passing run, in plan order: S, B's Phases 1–4, J, T.
fn texts() -> Vec<String> {
    // D67 a: each parameter's contract, the answer's and the conditions.
    let param = |description: &str, value: Value, example: &str, range: &str| {
        let kind = if value.is_i64() { "integer" } else { "number" };
        json!({"description": description, "value": value, "format_example": example,
               "valid_range": range, "kind": kind, "shape": "scalar", "min": 0, "max": null})
    };
    let function = |id: &str, d: &str, inputs: &[&str], outputs: &[&str], calls: &[&str]| json!({"id": id, "description": d, "inputs": inputs, "outputs": outputs, "calls": calls});
    let (m, f) = (P_MORNING, P_FRACTION);
    vec![
        format!(
            "{S_MARK}: in the afternoon she picks 24 * 0.5 = 12 apples, so 24 + 12 = 36 in \
             total. The answer is 36."
        ),
        json!({"input": live_lite::QUERY, "expected_output": format!("36 apples {ISO_MARK}")})
            .to_string(),
        json!({"operations": [{"id": "o1",
                               "description": format!("add the morning and afternoon apples {DEC_MARK}"),
                               "inputs": [m, f], "reusable": false, "children": []}]})
        .to_string(),
        json!({"template": TEMPLATE,
               "parameters": [param(m, json!(24), "3", &format!("a non-negative number {PAR_MARK}")),
                              param(f, json!(0.5), "0.5", "a non-negative number")],
               "answer": {"kind": "integer", "shape": "scalar", "min": 0, "max": null},
               "conditions": [{"name": "integral_product", "first": 1, "second": 2}],
               "other_conditions": false})
        .to_string(),
        json!({
            "functions": [
                function("total", live_lite::ROOT, &[m, f], &[TOTAL], &["multiply", "add"]),
                function("multiply", "multiply a quantity by a fraction",
                         &["quantity to multiply", "fraction to multiply by"], &["the product"], &[]),
                function("add", "add two quantities",
                         &["first quantity to add", "second quantity to add"], &["the sum"], &[]),
            ],
            "order": ["multiply", "add", "total"], "root": "total",
        })
        .to_string(),
        r#"{"pass": true, "critiques": []}"#.to_owned(),
        json!({"values": [24, 0.5]}).to_string(),
    ]
}

/// The model of reply `i` (T is Haiku).
fn model_of(i: usize) -> &'static str {
    if i == 6 { HAIKU } else { OPUS }
}

/// Every reply of [`texts`] ending `end_turn`; B's with cache writes.
fn happy() -> Vec<String> {
    (texts().iter().enumerate())
        .map(|(i, t)| {
            let u = if (1..=4).contains(&i) {
                cached(2000 + i as u64, 900)
            } else {
                usage(400 + i as u64, 700)
            };
            reply(model_of(i), t, "end_turn", &u)
        })
        .collect()
}

/// An environment lookup over `pairs`.
fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let pairs: Vec<(String, String)> = (pairs.iter())
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

/// The base environment: the sentinel key and a $4 cap.
const BASE: [(&str, &str); 2] = [("ANTHROPIC_API_KEY", SENTINEL), ("ARC_BUDGET_USD", "4")];
/// The live opt-in set, as the user's command sets it.
const LIVE: [(&str, &str); 4] = [
    ("ARC_Q6_SPIKE", "1"),
    ("ARC_LIVE", "1"),
    ("ANTHROPIC_API_KEY", SENTINEL),
    ("ARC_BUDGET_USD", "4"),
];

/// A fake run: roles and cap from the masked `pairs` (as `start` reads them), the real guard on
/// a temp ledger, the paid fake answering `replies`, recording into `fixtures` (when set) through
/// the real recorder.
struct FakeRun {
    run: Q6Run,
    fake: Arc<FakeTransport>,
    cap: MicroUsd,
    fixtures: PathBuf,
    _dir: tempfile::TempDir,
}

/// A paid fake client (the real guard on a ledger in `dir`, the fake answering `replies`), from
/// the masked `pairs`; recording into `fixtures` through the real recorder when `record`.
fn fake_client(
    pairs: &[(&str, &str)],
    replies: &[String],
    dir: &Path,
    fixtures: &Path,
    record: bool,
) -> (LlmClient, MicroUsd, Arc<FakeTransport>) {
    let lookup = q6_spike::lookup(env(pairs), fixtures);
    let roles = RoleConfigs::resolve(&lookup).unwrap();
    let mut config = BudgetConfig::from_env(&lookup).unwrap();
    config.ledger_path = dir.join("ledger.jsonl");
    // Stop latches are process-wide per run id: one per run.
    config.run_id = format!("{}test-{}", q6_spike::RUN_MARK, dir.display());
    let cap = config.run_cap;
    let guard = BudgetGuard::for_tests(config).unwrap();
    let fake = Arc::new(FakeTransport::new());
    for r in replies {
        fake.push_raw(r.clone());
    }
    let client = if record {
        let secret = SENTINEL.into();
        LlmClient::fake_paid_recording(roles, Arc::clone(&fake), guard, fixtures, secret).unwrap()
    } else {
        LlmClient::fake_paid(roles, Arc::clone(&fake), guard)
    };
    (client.with_call_log(), cap, fake)
}

async fn fake_run(pairs: &[(&str, &str)], replies: &[String], record: bool) -> FakeRun {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let (client, cap, fake) = fake_client(pairs, replies, dir.path(), &fixtures, record);
    let recording = record.then(|| Recording {
        dir: fixtures.clone(),
        secret: SENTINEL.to_owned(),
        lock: None,
    });
    let run = q6_spike::run(client, cap, recording).await;
    println!("{}", run.report);
    FakeRun {
        run,
        fake,
        cap,
        fixtures,
        _dir: dir,
    }
}

fn outcome<'a>(run: &'a Q6Run, role: Role, name: &str) -> &'a Outcome {
    let step = run.steps.iter().find(|s| s.role == role && s.name == name);
    &step
        .unwrap_or_else(|| panic!("no step {role} {name}"))
        .outcome
}

fn line<'a>(report: &'a str, prefix: &str) -> &'a str {
    (report.lines().find(|l| l.starts_with(prefix)))
        .unwrap_or_else(|| panic!("no line {prefix:?} in\n{report}"))
}

fn request_text(req: &MessagesRequest) -> String {
    serde_json::to_string(req).unwrap()
}

const STEPS: [&str; 7] = [
    "S solve",
    "B phase 1",
    "B phase 2",
    "B phase 3",
    "B phase 4",
    "J verdict",
    "T extraction",
];

fn step_names(run: &Q6Run) -> Vec<String> {
    (run.steps.iter())
        .map(|s| format!("{} {}", s.role, s.name))
        .collect()
}

/// A1: the plan in order, one call each, B on S's actual reply, T on Phase 3's actual
/// parameters; production models; PASS.
#[tokio::test(flavor = "multi_thread")]
async fn a1_chained_run_passes_in_order() {
    let r = fake_run(&BASE, &happy(), false).await;
    assert!(r.run.passed, "{}", r.run.report);
    assert_eq!(step_names(&r.run), STEPS);
    assert_eq!(r.fake.calls(), 7);
    assert!(r.run.steps.iter().all(|s| s.calls.len() == 1));
    let reqs = r.fake.requests();
    let roles: Vec<Role> = r.run.log.iter().map(|c| c.role).collect();
    let want = ["S", "B", "B", "B", "B", "J", "T"];
    assert_eq!(
        roles.iter().map(ToString::to_string).collect::<Vec<_>>(),
        want
    );
    // B's Phases 1, 2 and 4 carry S's reply as the transcript; Phase 3 does not (§2.2.1).
    for (i, carries) in [(1, true), (2, true), (3, false), (4, true)] {
        assert_eq!(
            request_text(&reqs[i]).contains(S_MARK),
            carries,
            "call {}",
            i + 1
        );
    }
    // The fixed transcript reaches only J (its fixed case's reference), never B.
    for i in [0, 1, 2, 3, 4, 6] {
        let text = request_text(&reqs[i]);
        assert!(!text.contains(live_lite::TRANSCRIPT), "call {}", i + 1);
    }
    assert!(request_text(&reqs[5]).contains(live_lite::TRANSCRIPT));
    let t = request_text(&reqs[6]);
    assert!(t.contains(P_MORNING) && t.contains(P_FRACTION), "{t}");
    assert!(!t.contains(live_lite::MORNING), "T used the fixed specs");
    for (i, req) in reqs.iter().enumerate() {
        let want = RoleConfig::default_for(roles[i]);
        assert_eq!(req.model, want.model, "call {}", i + 1);
        assert_eq!(req.max_tokens, want.max_tokens, "call {}", i + 1);
    }
    assert_eq!(reqs[0].model, OPUS);
    assert_eq!(reqs[6].model, HAIKU);
    assert!(r.run.report.ends_with("result: PASS\n"), "{}", r.run.report);
    assert!(!r.run.report.contains(SENTINEL));
    assert!(
        !r.run.report.contains(S_MARK),
        "no model text in the report"
    );
}

/// Codex M3 (D67 a): the chained run checks T's values against Phase 3's contracts as Stage
/// 2 does: `[40, 0.33]` breaks `integral_product(1, 2)`, so T's outcome is invalid and the
/// run fails, though T's reply is well formed.
#[tokio::test(flavor = "multi_thread")]
async fn a1_chained_run_checks_t_values_against_the_contracts() {
    let mut replies = happy();
    let t = json!({"values": [40, 0.33]}).to_string();
    replies[6] = reply(HAIKU, &t, "end_turn", &usage(406, 700));
    let r = fake_run(&BASE, &replies, false).await;
    assert!(!r.run.passed, "{}", r.run.report);
    assert_eq!(r.fake.calls(), 7);
    match outcome(&r.run, Role::Target, "extraction") {
        Outcome::Contract(first) => assert!(
            first.contains("break condition 1 integral_product"),
            "{first}"
        ),
        other => panic!("expected a contract outcome, got {other:?}"),
    }
    assert!(
        r.run
            .report
            .ends_with("result: FAIL (T extraction: contract)\n"),
        "{}",
        r.run.report
    );
    assert!(!r.run.report.contains("would re-ask"), "{}", r.run.report);
}

/// A1: S fails: B's phases and T are skipped (reported), J still runs.
#[tokio::test(flavor = "multi_thread")]
async fn a1_failed_s_skips_b_and_t() {
    let replies = happy();
    let s = reply(OPUS, &texts()[0], "max_tokens", &usage(100, 16_000));
    let replies = vec![s, replies[5].clone()];
    let r = fake_run(&BASE, &replies, false).await;
    assert_eq!(step_names(&r.run), STEPS);
    assert_eq!(outcome(&r.run, Role::Source, "solve"), &Outcome::Truncated);
    for p in live_lite::PHASES {
        assert_eq!(outcome(&r.run, Role::Builder, p), &Outcome::Skipped);
    }
    assert_eq!(outcome(&r.run, Role::Judge, "verdict"), &Outcome::Pass);
    assert_eq!(
        outcome(&r.run, Role::Target, "extraction"),
        &Outcome::Skipped
    );
    assert_eq!(r.fake.calls(), 2);
    assert!(!r.run.passed);
    assert_eq!(
        line(&r.run.report, "outcome B phase 1: "),
        "outcome B phase 1: skipped tries=0"
    );
    assert!(
        line(&r.run.report, "result: ").starts_with("result: FAIL (S solve: truncated"),
        "{}",
        r.run.report
    );
}

/// A1: a failed phase skips the later phases and T; J still runs.
#[tokio::test(flavor = "multi_thread")]
async fn a1_failed_phase_skips_later_phases_and_t() {
    let mut replies = happy();
    replies[2] = reply(
        OPUS,
        r#"{"operations": "none"}"#,
        "end_turn",
        &cached(2000, 50),
    );
    replies.drain(3..5);
    replies.pop();
    let r = fake_run(&BASE, &replies, false).await;
    assert!(matches!(
        outcome(&r.run, Role::Builder, "phase 2"),
        Outcome::Schema(_)
    ));
    for p in ["phase 3", "phase 4"] {
        assert_eq!(outcome(&r.run, Role::Builder, p), &Outcome::Skipped);
    }
    assert_eq!(outcome(&r.run, Role::Judge, "verdict"), &Outcome::Pass);
    assert_eq!(
        outcome(&r.run, Role::Target, "extraction"),
        &Outcome::Skipped
    );
    assert_eq!(r.fake.calls(), 4);
    assert!(
        line(&r.run.report, "outcome B phase 2: ")
            .starts_with("outcome B phase 2: schema tries=1 (")
    );
}

/// A2: without `ARC_Q6_SPIKE=1` nothing is read past the opt-in, no client is built and no file
/// is touched, whatever else is set.
#[test]
fn a2_skips_without_opt_in() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    // A non-empty directory and a bad budget would both be refused if they were looked at.
    std::fs::create_dir(&fixtures).unwrap();
    std::fs::write(fixtures.join("x.json"), "{}").unwrap();
    for opt in [None, Some("0"), Some(""), Some("yes")] {
        let mut pairs = vec![
            ("ARC_LIVE", "1"),
            ("ANTHROPIC_API_KEY", SENTINEL),
            ("ARC_BUDGET_USD", "bogus"),
        ];
        pairs.extend(opt.map(|v| ("ARC_Q6_SPIKE", v)));
        let started = q6_spike::start(env(&pairs), &fixtures).unwrap();
        assert!(started.is_none(), "{opt:?}");
    }
    let missing = dir.path().join("missing");
    assert!(q6_spike::start(env(&BASE), &missing).unwrap().is_none());
    assert!(!missing.exists(), "the skip touched no file");
    assert_eq!(std::fs::read_dir(&fixtures).unwrap().count(), 1);
}

/// A2: with the opt-in, refused before any call (an error naming the variable, never a value)
/// without `ARC_LIVE=1`, the key, or a valid budget; nothing is created.
#[test]
fn a2_refuses_without_live_key_or_budget() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let without = |skip: &str| -> Vec<(&str, &str)> {
        LIVE.iter().copied().filter(|(k, _)| *k != skip).collect()
    };
    let refused = |pairs: &[(&str, &str)]| q6_spike::start(env(pairs), &fixtures).unwrap_err();
    let e = refused(&without("ARC_LIVE"));
    assert!(e.contains("ARC_LIVE"), "{e}");
    let e = refused(&[LIVE[0], ("ARC_LIVE", "0"), LIVE[2], LIVE[3]]);
    assert!(e.contains("ARC_LIVE"), "{e}");
    let e = refused(&without("ANTHROPIC_API_KEY"));
    assert!(e.contains("ANTHROPIC_API_KEY"), "{e}");
    let e = refused(&[LIVE[0], LIVE[1], ("ANTHROPIC_API_KEY", "  "), LIVE[3]]);
    assert!(e.contains("ANTHROPIC_API_KEY"), "{e}");
    let e = refused(&without("ARC_BUDGET_USD"));
    assert!(e.contains("ARC_BUDGET_USD"), "{e}");
    for var in [
        "ARC_BUDGET_USD",
        "ARC_HTTP_TIMEOUT_SECS",
        "ARC_MONTHLY_BUDGET_USD",
    ] {
        let mut pairs: Vec<(&str, &str)> = without(var);
        pairs.push((var, SENTINEL));
        let e = refused(&pairs);
        assert!(e.contains(var), "{e}");
        assert!(!e.contains(SENTINEL), "{e}");
    }
    // Codex B4: an amount the guard cannot count is refused, never clamped to the cap.
    let e = refused(&[
        LIVE[0],
        LIVE[1],
        LIVE[2],
        ("ARC_BUDGET_USD", "18446744073709551616"),
    ]);
    assert!(e.contains("ARC_BUDGET_USD"), "{e}");
    assert!(!fixtures.exists(), "a refusal creates nothing");
    // Accepted: a client with the default roles; nothing is sent. The directory is claimed
    // (its marker held) until the run is dropped.
    let started = q6_spike::start(env(&LIVE), &fixtures).unwrap().unwrap();
    assert_eq!(started.cap, q6_spike::Q6_CAP);
    assert!(started.client.is_paid());
    assert!(!format!("{:?}", started.client).contains(SENTINEL));
    assert!(fixtures.join(q6_spike::LOCK_FILE).exists());
    drop(started);
    assert_eq!(std::fs::read_dir(&fixtures).unwrap().count(), 0);
}

/// Every override, record and base-URL variable, set to something else (A3).
fn hostile() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for role in Role::ALL {
        v.push((role.env_name("MODEL"), "claude-haiku-5-5".into()));
        v.push((role.env_name("EFFORT"), "max".into()));
        v.push((role.env_name("MAX_TOKENS"), "9999".into()));
        v.push((role.env_name("FALLBACKS"), "claude-haiku-5-5".into()));
    }
    for (k, val) in [
        ("ARC_RECORD", "0"),
        ("ARC_FIXTURES_DIR", "/nonexistent/q6-fixtures"),
        ("ANTHROPIC_BASE_URL", "http://127.0.0.1:9"),
        ("ARC_RUN_ID", "live-lite-hostile"),
        ("ARC_PRICES_PATH", "/nonexistent/prices.toml"),
        ("ARC_HTTP_TIMEOUT_SECS", "7"),
        ("ARC_BUDGET_USD", "50"),
        ("ANTHROPIC_API_KEY", SENTINEL),
    ] {
        v.push((k.into(), val.into()));
    }
    v
}

/// A3: a hostile environment changes no request: every role at `RoleConfig::default_for`
/// (model, effort, `max_tokens`, B's cache TTL, no fallbacks); recording into the run's own
/// directory, the base URL masked, the run id the spike's.
#[tokio::test(flavor = "multi_thread")]
async fn a3_hostile_environment_changes_no_request() {
    let h = hostile();
    let pairs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let hostile_run = fake_run(&pairs, &happy(), false).await;
    let clean = fake_run(&BASE, &happy(), false).await;
    assert!(hostile_run.run.passed, "{}", hostile_run.run.report);
    assert_eq!(hostile_run.cap, q6_spike::Q6_CAP);
    let (a, b) = (hostile_run.fake.requests(), clean.fake.requests());
    assert_eq!(a.len(), 7);
    assert_eq!(
        a.iter().map(request_text).collect::<Vec<_>>(),
        b.iter().map(request_text).collect::<Vec<_>>()
    );
    for (req, c) in a.iter().zip(&hostile_run.run.log) {
        let want = RoleConfig::default_for(c.role);
        assert_eq!(req.model, want.model);
        assert_eq!(req.max_tokens, want.max_tokens);
        assert_eq!(req.fallbacks, None);
        let effort = req.output_config.as_ref().map(|o| o.effort);
        assert_eq!(effort, Some(want.effort), "{}", c.role);
        // M5/11 (D70 c): no request asks for top-level caching; only B's Phase 5 (its one
        // unstructured call) puts a breakpoint on its system prompt, with B's TTL.
        assert_eq!(req.cache_control, None, "{}", c.role);
        let breakpoints: Vec<_> = (req.system.iter().flatten())
            .map(|b| b.cache_control)
            .collect();
        let phase5 = c.role == Role::Builder && req.format().is_none();
        let want = if phase5 {
            vec![want.cache_ttl.map(Into::into)]
        } else {
            vec![None]
        };
        assert_eq!(breakpoints, want, "{}", c.role);
    }
    let dir = Path::new("/tmp/q6-own-dir");
    let l = q6_spike::lookup(env(&pairs), dir);
    assert_eq!(l("ARC_RECORD").as_deref(), Some("1"));
    assert_eq!(l("ARC_FIXTURES_DIR").as_deref(), Some("/tmp/q6-own-dir"));
    assert_eq!(l("ANTHROPIC_BASE_URL"), None);
    assert_eq!(l("ARC_PRICES_PATH"), None);
    assert_eq!(l("ARC_RUN_ID"), Some(q6_spike::run_id()));
    assert_eq!(l("ARC_HTTP_TIMEOUT_SECS").as_deref(), Some("7"));
    for role in Role::ALL {
        for what in ["MODEL", "EFFORT", "MAX_TOKENS", "FALLBACKS"] {
            assert_eq!(l(&role.env_name(what)), None);
        }
    }
    // The report names each role's model.
    let report = &hostile_run.run.report;
    assert!(line(report, "role-config S ").contains(&format!("model={OPUS} effort=high")));
    assert!(line(report, "role-config B ").ends_with("max_tokens=16000 cache=5m"));
    assert!(line(report, "role-config T ").contains(&format!("model={HAIKU} effort=low")));
    assert!(!report.contains(SENTINEL));
}

/// A3: the live client builds from the hostile environment with the default roles.
#[test]
fn a3_live_client_has_the_production_roles() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let mut h = hostile();
    h.push(("ARC_LIVE".into(), "1".into()));
    h.push(("ARC_Q6_SPIKE".into(), "1".into()));
    let pairs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let started = q6_spike::start(env(&pairs), &fixtures).unwrap().unwrap();
    assert_eq!(started.cap, q6_spike::Q6_CAP);
    for role in Role::ALL {
        assert_eq!(
            started.client.roles().get(role),
            &RoleConfig::default_for(role)
        );
    }
}

/// A4: the cap is `min(ARC_BUDGET_USD, $4.00)`; the build budget uses it; the run id carries the
/// spike's mark and never live-lite's.
#[test]
fn a4_cap_is_clamped_and_run_id_marked() {
    let cap = |v: &str| {
        let l = q6_spike::lookup(env(&[("ARC_BUDGET_USD", v)]), Path::new("/x"));
        BudgetConfig::from_env(&l).map(|c| c.run_cap)
    };
    assert_eq!(cap("4").unwrap(), MicroUsd(4_000_000));
    assert_eq!(cap("200").unwrap(), MicroUsd(4_000_000));
    assert_eq!(cap("4.000001").unwrap(), MicroUsd(4_000_000));
    // Codex B4: too large to count is refused (the guard's own rule), not clamped.
    assert!(cap("18446744073709551616").is_err());
    assert_eq!(cap("18446744073709").unwrap(), MicroUsd(4_000_000));
    assert_eq!(cap("0.5").unwrap(), MicroUsd(500_000));
    assert!(cap("1e9").is_err());
    assert!(cap("-1").is_err());
    let unset = BudgetConfig::from_env(q6_spike::lookup(env(&[]), Path::new("/x")));
    assert!(unset.is_err());
    assert_eq!(
        q6_spike::builder_config(MicroUsd(1_234)).max_build_cost,
        MicroUsd(1_234)
    );
    let id = q6_spike::run_id();
    assert!(id.starts_with("q6-spike-"), "{id}");
    assert!(!id.contains("live-lite"), "{id}");
    assert!(id.ends_with(&format!("-{}", std::process::id())), "{id}");
    let l = q6_spike::lookup(env(&[("ARC_RUN_ID", "live-lite-x")]), Path::new("/x"));
    assert_eq!(BudgetConfig::from_env(&l).map(|c| c.run_id).ok(), None);
    let l = q6_spike::lookup(
        env(&[("ARC_RUN_ID", "live-lite-x"), ("ARC_BUDGET_USD", "1")]),
        Path::new("/x"),
    );
    assert_eq!(BudgetConfig::from_env(&l).unwrap().run_id, id);
}

/// A4: a cap too small for any call: the guard refuses S, the build budget B/J; nothing is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a4_tiny_cap_sends_nothing() {
    let pairs = [
        ("ANTHROPIC_API_KEY", SENTINEL),
        ("ARC_BUDGET_USD", "0.000001"),
    ];
    let r = fake_run(&pairs, &happy(), true).await;
    assert_eq!(r.cap, MicroUsd(1));
    assert_eq!(r.fake.calls(), 0);
    assert!(!r.run.passed);
    assert!(line(&r.run.report, "outcome S solve: ").starts_with("outcome S solve: cap tries=1"));
    assert!(
        line(&r.run.report, "outcome J verdict: ").starts_with("outcome J verdict: cap tries=0")
    );
    assert_eq!(r.run.written, Ok(()));
    // Codex M3: a recorded guard refusal cannot be replayed; replay refuses the directory.
    let e = q6_spike::replay(&r.fixtures).await.unwrap_err();
    assert!(e.contains("not replayable"), "{e}");
    assert!(e.contains("do not commit"), "{e}");
    assert!(e.contains("outcome S solve: cap tries=1"), "{e}");
}

/// One carried input of a request: its marker, its length in the scripted run, its cap, and
/// whether it is re-sent escaped (B's artifacts are; S's transcript is capped as sent, D52 g).
struct Carried {
    mark: &'static str,
    len: usize,
    cap: usize,
    escaped: bool,
}

/// What each step's request carries, as `phases.rs` builds it: Phase 1 the transcript; 2 the
/// transcript and the isolation; 3 the isolation's input (the query, as large as the isolation
/// reply allows) and the decomposition, no transcript; 4 the transcript, the decomposition and
/// the parameters (the isolation is only checked, not sent); T Phase 3's parameters as its specs.
fn carried(name: &str) -> Vec<Carried> {
    let t = texts();
    let (r, tr) = (q6_spike::REPLY_BYTES, q6_spike::TRANSCRIPT_BYTES);
    let item = |mark, len, cap, escaped| Carried {
        mark,
        len,
        cap,
        escaped,
    };
    let transcript = item(S_MARK, t[0].len(), tr, false);
    let iso = item(ISO_MARK, t[1].len(), r, true);
    // Phase 3 carries only the isolation's input: it grows to what the isolation reply allows.
    let input = item(live_lite::QUERY, t[1].len(), r, true);
    let dec = item(DEC_MARK, t[2].len(), r, true);
    let par = item(PAR_MARK, t[3].len(), r, true);
    match name {
        "phase 1" => vec![transcript],
        "phase 2" => vec![transcript, iso],
        "phase 3" => vec![input, dec],
        "phase 4" => vec![transcript, dec, par],
        "extraction" => vec![par],
        _ => vec![],
    }
}

/// `req` with each carried input at its cap: its marker replaced by enough `x`s that the item's
/// length becomes its cap (times `expansion` for an escaped item), asserting the marker occurs
/// exactly once and the request grows by exactly the added bytes.
fn at_caps(req: &MessagesRequest, items: &[Carried], expansion: usize) -> MessagesRequest {
    let before = arc_llm::json_len(req).unwrap();
    let text = request_text(req);
    let mut added = 0;
    let mut r = req.clone();
    for item in items {
        assert_eq!(text.matches(item.mark).count(), 1, "{}", item.mark);
        let target = item.cap * if item.escaped { expansion } else { 1 };
        let fill = "x".repeat(item.mark.len() + target - item.len);
        added += fill.len() - item.mark.len();
        for m in &mut r.messages {
            for b in &mut m.content {
                if let InputBlock::Text { text, .. } = b {
                    *text = text.replacen(item.mark, &fill, 1);
                }
            }
        }
    }
    assert_eq!(arc_llm::json_len(&r).unwrap(), before + added as u64);
    r
}

/// The guard's own worst case (`PriceTable::max_cost`, every reply at its full `max_tokens`) of
/// the run's requests with every carried input at its cap ([`at_caps`]): (sum, largest single
/// reservation, its step).
fn worst_case(r: &FakeRun, expansion: usize) -> (MicroUsd, MicroUsd, String) {
    let prices = PriceTable::bundled().unwrap();
    let reqs = r.fake.requests();
    let (mut sum, mut largest, mut dearest) = (MicroUsd::ZERO, MicroUsd::ZERO, String::new());
    for step in &r.run.steps {
        for i in step.calls.clone() {
            let m = prices
                .max_cost(&at_caps(&reqs[i], &carried(&step.name), expansion))
                .unwrap();
            sum = sum + m;
            if m > largest {
                largest = m;
                dearest = format!("{} {}", step.role, step.name);
            }
        }
    }
    (sum, largest, dearest)
}

/// A5: the worst-case spend of the plan from the run's actual requests (S's reply and each
/// carried artifact at its 8 KiB cap written without escaping, every reply at full `max_tokens`,
/// the guard's `max_cost`) fits the cap. D62's padded figure (every carried artifact byte
/// escaped six times; the transcript is capped as sent) does not, and is accepted (the guard
/// refuses any call that would pass the cap).
#[tokio::test(flavor = "multi_thread")]
async fn a5_worst_case_fits_the_cap() {
    let r = fake_run(&BASE, &happy(), false).await;
    assert!(r.run.passed, "{}", r.run.report);
    assert_eq!(r.fake.calls(), 7);
    // What each request carries, as built (Codex M5): Phase 4 has no isolation, Phase 3 no
    // transcript.
    let reqs = r.fake.requests();
    let all = [S_MARK, ISO_MARK, DEC_MARK, PAR_MARK];
    let carries = |i: usize| -> Vec<&str> {
        let text = request_text(&reqs[i]);
        all.iter().copied().filter(|m| text.contains(m)).collect()
    };
    assert_eq!(carries(1), [S_MARK]);
    assert_eq!(carries(2), [S_MARK, ISO_MARK]);
    assert_eq!(carries(3), [DEC_MARK]);
    assert_eq!(carries(4), [S_MARK, DEC_MARK, PAR_MARK]);
    assert_eq!(carries(6), [PAR_MARK]);
    assert!(carries(0).is_empty() && carries(5).is_empty());
    let (sum, largest, dearest) = worst_case(&r, 1);
    let (padded, padded_largest, _) = worst_case(&r, 6);
    println!(
        "A5: worst-case spend {sum} over 7 calls; largest single reservation {largest} \
         ({dearest}); cap {}",
        q6_spike::Q6_CAP
    );
    println!(
        "A5: padded worst case (every carried artifact byte escaped six times) {padded}; \
         largest reservation {padded_largest}"
    );
    assert!(sum <= q6_spike::Q6_CAP, "worst-case spend {sum}");
    assert!(padded > q6_spike::Q6_CAP, "padded {padded}");
}

/// A6: the run's builder settings.
#[test]
fn a6_run_settings() {
    let c = q6_spike::builder_config(q6_spike::Q6_CAP);
    assert_eq!(c.max_format_retries, 0);
    assert_eq!(c.max_reply_bytes, 8 * 1024);
    assert_eq!(c.max_transcript_bytes, 8 * 1024);
    assert_eq!(c.max_build_cost, q6_spike::Q6_CAP);
    let mut d = BuilderConfig::default();
    d.max_format_retries = 0;
    d.max_reply_bytes = 8 * 1024;
    d.max_transcript_bytes = 8 * 1024;
    d.max_build_cost = q6_spike::Q6_CAP;
    assert_eq!(
        format!("{c:?}"),
        format!("{d:?}"),
        "everything else is the default"
    );
}

/// A6: S's reply above the 8 KiB transcript cap is B's input too large, not sent; B's later
/// phases and T are skipped.
#[tokio::test(flavor = "multi_thread")]
async fn a6_long_s_reply_is_not_sent_to_b() {
    let mut replies = happy();
    let long = format!("{}. The answer is 36.", "a".repeat(9 * 1024));
    replies[0] = reply(OPUS, &long, "end_turn", &usage(100, 3000));
    let replies = vec![replies[0].clone(), replies[5].clone()];
    let r = fake_run(&BASE, &replies, false).await;
    assert_eq!(outcome(&r.run, Role::Source, "solve"), &Outcome::Pass);
    assert!(
        matches!(
            outcome(&r.run, Role::Builder, "phase 1"),
            Outcome::InputTooLarge {
                what: "transcript",
                cap: 8192,
                ..
            }
        ),
        "{}",
        r.run.report
    );
    assert_eq!(r.fake.calls(), 2, "S and J only");
    assert!(
        line(&r.run.report, "outcome B phase 1: ")
            .starts_with("outcome B phase 1: too large tries=0")
    );
    assert_eq!(
        outcome(&r.run, Role::Target, "extraction"),
        &Outcome::Skipped
    );
}

/// A6: a reply a host validator refuses is invalid after one attempt, not re-asked.
#[tokio::test(flavor = "multi_thread")]
async fn a6_invalid_reply_is_not_reasked() {
    let mut replies = happy();
    replies[6] = reply(HAIKU, r#"{"values": [24]}"#, "end_turn", &usage(100, 20));
    let r = fake_run(&BASE, &replies, false).await;
    let t = outcome(&r.run, Role::Target, "extraction");
    assert!(matches!(t, Outcome::Invalid { attempts: 1, .. }), "{t:?}");
    assert!(
        line(&r.run.report, "outcome T extraction: ")
            .starts_with("outcome T extraction: invalid tries=1 (")
    );
    assert_eq!(r.fake.calls(), 7);
    assert!(!r.run.passed);
}

/// A7: a non-empty fixture directory is refused before any client exists; a file in it is never
/// touched; an empty one is claimed.
#[test]
fn a7_non_empty_directory_is_refused() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    std::fs::create_dir(&fixtures).unwrap();
    drop(q6_spike::start(env(&LIVE), &fixtures).unwrap().unwrap());
    std::fs::write(fixtures.join("old.json"), "old").unwrap();
    let e = q6_spike::start(env(&LIVE), &fixtures).unwrap_err();
    assert!(e.contains("not empty"), "{e}");
    assert_eq!(
        std::fs::read_to_string(fixtures.join("old.json")).unwrap(),
        "old"
    );
    assert_eq!(
        std::fs::read_dir(&fixtures).unwrap().count(),
        1,
        "the marker was removed"
    );
    // A file where the directory should be is refused too.
    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    assert!(q6_spike::claim(&file).is_err());
}

/// A7 (Codex M1): of two starters on one directory exactly one is admitted, before either sends;
/// the other's refusal leaves the first one's marker in place; after the first run publishes its
/// report the directory is not empty, so a later starter is refused too.
#[tokio::test(flavor = "multi_thread")]
async fn a7_two_starters_admit_exactly_one() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let first = q6_spike::start(env(&LIVE), &fixtures).unwrap().unwrap();
    let e = q6_spike::start(env(&LIVE), &fixtures).unwrap_err();
    assert!(e.contains("held by another Q6 recording"), "{e}");
    assert!(fixtures.join(q6_spike::LOCK_FILE).exists());
    let both = std::thread::scope(|s| {
        let a = s.spawn(|| q6_spike::claim(&dir.path().join("race")));
        let b = s.spawn(|| q6_spike::claim(&dir.path().join("race")));
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(both.iter().filter(|r| r.is_ok()).count(), 1, "{both:?}");
    drop(both);
    // The first run, on a fake client, holding its claim until the report is published.
    let (client, cap, fake) = fake_client(&BASE, &happy(), dir.path(), &fixtures, true);
    let started = q6_spike::Started {
        client,
        cap,
        lock: first.lock,
    };
    drop(first.client);
    let (printed, verdict) = q6_spike::live(started, SENTINEL.to_owned(), fixtures.clone()).await;
    assert_eq!(verdict, Ok(()), "{printed}");
    assert_eq!(fake.calls(), 7);
    assert!(!fixtures.join(q6_spike::LOCK_FILE).exists());
    assert!(fixtures.join(q6_spike::REPORT_FILE).exists());
    let e = q6_spike::start(env(&LIVE), &fixtures).unwrap_err();
    assert!(e.contains("not empty"), "{e}");
}

/// A7: every exchange is recorded through the real recorder, and the report is written as
/// `report.txt`; no file holds the key.
#[tokio::test(flavor = "multi_thread")]
async fn a7_records_every_exchange_and_the_report() {
    let r = fake_run(&BASE, &happy(), true).await;
    assert!(r.run.passed, "{}", r.run.report);
    assert_eq!(r.run.written, Ok(()));
    let mut fixtures = 0;
    for entry in std::fs::read_dir(&r.fixtures).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains(SENTINEL), "{}", path.display());
        if path.extension().is_some_and(|e| e == "json") {
            fixtures += 1;
        }
    }
    assert_eq!(fixtures, 7);
    let written = std::fs::read_to_string(r.fixtures.join(q6_spike::REPORT_FILE)).unwrap();
    assert_eq!(written, r.run.report);
}

/// A7: a record error (the recorder refuses a reply holding the key) fails the run after its
/// report is built; the run stops at the latch.
#[tokio::test(flavor = "multi_thread")]
async fn a7_record_error_fails_the_run() {
    let mut replies = happy();
    let leaked = format!("{} {SENTINEL}", texts()[0]);
    replies[0] = reply(OPUS, &leaked, "end_turn", &usage(100, 700));
    let r = fake_run(&BASE, &replies, true).await;
    assert!(!r.run.passed);
    let plumbing = line(&r.run.report, "plumbing: ");
    assert!(plumbing.contains("record error: "), "{plumbing}");
    assert!(plumbing.contains("secret detected"), "{plumbing}");
    let result = line(&r.run.report, "result: ");
    assert!(
        result.starts_with("result: FAIL (B phase 1: cap; B phase 2: skipped"),
        "{result}"
    );
    assert!(result.contains("J verdict: cap"), "{result}");
    assert_eq!(r.fake.calls(), 1, "the latch stopped the run");
    assert!(!r.run.report.contains(SENTINEL));
}

/// A7: the report goes through the fixtures' secret scan; a hit refuses the write.
#[tokio::test(flavor = "multi_thread")]
async fn a7_report_scan_refuses_secrets() {
    assert_eq!(q6_spike::scan("call 1 S solve ok", SENTINEL).await, Ok(()));
    for bad in [
        format!("a {SENTINEL} b"),
        "x sk-ant-abc".to_owned(),
        "X-Api-Key".to_owned(),
    ] {
        let e = q6_spike::scan(&bad, SENTINEL).await.unwrap_err();
        assert!(e.contains("secret scan"), "{e}");
        assert!(!e.contains(SENTINEL), "{e}");
    }
}

/// A8: the report's lines.
#[tokio::test(flavor = "multi_thread")]
async fn a8_report_lines() {
    let r = fake_run(&BASE, &happy(), false).await;
    let report = &r.run.report;
    assert_eq!(
        report.lines().next().unwrap(),
        "q6-spike report (D65): cap $4.000000"
    );
    let prices = PriceTable::bundled().unwrap();
    let reqs = r.fake.requests();
    let c3 = line(report, "call 3 ");
    assert!(
        c3.starts_with(&format!(
            "call 3 B phase 2 served={OPUS} in=3 out=900 cache_read=0 cache_write=2002 bytes={} \
             format=yes schema_bytes=",
            arc_llm::json_len(&reqs[2]).unwrap()
        )),
        "{c3}"
    );
    assert!(c3.contains(" stop=end_turn reserved=$"), "{c3}");
    assert!(
        c3.contains(&format!(
            " reserved={} cost=$",
            prices.max_cost(&reqs[2]).unwrap()
        )),
        "{c3}"
    );
    let ms = c3.rsplit_once(" ms=").unwrap().1;
    assert!(ms.parse::<u128>().is_ok(), "{c3}");
    assert!(line(report, "call 1 ").contains(" format=no stop=end_turn "));
    assert!(line(report, "role B ").starts_with(
        "role B calls=4 reserved=4 refused=0 in=12 out=3600 cache_read=0 cache_write=8010 "
    ));
    assert!(report.contains("guard:\nrun q6-spike-test-"), "{report}");
    let n = prices.structured_output_tokens();
    let opus = line(report, &format!("n-check {OPUS} "));
    assert!(
        opus.starts_with(&format!(
            "n-check {OPUS} structured_output_tokens={n} max_excess="
        )),
        "{opus}"
    );
    assert!(opus.ends_with(" status=ok"), "{opus}");
    assert!(line(report, &format!("n-check {HAIKU} ")).contains("(call 7)"));
    assert_eq!(
        line(report, "prompt-cache B "),
        "prompt-cache B cache_write=8010 cache_read=0 reasks=0"
    );
    assert!(line(report, "prompt-cache note: ").contains("request no caching (D70 c)"));
    assert_eq!(
        line(report, "outcome S solve: "),
        "outcome S solve: pass tries=1"
    );
    assert_eq!(line(report, "plumbing: "), "plumbing: ok");
}

/// A8 (c), (d): N-check statuses; the note is left out when B read its cache.
#[tokio::test(flavor = "multi_thread")]
async fn a8_n_check_status_and_cache_reads() {
    assert_eq!(q6_spike::status(100, 4096), "ok");
    assert_eq!(q6_spike::status(3276, 4096), "ok");
    assert_eq!(q6_spike::status(3277, 4096), "close");
    assert_eq!(q6_spike::status(4096, 4096), "close");
    assert_eq!(q6_spike::status(4097, 4096), "over");
    let mut replies = happy();
    let t = texts();
    replies[2] = reply(
        OPUS,
        &t[2],
        "end_turn",
        &json!({"input_tokens": 90_000, "output_tokens": 10, "cache_read_input_tokens": 50}),
    );
    let r = fake_run(&BASE, &replies, false).await;
    let opus = line(&r.run.report, &format!("n-check {OPUS} "));
    assert!(opus.ends_with("(call 3) status=over"), "{opus}");
    assert_eq!(
        line(&r.run.report, "prompt-cache B "),
        "prompt-cache B cache_write=6008 cache_read=50 reasks=0"
    );
    assert!(!r.run.report.contains("prompt-cache note"));
}

/// A10 (with A9): the whole driver recorded into a temp directory, then replayed from it, offline
/// and free, reproduces the recorded report's replay-stable part.
#[tokio::test(flavor = "multi_thread")]
async fn a10_record_then_replay_reproduces_the_run() {
    let r = fake_run(&BASE, &happy(), true).await;
    assert!(r.run.passed, "{}", r.run.report);
    let Replayed::Run { run, recorded } = q6_spike::replay(&r.fixtures).await.unwrap() else {
        panic!("no fixtures replayed");
    };
    println!("{}", run.report);
    assert_eq!(recorded, r.run.report);
    q6_spike::check_replay(&run, &recorded).unwrap();
    let stable = q6_spike::stable(&recorded);
    assert_eq!(stable.iter().filter(|l| l.starts_with("call ")).count(), 7);
    assert_eq!(
        stable.iter().filter(|l| l.starts_with("outcome ")).count(),
        7
    );
    assert!(
        stable
            .iter()
            .all(|l| !l.contains("reserved=") && !l.contains(" ms="))
    );
    // Free: the replay reserved nothing, and says so rather than counting refusals (Codex B5).
    assert!(
        run.log
            .iter()
            .all(|c| c.reservation.is_none() && c.cost.is_none())
    );
    let total = line(&run.report, "total ");
    assert!(
        total.starts_with("total calls=7 reserved=- refused=- in="),
        "{total}"
    );
    // Tests n2: every role line too.
    for role in ["S", "B", "J", "T"] {
        let l = line(&run.report, &format!("role {role} "));
        assert!(l.contains(" reserved=- refused=- "), "{l}");
    }
    assert!(line(&r.run.report, "total ").starts_with("total calls=7 reserved=7 refused=0 "));
    assert!(run.report.contains("(free client: no guard)"));
}

/// A9: the only skip is a missing or empty directory; no `report.txt`, an oversized or
/// non-regular one, a replay miss or a different outcome fails.
#[tokio::test(flavor = "multi_thread")]
async fn a9_replay_skips_only_without_fixtures() {
    let dir = private_tempdir();
    let missing = dir.path().join("missing");
    assert!(matches!(
        q6_spike::replay(&missing).await.unwrap(),
        Replayed::NoFixtures
    ));
    let empty = dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert!(matches!(
        q6_spike::replay(&empty).await.unwrap(),
        Replayed::NoFixtures
    ));

    let r = fake_run(&BASE, &happy(), true).await;
    let report = r.fixtures.join(q6_spike::REPORT_FILE);
    let saved = std::fs::read_to_string(&report).unwrap();
    // A changed outcome line.
    std::fs::write(
        &report,
        saved.replace("outcome J verdict: pass", "outcome J verdict: schema"),
    )
    .unwrap();
    let Replayed::Run { run, recorded } = q6_spike::replay(&r.fixtures).await.unwrap() else {
        panic!()
    };
    let e = q6_spike::check_replay(&run, &recorded).unwrap_err();
    assert!(e.contains("outcome J verdict"), "{e}");
    // Codex M2: an oversized report and a FIFO without a writer are refused, never read whole
    // or waited on.
    let big = "x".repeat(usize::try_from(q6_spike::MAX_REPORT_BYTES).unwrap() + 1);
    std::fs::write(&report, &big).unwrap();
    let e = q6_spike::replay(&r.fixtures).await.unwrap_err();
    assert!(e.contains("over"), "{e}");
    std::fs::remove_file(&report).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&report)
        .status()
        .unwrap();
    assert!(made.success());
    let e = q6_spike::replay(&r.fixtures).await.unwrap_err();
    assert!(e.contains("not a regular file"), "{e}");
    std::fs::remove_file(&report).unwrap();
    // No report.
    assert!(q6_spike::replay(&r.fixtures).await.is_err());
    std::fs::write(&report, &saved).unwrap();
    // Codex M4: a replay miss fails on its own, even against a report that records the same
    // miss.
    let t_key = arc_llm::replay::request_key(&r.fake.requests()[6]).unwrap();
    std::fs::remove_file(r.fixtures.join(format!("{t_key}.json"))).unwrap();
    let Replayed::Run { run, recorded } = q6_spike::replay(&r.fixtures).await.unwrap() else {
        panic!()
    };
    let e = q6_spike::check_replay(&run, &recorded).unwrap_err();
    assert!(e.contains("replay miss") && e.contains("call 7 (T)"), "{e}");
    let e = q6_spike::check_replay(&run, &run.report).unwrap_err();
    assert!(e.contains("replay miss"), "{e}");
    // Recorded with the miss as its outcome, the directory is refused as not replayable.
    std::fs::write(&report, &run.report).unwrap();
    let e = q6_spike::replay(&r.fixtures).await.unwrap_err();
    assert!(e.contains("not replayable"), "{e}");
}

// ---- round 1 review additions ----

/// Replays the fixtures with the recorded report changed (first `from` replaced by `to`).
async fn replay_with_changed_report(fixtures: &Path, from: &str, to: &str) -> Result<(), String> {
    let report = fixtures.join(q6_spike::REPORT_FILE);
    let saved = std::fs::read_to_string(&report).unwrap();
    assert!(saved.contains(from), "{from}");
    std::fs::write(&report, saved.replacen(from, to, 1)).unwrap();
    let Replayed::Run { run, recorded } = q6_spike::replay(fixtures).await.unwrap() else {
        panic!()
    };
    std::fs::write(&report, saved).unwrap();
    q6_spike::check_replay(&run, &recorded)
}

/// Tests m1: the n-check and prompt-cache lines are part of the replay-stable comparison (A9).
#[tokio::test(flavor = "multi_thread")]
async fn r1_replay_compares_n_check_and_prompt_cache_lines() {
    let r = fake_run(&BASE, &happy(), true).await;
    let e = replay_with_changed_report(&r.fixtures, " status=ok", " status=over").await;
    assert!(e.is_err(), "a changed n-check line was accepted");
    let from = "prompt-cache B cache_write=8010";
    let e = replay_with_changed_report(&r.fixtures, from, "prompt-cache B cache_write=1").await;
    assert!(e.is_err(), "a changed prompt-cache line was accepted");
}

/// Tests m2: the free-client plumbing must hold for a replay to pass (A9).
#[tokio::test(flavor = "multi_thread")]
async fn r2_replay_plumbing_problem_fails() {
    let r = fake_run(&BASE, &happy(), true).await;
    let Replayed::Run { mut run, recorded } = q6_spike::replay(&r.fixtures).await.unwrap() else {
        panic!()
    };
    q6_spike::check_replay(&run, &recorded).unwrap();
    run.plumbing.push("call 1: a reply without usage".into());
    assert!(q6_spike::check_replay(&run, &recorded).is_err());
}

/// Tests m3, Codex B3: a report that fails the secret scan is neither written nor printed by
/// the live test's output path; only the fixed line is.
#[tokio::test(flavor = "multi_thread")]
async fn r3_report_failing_the_scan_is_neither_written_nor_printed() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let (client, cap, _fake) = fake_client(&BASE, &happy(), dir.path(), &fixtures, true);
    // A "secret" every report contains.
    let secret = "q6-spike report (D65)";
    let started = q6_spike::Started {
        client,
        cap,
        lock: q6_spike::claim(&fixtures).unwrap(),
    };
    let (printed, verdict) = q6_spike::live(started, secret.to_owned(), fixtures.clone()).await;
    assert_eq!(printed, q6_spike::WITHHELD);
    assert!(!printed.contains(secret));
    assert_eq!(verdict, Err("Q6 spike: the report failed the secret scan"));
    assert!(!fixtures.join(q6_spike::REPORT_FILE).exists());
}

/// Codex B3: the key quoted by a validator error (Phase 3's repeated descriptions) reaches the
/// report; the scan withholds it from stdout and from `report.txt`.
#[tokio::test(flavor = "multi_thread")]
async fn r3_key_in_a_validator_error_is_not_printed() {
    let mut replies = happy();
    let param = |v: Value| {
        json!({"description": SENTINEL, "value": v, "format_example": "3",
               "valid_range": "a non-negative number",
               "kind": "number", "shape": "scalar", "min": 0, "max": null})
    };
    let params = json!({"template": TEMPLATE, "parameters": [param(json!(24)), param(json!(0.5))],
                        "answer": {"kind": "number", "shape": "scalar", "min": null, "max": null},
                        "conditions": [], "other_conditions": false});
    replies[3] = reply(OPUS, &params.to_string(), "end_turn", &cached(2000, 900));
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let (client, cap, _fake) = fake_client(&BASE, &replies, dir.path(), &fixtures, true);
    let started = q6_spike::Started {
        client,
        cap,
        lock: q6_spike::claim(&fixtures).unwrap(),
    };
    let (printed, verdict) = q6_spike::live(started, SENTINEL.to_owned(), fixtures.clone()).await;
    assert!(!printed.contains(SENTINEL), "{printed}");
    assert!(verdict.is_err());
    assert!(!verdict.unwrap_err().contains(SENTINEL));
    if let Ok(text) = std::fs::read_to_string(fixtures.join(q6_spike::REPORT_FILE)) {
        assert!(!text.contains(SENTINEL));
    }
}

/// Tests m4: `start` returns a budget below the cap, and it reaches the build budget and the
/// report header.
#[tokio::test(flavor = "multi_thread")]
async fn r4_budget_below_the_cap_propagates() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let pairs = [LIVE[0], LIVE[1], LIVE[2], ("ARC_BUDGET_USD", "0.5")];
    let started = q6_spike::start(env(&pairs), &fixtures).unwrap().unwrap();
    assert_eq!(started.cap, MicroUsd(500_000));
    assert_eq!(
        q6_spike::builder_config(started.cap).max_build_cost,
        MicroUsd(500_000)
    );
    let r = fake_run(&[BASE[0], ("ARC_BUDGET_USD", "0.5")], &happy(), false).await;
    assert_eq!(r.cap, MicroUsd(500_000));
    assert_eq!(
        r.run.report.lines().next().unwrap(),
        "q6-spike report (D65): cap $0.500000"
    );
}

/// Tests m5: the variable refusals come before the directory is looked at (A2 order).
#[test]
fn r5_variable_refusals_come_before_the_directory_check() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    std::fs::create_dir(&fixtures).unwrap();
    std::fs::write(fixtures.join("old.json"), "old").unwrap();
    let e = q6_spike::start(env(&[LIVE[0], LIVE[2], LIVE[3]]), &fixtures).unwrap_err();
    assert!(e.contains("ARC_LIVE"), "{e}");
    let e = q6_spike::start(env(&[LIVE[0], LIVE[1], LIVE[3]]), &fixtures).unwrap_err();
    assert!(e.contains("ANTHROPIC_API_KEY"), "{e}");
    let e = q6_spike::start(env(&[LIVE[0], LIVE[1], LIVE[2]]), &fixtures).unwrap_err();
    assert!(e.contains("ARC_BUDGET_USD"), "{e}");
    assert!(!fixtures.join(q6_spike::LOCK_FILE).exists());
}

/// Tests m6: the `refused`, `transport` and `setup` labels.
#[tokio::test(flavor = "multi_thread")]
async fn r6_refused_transport_and_setup_labels() {
    let mut replies = happy();
    replies[0] = reply(OPUS, "no", "refusal", &usage(100, 1));
    let r = fake_run(&BASE, &replies[..1], false).await;
    assert!(
        line(&r.run.report, "outcome S solve: ").starts_with("outcome S solve: refused tries=1 ("),
        "{}",
        r.run.report
    );
    let mut replies = happy();
    replies[5] = json!({"type": "error", "error": {"type": "x", "message": "y"}}).to_string();
    let r = fake_run(&BASE, &replies[..6], false).await;
    assert!(
        line(&r.run.report, "outcome J verdict: ")
            .starts_with("outcome J verdict: transport tries=1 ("),
        "{}",
        r.run.report
    );
    assert_eq!(q6_spike::label(&Outcome::Other("setup: x".into())), "setup");
    assert_eq!(q6_spike::label(&Outcome::Other("x".into())), "other");
}

/// Rust and spec minors: specs that do not deserialise are an error, never an empty list.
#[test]
fn r7_bad_specs_are_an_error() {
    let ok = live_lite::specs_from(vec![
        json!({"description": "d", "format_example": "1", "valid_range": "r"}),
    ]);
    assert_eq!(ok.unwrap().len(), 1);
    let e = live_lite::specs_from(vec![json!({"description": 1})]).unwrap_err();
    assert!(e.contains("Phase 3's parameters as T's specs"), "{e}");
}

// ---- reviewer-tests round 2 additions ----

/// The live verdict fails a run that did not pass, even when report.txt was written.
#[tokio::test(flavor = "multi_thread")]
async fn v1_live_verdict_fails_a_failed_run() {
    let mut replies = happy();
    replies[6] = reply(HAIKU, r#"{"values": [24]}"#, "end_turn", &usage(100, 20));
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let (client, cap, _fake) = fake_client(&BASE, &replies, dir.path(), &fixtures, true);
    let started = q6_spike::Started {
        client,
        cap,
        lock: q6_spike::claim(&fixtures).unwrap(),
    };
    let (printed, verdict) = q6_spike::live(started, SENTINEL.to_owned(), fixtures.clone()).await;
    assert!(fixtures.join(q6_spike::REPORT_FILE).exists());
    assert!(printed.contains("result: FAIL"), "{printed}");
    assert_eq!(
        verdict,
        Err("Q6 spike failed; the report above lists each step's outcome")
    );
}

/// The live verdict fails when report.txt could not be written (an I/O error), and the report is still printed.
#[tokio::test(flavor = "multi_thread")]
async fn v2_live_verdict_fails_when_the_report_is_not_written() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let (client, cap, _fake) = fake_client(&BASE, &happy(), dir.path(), &fixtures, true);
    let lock = q6_spike::claim(&fixtures).unwrap();
    std::fs::create_dir(fixtures.join(q6_spike::REPORT_FILE)).unwrap();
    let started = q6_spike::Started { client, cap, lock };
    let (printed, verdict) = q6_spike::live(started, SENTINEL.to_owned(), fixtures.clone()).await;
    assert!(printed.contains("result: PASS"), "{printed}");
    assert!(printed.contains("report.txt was not written"), "{printed}");
    assert_eq!(verdict, Err("Q6 spike: report.txt was not written"));
}

/// An `ARC_BUDGET_USD` the guard refuses as too large (overflow in the micro-dollar product or sum) is refused, not clamped.
#[test]
fn v3_budget_overflowing_micro_dollars_is_refused() {
    let cap = |v: &str| {
        let l = q6_spike::lookup(env(&[("ARC_BUDGET_USD", v)]), Path::new("/x"));
        BudgetConfig::from_env(&l).map(|c| c.run_cap)
    };
    assert!(cap("18446744073710").is_err());
    assert!(cap("18446744073709.551616").is_err());
    assert_eq!(cap("18446744073709.551615").unwrap(), MicroUsd(4_000_000));
}

/// Replay refuses a report.txt that is a symlink (NOFOLLOW, as D50 c reads fixtures).
#[tokio::test(flavor = "multi_thread")]
async fn v4_replay_refuses_a_symlinked_report() {
    let r = fake_run(&BASE, &happy(), true).await;
    let report = r.fixtures.join(q6_spike::REPORT_FILE);
    let elsewhere = r.fixtures.parent().unwrap().join("elsewhere.txt");
    std::fs::rename(&report, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &report).unwrap();
    assert!(q6_spike::replay(&r.fixtures).await.is_err());
}

/// Round 2 (rust m1): a value this module cannot read as dollars reaches the guard as an
/// invalid one, never unclamped, whatever the guard would make of it (fail closed).
#[test]
fn v5_unreadable_budget_fails_closed() {
    for v in ["$5", "5_000", "1e9", "-1", "0.1234567", ""] {
        assert_eq!(live_lite::clamp_to(v, q6_spike::Q6_CAP), "invalid", "{v:?}");
    }
    assert_eq!(live_lite::clamp_to("50", q6_spike::Q6_CAP), "4.000000");
    let l = q6_spike::lookup(env(&[("ARC_BUDGET_USD", "$5")]), Path::new("/x"));
    assert!(BudgetConfig::from_env(&l).is_err());
}

/// A7 end to end through the live test's path: a record error fails the verdict.
#[tokio::test(flavor = "multi_thread")]
async fn v6_live_verdict_fails_on_a_record_error() {
    let mut replies = happy();
    let leaked = format!("{} {SENTINEL}", texts()[0]);
    replies[0] = reply(OPUS, &leaked, "end_turn", &usage(100, 700));
    let dir = private_tempdir();
    let fixtures = dir.path().join("q6_spike");
    let (client, cap, _fake) = fake_client(&BASE, &replies, dir.path(), &fixtures, true);
    let started = q6_spike::Started {
        client,
        cap,
        lock: q6_spike::claim(&fixtures).unwrap(),
    };
    let (printed, verdict) = q6_spike::live(started, SENTINEL.to_owned(), fixtures.clone()).await;
    assert!(printed.contains("record error: "), "{printed}");
    assert!(!printed.contains(SENTINEL));
    assert_eq!(
        verdict,
        Err("Q6 spike failed; the report above lists each step's outcome")
    );
}

/// Tests n1: a recorded `setup` outcome is refused as not replayable (it may stem from the
/// recording session's own configuration).
#[tokio::test(flavor = "multi_thread")]
async fn v7_recorded_setup_outcome_is_not_replayable() {
    let r = fake_run(&BASE, &happy(), true).await;
    let report = r.fixtures.join(q6_spike::REPORT_FILE);
    let saved = std::fs::read_to_string(&report).unwrap();
    let edited = saved.replace(
        "outcome T extraction: pass tries=1",
        "outcome T extraction: setup tries=0 (setup: x)",
    );
    assert_ne!(edited, saved);
    std::fs::write(&report, edited).unwrap();
    let e = q6_spike::replay(&r.fixtures).await.unwrap_err();
    assert!(
        e.contains("not replayable") && e.contains("setup tries=0"),
        "{e}"
    );
}
