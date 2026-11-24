//! The `live-lite` run (D62, slice M5/04) on paid fakes: the real guard over a
//! [`FakeTransport`] (`LlmClient::fake_paid`) and a temp ledger, no network. These are the proofs
//! of A2–A10; `e2e_live_lite` runs the same driver ([`live_lite::run`]) against the real API.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

mod live_lite;

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use arc_build::prompts;
use arc_llm::wire::{
    CacheCreation, Effort, InputBlock, Message, MessageRole, MessagesRequest, TokenUsage, Usage,
};
use arc_llm::{
    BudgetConfig, BudgetError, BudgetGuard, FakeTransport, LlmClient, LlmError, MicroUsd,
    PriceTable, Role, RoleConfigs, SetupError, TransportError, json_len,
};
use live_lite::{Kind, Outcome, Run};
use serde_json::{Value, json};

/// Never a real key: the tests check that this exact text never leaks.
const SENTINEL: &str = "SENTINEL-KEY-do-not-leak-5e1a";
const TEMPLATE: &str = "Maya picks {{1}} apples in the morning and {{2}} times as many in the \
                        afternoon. How many apples does she pick in total?";

/// A temp directory only its owner can use, whatever the umask (the ledger refuses others).
fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

/// One fake reply.
fn reply(text: &str, stop: &str, usage: &Value) -> String {
    json!({
        "id": "msg_test", "type": "message", "role": "assistant", "model": live_lite::MODEL,
        "content": [{"type": "text", "text": text}], "stop_reason": stop, "usage": usage,
    })
    .to_string()
}

fn usage(input: u64, output: u64) -> Value {
    json!({"input_tokens": input, "output_tokens": output})
}

/// The replies of a run where every step passes, in plan order: S, B's Phases 1–4, J, T, then
/// the 12 calibration calls.
fn texts() -> Vec<String> {
    let param = |description: &str, value: Value, example: &str| {
        json!({"description": description, "value": value, "format_example": example,
               "valid_range": "a non-negative number"})
    };
    let function = |id: &str, d: &str, inputs: &[&str], outputs: &[&str], calls: &[&str]| json!({"id": id, "description": d, "inputs": inputs, "outputs": outputs, "calls": calls});
    let (m, f) = (live_lite::MORNING, live_lite::FRACTION);
    let mut t = vec![
        "She picks 24 * 0.5 = 12 in the afternoon, 36 in total. The answer is 36.".to_owned(),
        json!({"input": live_lite::QUERY, "expected_output": "36 apples"}).to_string(),
        json!({"operations": [{"id": "o1", "description": "add the morning and afternoon apples",
                               "inputs": [m, f], "reusable": false, "children": []}]})
        .to_string(),
        json!({"template": TEMPLATE,
               "parameters": [param(m, json!(24), "3"), param(f, json!(0.5), "0.5")]})
        .to_string(),
        json!({
            "functions": [
                function("total", live_lite::ROOT, &[m, f], &[live_lite::TOTAL],
                         &["multiply", "add"]),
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
    ];
    t.extend((0..12).map(|_| "{}".to_owned()));
    t
}

/// Every reply of [`texts`] ending `end_turn`, with `usage` of call `n` (1-based).
fn happy(usage: impl Fn(usize) -> Value) -> Vec<String> {
    (texts().iter().enumerate())
        .map(|(i, t)| reply(t, "end_turn", &usage(i + 1)))
        .collect()
}

/// An environment lookup over `pairs`.
fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let pairs: Vec<(String, String)> = (pairs.iter())
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
}

/// The base environment: the sentinel key and a $0.25 cap.
const BASE: [(&str, &str); 2] = [("ANTHROPIC_API_KEY", SENTINEL), ("ARC_BUDGET_USD", "0.25")];

/// A fake run: the roles and cap from the masked `pairs` (as `live_from_env` reads them), the
/// real guard on a temp ledger, the paid fake answering `replies`.
struct FakeRun {
    run: Run,
    fake: Arc<FakeTransport>,
    cap: MicroUsd,
    _dir: tempfile::TempDir,
}

async fn fake_run(pairs: &[(&str, &str)], replies: &[String]) -> FakeRun {
    let lookup = live_lite::lookup(env(pairs));
    let roles = RoleConfigs::resolve(&lookup).unwrap();
    let mut config = BudgetConfig::from_env(&lookup).unwrap();
    let dir = private_tempdir();
    config.ledger_path = dir.path().join("ledger.jsonl");
    // Stop latches are process-wide per run id: one per run.
    config.run_id = format!("live-lite-test-{}", dir.path().display());
    let cap = config.run_cap;
    let guard = BudgetGuard::for_tests(config).unwrap();
    let fake = Arc::new(FakeTransport::new());
    for r in replies {
        if r == IO_ERROR {
            fake.push_error(TransportError::Io("lost after sending".into()));
        } else {
            fake.push_raw(r.clone());
        }
    }
    let client = LlmClient::fake_paid(roles, Arc::clone(&fake), guard).with_call_log();
    let run = live_lite::run(Arc::new(client), cap).await;
    println!("{}", run.report);
    FakeRun {
        run,
        fake,
        cap,
        _dir: dir,
    }
}

fn outcome<'a>(run: &'a Run, role: Role, name: &str) -> &'a Outcome {
    let step = run.steps.iter().find(|s| s.role == role && s.name == name);
    &step
        .unwrap_or_else(|| panic!("no step {role} {name}"))
        .outcome
}

fn line<'a>(report: &'a str, prefix: &str) -> &'a str {
    (report.lines().find(|l| l.starts_with(prefix)))
        .unwrap_or_else(|| panic!("no line {prefix:?} in\n{report}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn passing_run_passes_every_step_and_the_plumbing() {
    let r = fake_run(&BASE, &happy(|_| usage(100, 20))).await;
    assert!(r.run.passed, "{}", r.run.report);
    assert_eq!(r.fake.calls(), 19);
    assert_eq!(r.run.log.len(), 19);
    let names: Vec<String> = r
        .run
        .steps
        .iter()
        .map(|s| format!("{} {}", s.role, s.name))
        .collect();
    let mut want = vec![
        "S solve",
        "B phase 1",
        "B phase 2",
        "B phase 3",
        "B phase 4",
    ];
    want.extend(["J verdict", "T extraction"]);
    let cal = ["phase 1", "phase 2", "phase 3", "phase 4", "J", "T"];
    let cal: Vec<String> = (cal.iter())
        .flat_map(|s| ["with", "without"].map(|w| format!("cal {s} {w}")))
        .collect();
    let roles = |s: &str| match s {
        "J" => "J",
        "T" => "T",
        _ => "B",
    };
    let mut want: Vec<String> = want.into_iter().map(str::to_owned).collect();
    for c in &cal {
        want.push(format!("{} {c}", roles(c.split(' ').nth(1).unwrap())));
    }
    assert_eq!(names, want);
    assert!(r.run.report.ends_with("result: PASS\n"), "{}", r.run.report);
    assert_eq!(line(&r.run.report, "plumbing:"), "plumbing: ok");
    assert!(!r.run.report.contains(SENTINEL));
}

/// A8, A10: exact lines from fake usage numbers; the calibration difference per schema.
#[tokio::test(flavor = "multi_thread")]
async fn report_lines_are_exact() {
    // Call n: input 1000 + n, output n; calibration "with" calls also read 20 and write 5 cached
    // tokens.
    let usage_of = |n: usize| {
        let n = n as u64;
        if n >= 8 && n.is_multiple_of(2) {
            json!({"input_tokens": 1000 + n, "output_tokens": n,
                   "cache_read_input_tokens": 20, "cache_creation_input_tokens": 5})
        } else {
            usage(1000 + n, n)
        }
    };
    let r = fake_run(&BASE, &happy(usage_of)).await;
    assert!(r.run.passed, "{}", r.run.report);
    let report = &r.run.report;
    let reqs = r.fake.requests();
    let prices = PriceTable::bundled().unwrap();
    let cost = |n: usize| {
        let u: Usage = serde_json::from_value(usage_of(n)).unwrap();
        prices.cost(&u, live_lite::MODEL).total()
    };
    let bytes = |n: usize| json_len(&reqs[n - 1]).unwrap();
    let reserved = |n: usize| prices.max_cost(&reqs[n - 1]).unwrap();
    assert_eq!(
        report.lines().next().unwrap(),
        "live-lite report (D62): model claude-haiku-5-5, cap $0.250000"
    );
    assert_eq!(
        line(report, "call 1 "),
        format!(
            "call 1 S solve a1 served=claude-haiku-5-5 in=1001 out=1 cache_read=0 \
             cache_write=0 bytes={} format=no stop=end_turn reserved={} cost={}",
            bytes(1),
            reserved(1),
            cost(1)
        )
    );
    let schema = |n: usize| {
        serde_json::to_string(
            &reqs[n - 1]
                .format()
                .map(|f| {
                    let v = serde_json::to_value(f).unwrap();
                    v["schema"].clone()
                })
                .unwrap(),
        )
        .unwrap()
        .len()
    };
    let excess = |n: usize, prompt: u64| i128::from(prompt) - i128::from(bytes(n));
    assert_eq!(
        line(report, "call 3 "),
        format!(
            "call 3 B phase 2 a1 served=claude-haiku-5-5 in=1003 out=3 cache_read=0 \
             cache_write=0 bytes={} format=yes schema_bytes={} excess={} stop=end_turn \
             reserved={} cost={}",
            bytes(3),
            schema(3),
            excess(3, 1003),
            reserved(3),
            cost(3)
        )
    );
    // Call 8 is phase 1's "with": prompt = 1008 + 20 + 5; call 9 its "without": 1009.
    assert_eq!(
        line(report, "calibration pair phase 1 "),
        format!(
            "calibration pair phase 1 schema_bytes={} with=1033 without=1009 diff=24",
            schema(8)
        )
    );
    assert_eq!(
        line(report, "calibration pair T "),
        format!(
            "calibration pair T schema_bytes={} with=1043 without=1019 diff=24",
            schema(18)
        )
    );
    // Totals: S is call 1 only.
    assert_eq!(
        line(report, "role S "),
        format!(
            "role S calls=1 reasks=0 in=1001 out=1 cache_read=0 cache_write=0 cost={}",
            cost(1)
        )
    );
    let total: MicroUsd = (1..=19).map(cost).sum();
    let inputs: u64 = (1..=19_u64).map(|n| 1000 + n).sum();
    assert_eq!(
        line(report, "total "),
        format!(
            "total calls=19 reasks=0 in={inputs} out=190 cache_read=120 cache_write=30 \
             cost={total}"
        )
    );
    // The D61 d quantity over every structured call (phases, J, T, the "with" calls).
    let structured = [2, 3, 4, 5, 6, 7, 8, 10, 12, 14, 16, 18];
    let prompt = |n: usize| 1000 + n as u64 + if n >= 8 { 25 } else { 0 };
    let (max_call, max) = (structured.iter())
        .map(|&n| (n, excess(n, prompt(n))))
        .max_by_key(|(_, e)| *e)
        .unwrap();
    assert_eq!(
        line(report, "calibration: "),
        format!(
            "calibration: structured_output_tokens=4096 max_excess={max} (call {max_call}) \
             over_n=none"
        )
    );
    assert!(line(report, "calibration note: ").contains("claude-opus-5-5"));
    assert_eq!(
        line(report, "outcome B phase 4: "),
        "outcome B phase 4: pass"
    );
    assert!(report.contains("guard:\nrun live-lite-test-"), "{report}");
    assert!(!report.contains(SENTINEL));
}

/// A7, A8: a re-ask (the default `max_format_retries`) is its own call line, numbered by attempt,
/// and counted in the totals; a step that passes after a re-ask passes.
#[tokio::test(flavor = "multi_thread")]
async fn reasks_are_listed_and_counted() {
    let mut replies = happy(|_| usage(100, 20));
    let short = reply(r#"{"values": [24]}"#, "end_turn", &usage(100, 20));
    replies.insert(6, short);
    let r = fake_run(&BASE, &replies).await;
    assert!(r.run.passed, "{}", r.run.report);
    let report = &r.run.report;
    assert!(line(report, "call 7 ").starts_with("call 7 T extraction a1 "));
    assert!(line(report, "call 8 ").starts_with("call 8 T extraction a2 "));
    assert!(line(report, "role T ").starts_with("role T calls=4 reasks=1 "));
    assert!(line(report, "total ").starts_with("total calls=20 reasks=1 "));
}

/// A10 1: a structured call whose excess is above N is flagged.
#[tokio::test(flavor = "multi_thread")]
async fn excess_above_n_is_flagged() {
    let r = fake_run(
        &BASE,
        &happy(|n| usage(if n == 7 { 90_000 } else { 10 }, 1)),
    )
    .await;
    let l = line(&r.run.report, "calibration: ");
    assert!(l.ends_with("(call 7) over_n=7"), "{l}");
}

/// A5 (a): replies that would cost more than the cap: the crossing call is never sent; spend
/// stays within the cap but for D48's one overshoot; the report is still printed.
#[tokio::test(flavor = "multi_thread")]
async fn cap_refuses_the_crossing_call() {
    let replies = happy(|_| usage(50_000, 64));
    let prices = PriceTable::bundled().unwrap();
    let pairs = [("ANTHROPIC_API_KEY", SENTINEL), ("ARC_BUDGET_USD", "0.03")];
    let would: MicroUsd = (replies.iter())
        .map(|r| {
            let v: Value = serde_json::from_str(r).unwrap();
            let u: Usage = serde_json::from_value(v["usage"].clone()).unwrap();
            prices.cost(&u, live_lite::MODEL).total()
        })
        .sum();
    let r = fake_run(&pairs, &replies).await;
    assert_eq!(r.cap, MicroUsd(30_000));
    assert!(would > r.cap, "the scripted replies would cost {would}");
    assert!(!r.run.passed);
    let refused: Vec<_> = (r.run.steps.iter())
        .filter(|s| matches!(s.outcome, Outcome::CapRefused(_)))
        .collect();
    assert!(!refused.is_empty(), "{}", r.run.report);
    // Every refused call was never sent: the fake saw exactly the reserved calls.
    let sent = r.run.log.iter().filter(|c| c.reservation.is_some()).count();
    assert_eq!(r.fake.calls(), sent);
    assert!(sent < 19);
    let settled: MicroUsd = r.run.log.iter().filter_map(|c| c.cost).sum();
    let overshoots: Vec<u64> = (r.run.log.iter())
        .filter_map(|c| Some(c.cost?.0.saturating_sub(c.reservation?.0)))
        .filter(|o| *o > 0)
        .collect();
    assert!(overshoots.len() <= 1, "{overshoots:?}");
    let overshoot = overshoots.first().copied().unwrap_or(0);
    assert!(settled.0 <= r.cap.0 + overshoot, "settled {settled}");
    assert!(
        r.run.report.contains("cost-cap or guard refusal"),
        "{}",
        r.run.report
    );
    assert!(r.run.report.contains("result: FAIL"), "{}", r.run.report);
}

/// Bytes assumed for one echoed thinking block (its signature): not host-enforced; a larger
/// one only raises that re-ask's own reservation, which the guard still checks.
const SIGNATURE_BYTES: usize = 4096;

/// A re-ask of `req` as the host builds it at its largest (A5 b): the reply echoed (a thinking
/// block and a text block of `cap` bytes, the run's `max_reply_bytes`) and the re-ask with a
/// problem list of `cap` bytes as sent (`summarize`'s bound, D57 c).
fn reask(req: &MessagesRequest, cap: usize) -> MessagesRequest {
    let mut r = req.clone();
    r.messages.push(Message {
        role: MessageRole::Assistant,
        content: vec![
            InputBlock::Thinking {
                thinking: Some(String::new()),
                signature: "s".repeat(SIGNATURE_BYTES),
            },
            InputBlock::Text {
                text: "x".repeat(cap),
                cache_control: None,
            },
        ],
    });
    let frame = json!({"problems": [""]}).to_string().len();
    let problem = "p".repeat(cap - frame);
    r.messages.push(Message::user(prompts::reask(&[problem])));
    r
}

/// The worst-case cost of `req` (A5 b): every prompt token billed (bytes, the injected format
/// prompt, each echoed thinking block at `max_tokens`), as 5-minute cache writes when the
/// request caches (B) and as input otherwise, and a reply at its full `max_tokens`, priced with
/// `PriceTable::cost` at the tier the prompt falls in.
fn worst_cost(prices: &PriceTable, req: &MessagesRequest) -> MicroUsd {
    let m = u64::from(req.max_tokens.get());
    let format = if req.format().is_some() {
        prices.structured_output_tokens()
    } else {
        0
    };
    let thinking = (req.messages.iter().flat_map(|m| &m.content))
        .filter(|b| matches!(b, InputBlock::Thinking { .. }))
        .count() as u64;
    let prompt = json_len(req).unwrap() + format + thinking * m;
    let cached = req.cache_control.is_some();
    let usage = Usage {
        tokens: TokenUsage {
            input_tokens: if cached { 0 } else { prompt },
            output_tokens: m,
            cache_creation_input_tokens: cached.then_some(prompt),
            cache_read_input_tokens: None,
        },
        cache_creation: cached.then_some(CacheCreation {
            ephemeral_5m_input_tokens: prompt,
            ephemeral_1h_input_tokens: 0,
        }),
        ..Usage::default()
    };
    prices.cost(&usage, live_lite::MODEL).total()
}

/// A5 (b): the worst-case spend and the largest single reservation of the run's actual
/// requests, printed for the manager to quote.
#[tokio::test(flavor = "multi_thread")]
async fn worst_case_fits_the_cap() {
    let r = fake_run(&BASE, &happy(|_| usage(100, 20))).await;
    assert!(r.run.passed, "{}", r.run.report);
    let prices = PriceTable::bundled().unwrap();
    let config = live_lite::builder_config(r.cap);
    let retries = config.max_format_retries;
    let reqs = r.fake.requests();
    let (mut spend, mut largest, mut calls) = (MicroUsd::ZERO, MicroUsd::ZERO, 0);
    let mut dearest = String::new();
    for step in &r.run.steps {
        for i in step.calls.clone() {
            let mut req = reqs[i].clone();
            let attempts = if step.kind == Kind::Structured {
                1 + retries
            } else {
                1
            };
            for attempt in 0..attempts {
                if attempt > 0 {
                    req = reask(&req, config.max_reply_bytes);
                }
                calls += 1;
                spend = spend + worst_cost(&prices, &req);
                let reservation = prices.max_cost(&req).unwrap();
                if reservation > largest {
                    largest = reservation;
                    dearest = format!("{} {} attempt {}", step.role, step.name, attempt + 1);
                }
            }
        }
    }
    println!(
        "A5 (b): worst-case spend {spend} over {calls} calls; largest single reservation \
         {largest} ({dearest}); sum {}; cap {}",
        spend + largest,
        live_lite::LIVE_LITE_CAP
    );
    assert_eq!(calls, 1 + 4 * 3 + 3 + 3 + 12);
    assert!(
        spend <= live_lite::LIVE_LITE_CAP,
        "worst-case spend {spend}"
    );
    assert!(
        spend + largest <= live_lite::LIVE_LITE_CAP,
        "worst-case spend {spend} + largest reservation {largest}"
    );
}

/// A7: a `max_tokens` stop is truncated, never a schema failure.
#[tokio::test(flavor = "multi_thread")]
async fn truncation_is_its_own_outcome() {
    let mut replies = happy(|_| usage(100, 20));
    let t = texts();
    replies[0] = reply(&t[0], "max_tokens", &usage(100, 2048));
    replies[1] = reply(&t[1][..10], "max_tokens", &usage(100, 4096));
    // Phases 2–4 are skipped: their replies are not consumed.
    replies.drain(2..5);
    let r = fake_run(&BASE, &replies).await;
    assert_eq!(outcome(&r.run, Role::Source, "solve"), &Outcome::Truncated);
    assert_eq!(
        outcome(&r.run, Role::Builder, "phase 1"),
        &Outcome::Truncated
    );
    assert_eq!(outcome(&r.run, Role::Builder, "phase 2"), &Outcome::Skipped);
    assert_eq!(outcome(&r.run, Role::Judge, "verdict"), &Outcome::Pass);
    assert!(!r.run.passed);
    assert!(
        r.run
            .report
            .contains("outcome B phase 1: truncated (max_tokens)")
    );
}

/// A7: B's Phase 2 fails its schema; J and T are still called, Phases 3–4 are skipped, and the
/// run fails naming B.
#[tokio::test(flavor = "multi_thread")]
async fn roles_are_independent() {
    let mut replies = happy(|_| usage(100, 20));
    replies[2] = reply(r#"{"operations": "none"}"#, "end_turn", &usage(100, 20));
    replies.drain(3..5);
    let r = fake_run(&BASE, &replies).await;
    assert!(matches!(
        outcome(&r.run, Role::Builder, "phase 2"),
        Outcome::Schema(_)
    ));
    for phase in ["phase 3", "phase 4"] {
        assert_eq!(outcome(&r.run, Role::Builder, phase), &Outcome::Skipped);
    }
    assert_eq!(outcome(&r.run, Role::Judge, "verdict"), &Outcome::Pass);
    assert_eq!(outcome(&r.run, Role::Target, "extraction"), &Outcome::Pass);
    let roles: Vec<Role> = r.run.log.iter().map(|c| c.role).collect();
    assert_eq!(
        roles[..5],
        [
            Role::Source,
            Role::Builder,
            Role::Builder,
            Role::Judge,
            Role::Target
        ]
    );
    assert!(!r.run.passed);
    let result = line(&r.run.report, "result: ");
    assert!(
        result.starts_with("result: FAIL (B phase 2: schema failure"),
        "{result}"
    );
    assert!(result.contains("B phase 3: skipped"), "{result}");
    assert_eq!(r.fake.calls(), 17);
}

/// In a script: the fake answers with an error that may have been billed (the reservation is
/// held open at its estimate, D18).
const IO_ERROR: &str = "<io error>";

/// A7 plumbing: a reservation left open fails the run and is named, even when every role's
/// outcome were otherwise readable.
#[tokio::test(flavor = "multi_thread")]
async fn open_reservation_fails_the_run() {
    let mut replies = happy(|_| usage(100, 20));
    replies[0] = IO_ERROR.to_owned();
    let r = fake_run(&BASE, &replies).await;
    assert!(!r.run.passed);
    assert!(matches!(
        outcome(&r.run, Role::Source, "solve"),
        Outcome::Transport(_)
    ));
    let plumbing = line(&r.run.report, "plumbing: ");
    assert_eq!(plumbing, "plumbing: role S: 1 reservations left open");
    assert_eq!(r.fake.calls(), 19, "the other roles still ran");
}

/// A7 plumbing: a 2xx reply without usage fails the run and is named (its outcome is a
/// transport or API error, not a refusal).
#[tokio::test(flavor = "multi_thread")]
async fn reply_without_usage_fails_the_run() {
    let mut replies = happy(|_| usage(100, 20));
    let mut body: Value = serde_json::from_str(&replies[0]).unwrap();
    body.as_object_mut().unwrap().remove("usage");
    replies[0] = body.to_string();
    let r = fake_run(&BASE, &replies).await;
    assert!(!r.run.passed);
    assert!(matches!(
        outcome(&r.run, Role::Source, "solve"),
        Outcome::Transport(_)
    ));
    let plumbing = line(&r.run.report, "plumbing: ");
    assert!(
        plumbing.starts_with("plumbing: call 1: a reply without usage"),
        "{plumbing}"
    );
}

/// A7 plumbing: the guard's call counts per role must equal the calls the report lists.
#[tokio::test(flavor = "multi_thread")]
async fn guard_counts_must_match_the_listed_calls() {
    let r = fake_run(&BASE, &happy(|_| usage(100, 20))).await;
    let stats = |role: Role, calls: u32| arc_llm::budget::RoleStats {
        role,
        calls,
        refusals: 0,
        open: 0,
        cost: MicroUsd::ZERO,
    };
    let report = arc_llm::RunReport {
        run_id: "r".into(),
        roles: [
            stats(Role::Source, 1),
            stats(Role::Builder, 12),
            stats(Role::Target, 3),
            stats(Role::Generator, 0),
            stats(Role::Judge, 3),
        ],
    };
    assert_eq!(
        live_lite::plumbing(&r.run.log, Ok(&Some(report.clone()))),
        Vec::<String>::new()
    );
    let problems = live_lite::plumbing(&r.run.log[1..], Ok(&Some(report)));
    assert_eq!(
        problems,
        ["role S: the guard counts 1 calls, the report lists 0"]
    );
    let free = live_lite::plumbing(&r.run.log, Ok(&None));
    assert_eq!(free, ["no guard report: not a paid client"]);
}

/// A7 plumbing: a reply charged above its reservation fails the run and is named.
#[tokio::test(flavor = "multi_thread")]
async fn charge_above_reservation_fails_the_run() {
    let mut replies = happy(|_| usage(100, 20));
    replies[0] = reply(&texts()[0], "end_turn", &usage(100, 10_000_000));
    let r = fake_run(&BASE, &replies).await;
    assert!(!r.run.passed);
    let plumbing = line(&r.run.report, "plumbing: ");
    assert!(plumbing.contains("call 1 (S): charged $"), "{plumbing}");
    assert!(plumbing.contains("above its reservation"), "{plumbing}");
    // The overshoot latched the run: nothing else was sent (D48).
    assert_eq!(r.fake.calls(), 1);
}

/// A4: the cap is `min(ARC_BUDGET_USD, $0.25)`; the build budget uses it too.
#[test]
fn cap_is_clamped() {
    let cap = |v: &str| {
        let l = live_lite::lookup(env(&[("ARC_BUDGET_USD", v)]));
        BudgetConfig::from_env(&l).map(|c| c.run_cap)
    };
    assert_eq!(cap("5").unwrap(), MicroUsd(250_000));
    assert_eq!(cap("0.25").unwrap(), MicroUsd(250_000));
    assert_eq!(cap("0.250001").unwrap(), MicroUsd(250_000));
    assert_eq!(cap("0.10").unwrap(), MicroUsd(100_000));
    assert_eq!(cap(" 0.1 ").unwrap(), MicroUsd(100_000));
    assert_eq!(cap("18446744073709551616").unwrap(), MicroUsd(250_000));
    assert!(matches!(cap("1e9"), Err(BudgetError::InvalidEnv { .. })));
    assert!(matches!(cap("-1"), Err(BudgetError::InvalidEnv { .. })));
    let unset = BudgetConfig::from_env(live_lite::lookup(env(&[])));
    assert!(matches!(unset, Err(BudgetError::NoRunCap)));
    let monthly = live_lite::lookup(env(&[("ARC_MONTHLY_BUDGET_USD", "3")]));
    assert_eq!(monthly("ARC_MONTHLY_BUDGET_USD").as_deref(), Some("3"));
    let b = live_lite::builder_config(MicroUsd(100_000));
    assert_eq!(b.max_build_cost, MicroUsd(100_000));
}

/// Every override, record and base-URL variable, set to something else (A6).
fn hostile() -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for role in Role::ALL {
        v.push((role.env_name("MODEL"), "claude-opus-5-5".into()));
        v.push((role.env_name("EFFORT"), "max".into()));
        v.push((role.env_name("MAX_TOKENS"), "9999".into()));
        v.push((role.env_name("FALLBACKS"), "claude-opus-5-5".into()));
    }
    for (k, val) in [
        ("ARC_RECORD", "1"),
        ("ARC_FIXTURES_DIR", "/nonexistent/live-lite-fixtures"),
        ("ANTHROPIC_BASE_URL", "http://127.0.0.1:9"),
        ("ARC_RUN_ID", "hostile-run"),
        ("ARC_PRICES_PATH", "/nonexistent/prices.toml"),
        ("ARC_HTTP_TIMEOUT_SECS", "7"),
        ("ARC_BUDGET_USD", "5"),
        ("ANTHROPIC_API_KEY", SENTINEL),
    ] {
        v.push((k.into(), val.into()));
    }
    v
}

/// A6: under a hostile environment every request is Haiku, with the pinned `max_tokens` and
/// effort and no fallbacks; recording, the base URL and the run id are masked; the timeout
/// passes through.
#[tokio::test(flavor = "multi_thread")]
async fn haiku_only_whatever_the_environment() {
    let h = hostile();
    let pairs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let r = fake_run(&pairs, &happy(|_| usage(100, 20))).await;
    assert!(r.run.passed, "{}", r.run.report);
    assert_eq!(r.cap, MicroUsd(250_000));
    let reqs = r.fake.requests();
    assert_eq!(reqs.len(), 19);
    for step in &r.run.steps {
        for i in step.calls.clone() {
            let req = &reqs[i];
            let want = match step.kind {
                Kind::Calibration => live_lite::CALIBRATION_MAX_TOKENS,
                _ => live_lite::max_tokens(step.role),
            };
            assert_eq!(req.model, "claude-haiku-5-5", "{}", step.name);
            assert_eq!(req.max_tokens.get(), want, "{} {}", step.role, step.name);
            assert_eq!(req.fallbacks, None, "{}", step.name);
            let effort = req.output_config.as_ref().map(|c| c.effort);
            assert_eq!(effort, Some(Effort::Low), "{}", step.name);
        }
    }
    let wanted = [
        (Role::Source, 2048),
        (Role::Builder, 4096),
        (Role::Judge, 1024),
    ];
    for (role, n) in wanted.into_iter().chain([(Role::Target, 1024)]) {
        assert_eq!(live_lite::max_tokens(role), n);
    }
    let l = live_lite::lookup(env(&pairs));
    for masked in [
        "ARC_RECORD",
        "ARC_FIXTURES_DIR",
        "ANTHROPIC_BASE_URL",
        "ARC_RUN_ID",
    ] {
        assert_eq!(l(masked), None, "{masked}");
    }
    assert_eq!(l("ARC_PRICES_PATH"), None);
    assert_eq!(l("ARC_HTTP_TIMEOUT_SECS").as_deref(), Some("7"));
    assert!(!r.run.report.contains(SENTINEL));
}

/// A6, A3: the live client builds from the masked hostile environment without reading the
/// record flag, the fixture directory, the base URL or the role overrides (each set to a value
/// that would be refused), and holds the key nowhere it prints. Nothing is sent.
#[test]
fn live_client_ignores_record_base_url_and_overrides() {
    let dir = private_tempdir();
    let fixtures = dir.path().join("fixtures");
    let mut h = hostile();
    for (k, v) in &mut h {
        match k.as_str() {
            "ARC_RECORD" => *v = "bogus".into(),
            "ANTHROPIC_BASE_URL" => *v = "not a url".into(),
            "ARC_FIXTURES_DIR" => *v = fixtures.display().to_string(),
            k if k.starts_with("ARC_MAX_TOKENS_") || k.starts_with("ARC_EFFORT_") => {
                *v = "garbage".into();
            }
            _ => {}
        }
    }
    h.push(("ARC_LIVE".into(), "1".into()));
    let pairs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let raw = env(&pairs);
    // Unmasked, the same environment is refused.
    assert!(LlmClient::live_from_env(&raw).is_err());
    let client = LlmClient::live_from_env(live_lite::lookup(raw)).unwrap();
    for role in Role::ALL {
        let c = client.roles().get(role);
        assert_eq!(c.model, "claude-haiku-5-5");
        assert_eq!(c.max_tokens.get(), live_lite::max_tokens(role));
        assert_eq!(c.fallbacks, Vec::<String>::new());
    }
    assert!(!fixtures.exists(), "no recorder was built");
    assert!(!format!("{client:?}").contains(SENTINEL));
}

/// A2, A3: without `ARC_LIVE=1`, the key or the budget variable, the live client is refused
/// before it exists (so no call can be made), and no error carries the key.
#[test]
fn live_setup_refuses_without_opt_in_key_or_budget() {
    let full = [
        ("ARC_LIVE", "1"),
        ("ANTHROPIC_API_KEY", SENTINEL),
        ("ARC_BUDGET_USD", "0.25"),
    ];
    let without = |skip: &str| -> Vec<(&str, &str)> {
        full.iter().copied().filter(|(k, _)| *k != skip).collect()
    };
    let refused = |pairs: &[(&str, &str)]| {
        LlmClient::live_from_env(live_lite::lookup(env(pairs))).unwrap_err()
    };
    let e = refused(&without("ARC_LIVE"));
    assert!(matches!(e, LlmError::Setup(SetupError::NotLive)), "{e:?}");
    let e2 = refused(&[("ARC_LIVE", "0"), full[1], full[2]]);
    assert!(matches!(e2, LlmError::Setup(SetupError::NotLive)), "{e2:?}");
    let e3 = refused(&without("ANTHROPIC_API_KEY"));
    assert!(
        matches!(e3, LlmError::Setup(SetupError::MissingKey)),
        "{e3:?}"
    );
    let e4 = refused(&without("ARC_BUDGET_USD"));
    assert!(
        matches!(e4, LlmError::Budget(BudgetError::NoRunCap)),
        "{e4:?}"
    );
    for e in [e, e2, e3, e4] {
        assert!(!format!("{e} {e:?}").contains(SENTINEL));
    }
}

/// A3: a failing run's report and its errors carry no key.
#[tokio::test(flavor = "multi_thread")]
async fn failing_run_report_lacks_the_key() {
    let pairs = [
        ("ANTHROPIC_API_KEY", SENTINEL),
        ("ARC_BUDGET_USD", "0.000001"),
    ];
    let r = fake_run(&pairs, &happy(|_| usage(100, 20))).await;
    assert!(!r.run.passed);
    assert_eq!(r.fake.calls(), 0);
    assert!(!r.run.report.contains(SENTINEL));
    assert!(r.run.report.contains("result: FAIL"));
}
