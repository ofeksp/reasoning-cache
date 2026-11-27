//! The `live-lite` run (D62, slice M5/04) on paid fakes: the real guard over a
//! [`FakeTransport`] (`LlmClient::fake_paid`) and a temp ledger, no network. These are the proofs
//! of A2–A10; `e2e_live_lite` runs the same driver ([`live_lite::run`]) against the real API.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

mod live_lite;

use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;

use arc_build::{BuildBudget, Builder, Phase};
use arc_llm::wire::SystemBlock;
use arc_llm::wire::{
    CacheCreation, Effort, InputBlock, Message, MessagesRequest, TokenUsage, Usage,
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
    // D67 a: each parameter's contract, the answer's and the conditions.
    let param = |description: &str, value: Value, example: &str| {
        let kind = if value.is_i64() { "integer" } else { "number" };
        json!({"description": description, "value": value, "format_example": example,
               "valid_range": "a non-negative number",
               "kind": kind, "shape": "scalar", "min": 0, "max": null})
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
               "parameters": [param(m, json!(24), "3"), param(f, json!(0.5), "0.5")],
               "answer": {"kind": "integer", "shape": "scalar", "min": 0, "max": null},
               "conditions": [{"name": "integral_product", "first": 1, "second": 2}],
               "other_conditions": false})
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
    fake_run_with(pairs, replies, None).await
}

/// [`fake_run`], with `run_cap` (when set) passed to [`live_lite::run`] in place of the guard's
/// cap, to tell the D43 build budget from the guard.
async fn fake_run_with(
    pairs: &[(&str, &str)],
    replies: &[String],
    run_cap: Option<MicroUsd>,
) -> FakeRun {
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
    let run = live_lite::run(Arc::new(client), run_cap.unwrap_or(cap)).await;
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
            "call 1 S solve served=claude-haiku-5-5 in=1001 out=1 cache_read=0 \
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
            "call 3 B phase 2 served=claude-haiku-5-5 in=1003 out=3 cache_read=0 \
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
            "role S calls=1 reserved=1 refused=0 in=1001 out=1 cache_read=0 cache_write=0 \
             cost={}",
            cost(1)
        )
    );
    let total: MicroUsd = (1..=19).map(cost).sum();
    let inputs: u64 = (1..=19_u64).map(|n| 1000 + n).sum();
    assert_eq!(
        line(report, "total "),
        format!(
            "total calls=19 reserved=19 refused=0 in={inputs} out=190 cache_read=120 \
             cache_write=30 \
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

/// A7 as amended: no re-asks; a reply a host validator refuses is `Invalid` after one attempt,
/// with the note that a build would re-ask, and every other step still runs.
#[tokio::test(flavor = "multi_thread")]
async fn invalid_reply_is_not_reasked() {
    let mut replies = happy(|_| usage(100, 20));
    replies[6] = reply(r#"{"values": [24]}"#, "end_turn", &usage(100, 20));
    let r = fake_run(&BASE, &replies).await;
    assert!(!r.run.passed);
    let t = outcome(&r.run, Role::Target, "extraction");
    assert!(
        matches!(t, Outcome::Invalid { attempts: 1, first } if first.starts_with("there are 1 values")),
        "{t:?}"
    );
    assert!(
        r.run
            .report
            .contains("invalid after 1 attempt(s), a build would re-ask")
    );
    let step = r.run.steps.iter().find(|s| s.name == "extraction").unwrap();
    assert_eq!(step.calls.len(), 1);
    assert_eq!(r.fake.calls(), 19);
    assert_eq!(live_lite::builder_config(r.cap).max_format_retries, 0);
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
    // Tests m6: the reserved calls reconcile with the guard on the refusal path too.
    assert!(
        !r.run
            .plumbing
            .iter()
            .any(|p| p.contains("the guard counts")),
        "{:?}",
        r.run.plumbing
    );
    assert!(
        r.run.report.contains("would be exceeded"),
        "{}",
        r.run.report
    );
    assert!(r.run.report.contains("result: FAIL"), "{}", r.run.report);
}

/// Earlier artifacts a B phase carries in its data section (Phase 2: isolation; 3: and the
/// decomposition; 4: and the parameters). Each is a reply the host accepted, so at most
/// `max_reply_bytes` as B wrote it.
fn carried_artifacts(name: &str) -> usize {
    match name {
        "phase 2" => 1,
        "phase 3" => 2,
        "phase 4" => 3,
        _ => 0,
    }
}

/// The most one byte of a reply grows when the host sends it again: a `<` becomes the six-byte
/// JSON escape (`prompts::escape`), and so does a control character.
const SENT_EXPANSION: usize = 6;

/// `req` with `pad` more bytes in its first message: an earlier artifact at its largest.
fn padded(req: &MessagesRequest, pad: usize) -> MessagesRequest {
    let mut r = req.clone();
    if pad > 0 {
        r.messages[0].content.push(InputBlock::Text {
            text: "x".repeat(pad),
            cache_control: None,
        });
    }
    r
}

/// The worst-case cost of `req` (A5 b): every prompt token billed (bytes and the injected
/// format prompt; no thinking is ever echoed, as nothing is re-asked), as 5-minute cache writes
/// when the request has any cache breakpoint (B's Phase 5) and as input otherwise, and a reply
/// at its full `max_tokens`, priced with `PriceTable::cost` at the tier the prompt falls in,
/// with the US-only inference multiplier `server_default_bound` covers (Codex M2).
fn worst_cost(prices: &PriceTable, req: &MessagesRequest) -> MicroUsd {
    let m = u64::from(req.max_tokens.get());
    let format = if req.format().is_some() {
        prices.structured_output_tokens()
    } else {
        0
    };
    let prompt = json_len(req).unwrap() + format;
    // Any breakpoint (B's Phase 5 system prompt, D70 c) bills the whole prompt as a write here.
    let cached = req.cache_control.is_some()
        || (req.system.iter().flatten()).any(|b| b.cache_control.is_some());
    let mut extra = serde_json::Map::new();
    extra.insert("inference_geo".into(), json!("us"));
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
        extra,
        ..Usage::default()
    };
    let cost = prices.cost(&usage, live_lite::MODEL);
    assert_eq!(cost.nonstandard(), ["inference_geo=us"]);
    cost.total()
}

/// Codex M2: the worst case prices the US-only inference default (1.1x).
#[test]
fn worst_cost_covers_us_inference_default() {
    let req = arc_llm::RoleConfig::default_for(Role::Target)
        .request(vec![], vec![Message::user("q".repeat(5000))])
        .unwrap();
    let prices = PriceTable::bundled().unwrap();
    let plain = Usage {
        tokens: TokenUsage {
            input_tokens: json_len(&req).unwrap(),
            output_tokens: u64::from(req.max_tokens.get()),
            cache_creation_input_tokens: None,
            cache_read_input_tokens: None,
        },
        ..Usage::default()
    };
    let base = prices.cost(&plain, live_lite::MODEL).total();
    let worst = worst_cost(&prices, &req);
    assert!(worst.0 * 10 >= base.0 * 11, "{worst} vs {base}");
}

/// A5 (b)'s two figures over the run's actual requests `reqs` (by step), B's carried
/// artifacts at `reply_bytes` each as written, sent at their largest (`SENT_EXPANSION`):
/// (worst-case spend, largest single reservation, the dearest step, calls).
fn worst_case(
    steps: &[live_lite::Step],
    reqs: &[MessagesRequest],
    reply_bytes: usize,
) -> (MicroUsd, MicroUsd, String, usize) {
    let prices = PriceTable::bundled().unwrap();
    let (mut spend, mut largest, mut calls) = (MicroUsd::ZERO, MicroUsd::ZERO, 0);
    let mut dearest = String::new();
    for step in steps {
        for i in step.calls.clone() {
            let pad = carried_artifacts(&step.name) * reply_bytes * SENT_EXPANSION;
            let req = padded(&reqs[i], pad);
            calls += 1;
            spend = spend + worst_cost(&prices, &req);
            let reservation = prices.max_cost(&req).unwrap();
            if reservation > largest {
                largest = reservation;
                dearest = format!("{} {}", step.role, step.name);
            }
        }
    }
    (spend, largest, dearest, calls)
}

/// A5 (b): the worst-case spend and the largest single reservation of the run's actual
/// requests, printed for the manager to quote. With no re-asks (A7 as amended) every call of
/// the plan is one request, and B's carried artifacts are padded to the reply cap at their
/// largest as sent (every byte a six-byte escape), so this is a bound on the plan. It also
/// shows the reply cap's margin: at 8 KiB the condition fails (6 KiB did too while B's Phases
/// 1-4 were billed as cache writes, before D70 c).
#[tokio::test(flavor = "multi_thread")]
async fn worst_case_fits_the_cap() {
    let r = fake_run(&BASE, &happy(|_| usage(100, 20))).await;
    assert!(r.run.passed, "{}", r.run.report);
    let config = live_lite::builder_config(r.cap);
    assert_eq!(config.max_format_retries, 0);
    let reqs = r.fake.requests();
    let (spend, largest, dearest, calls) = worst_case(&r.run.steps, &reqs, config.max_reply_bytes);
    println!(
        "A5 (b): worst-case spend {spend} over {calls} calls; largest single reservation \
         {largest} ({dearest}); sum {}; cap {}",
        spend + largest,
        live_lite::LIVE_LITE_CAP
    );
    assert_eq!(calls, 1 + 4 + 1 + 1 + 12);
    assert!(
        spend <= live_lite::LIVE_LITE_CAP,
        "worst-case spend {spend}"
    );
    assert!(
        spend + largest <= live_lite::LIVE_LITE_CAP,
        "worst-case spend {spend} + largest reservation {largest}"
    );
    let (spend8, largest8, _, _) = worst_case(&r.run.steps, &reqs, 8 * 1024);
    assert!(
        spend8 + largest8 > live_lite::LIVE_LITE_CAP,
        "an 8 KiB cap would fit too: {spend8} + {largest8}"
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
    // M5/06 round 1 (Codex B4): too large to count is refused (the guard's rule), not clamped.
    assert!(matches!(
        cap("18446744073709551616"),
        Err(BudgetError::InvalidEnv { .. })
    ));
    assert_eq!(cap("18446744073709").unwrap(), MicroUsd(250_000));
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
                Kind::Calibration => 256,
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
    for masked in ["ARC_RECORD", "ARC_FIXTURES_DIR", "ANTHROPIC_BASE_URL"] {
        assert_eq!(l(masked), None, "{masked}");
    }
    // D64: the run id is the marked live-lite id, never the caller's `ARC_RUN_ID`.
    assert_eq!(l("ARC_RUN_ID"), Some(arc_llm::budget::live_lite_run_id()));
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
    // Codex B7: attempted, reserved and refused calls are shown apart, and the reserved ones
    // reconcile with the guard (which admitted none). B's phases and J and T were refused by the
    // build budget before reaching the client; S and the calibration calls by the guard.
    let report = &r.run.report;
    assert!(line(report, "role S ").starts_with("role S calls=1 reserved=0 refused=1 "));
    assert!(line(report, "role B ").starts_with("role B calls=8 reserved=0 refused=8 "));
    assert!(line(report, "total ").starts_with("total calls=13 reserved=0 refused=13 "));
    assert_eq!(line(report, "plumbing: "), "plumbing: ok");
}

/// Tests M1: the live client e2e builds goes through the clamp and the masking.
#[test]
fn live_client_is_clamped_and_masked() {
    let mut h = hostile();
    h.push(("ARC_LIVE".into(), "1".into()));
    let pairs: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (client, cap) = live_lite::live_client(env(&pairs)).unwrap();
    assert_eq!(cap, MicroUsd(250_000));
    for role in Role::ALL {
        assert_eq!(client.roles().get(role).model, "claude-haiku-5-5");
        assert_eq!(
            client.roles().get(role).max_tokens.get(),
            live_lite::max_tokens(role)
        );
    }
    assert!(!format!("{client:?}").contains(SENTINEL));
}

/// D64 (A3): the live client's guard writes under the marked live-lite run id, fixed per
/// process, whatever `ARC_RUN_ID` the caller set (set or unset).
#[test]
fn live_client_run_id_is_marked_and_ignores_arc_run_id() {
    let mut ids = Vec::new();
    for run_id in [Some("hostile-run"), Some("live-lite-chosen"), None] {
        let mut pairs = vec![
            ("ARC_LIVE", "1"),
            ("ANTHROPIC_API_KEY", SENTINEL),
            ("ARC_BUDGET_USD", "0.25"),
        ];
        pairs.extend(run_id.map(|v| ("ARC_RUN_ID", v)));
        // What `live_from_env` builds its guard from (`BudgetGuard::from_env` on the masked
        // lookup).
        let masked = live_lite::lookup(env(&pairs));
        ids.push(BudgetConfig::from_env(&masked).unwrap().run_id);
        ids.push(
            BudgetGuard::from_env(&masked)
                .unwrap()
                .config()
                .run_id
                .clone(),
        );
    }
    let want = arc_llm::budget::live_lite_run_id();
    // The literal D64 records.
    assert!(want.starts_with("live-lite-"), "{want}");
    assert!(
        want.ends_with(&format!("-{}", std::process::id())),
        "{want}"
    );
    assert!(ids.iter().all(|id| *id == want), "{ids:?}");
}

/// Codex B4: a key misplaced into a setup variable is named, never printed.
#[test]
fn setup_errors_name_variables_not_values() {
    for var in [
        "ARC_BUDGET_USD",
        "ARC_MONTHLY_BUDGET_USD",
        "ARC_HTTP_TIMEOUT_SECS",
        "ARC_LEDGER_LOCK_TIMEOUT_SECS",
        "ARC_LIVE",
    ] {
        let mut pairs = vec![
            ("ARC_LIVE", "1"),
            ("ANTHROPIC_API_KEY", SENTINEL),
            ("ARC_BUDGET_USD", "0.25"),
        ];
        pairs.retain(|(k, _)| *k != var);
        pairs.push((var, SENTINEL));
        let e = live_lite::live_client(env(&pairs)).unwrap_err();
        assert!(e.contains(var), "{e}");
        assert!(!e.contains(SENTINEL), "{e}");
    }
}

/// Tests M2: plumbing alone fails the run (a free client has no guard report).
#[tokio::test(flavor = "multi_thread")]
async fn plumbing_alone_fails_the_run() {
    let roles = RoleConfigs::resolve(live_lite::lookup(env(&BASE))).unwrap();
    let fake = Arc::new(FakeTransport::new());
    for r in happy(|_| usage(100, 20)) {
        fake.push_raw(r);
    }
    let client = LlmClient::fake(roles, Arc::clone(&fake)).with_call_log();
    let run = live_lite::run(Arc::new(client), MicroUsd(250_000)).await;
    assert!(
        run.steps.iter().all(|s| s.outcome == Outcome::Pass),
        "{}",
        run.report
    );
    assert!(!run.passed);
    assert!(
        run.report.ends_with("result: FAIL (plumbing)\n"),
        "{}",
        run.report
    );
}

/// Tests m1: the D43 build budget is the cap `run` is given, not the constant.
#[tokio::test(flavor = "multi_thread")]
async fn build_budget_is_the_run_cap() {
    let r = fake_run_with(&BASE, &happy(|_| usage(100, 20)), Some(MicroUsd(15_000))).await;
    let o = outcome(&r.run, Role::Builder, "phase 1");
    assert!(
        matches!(o, Outcome::CapRefused(e) if e.contains("build cost cap")),
        "{o:?}"
    );
}

/// Tests m2, spec m1: the 4 KiB reply cap reaches the run's builder, and the outcome keeps the
/// length and the cap.
#[tokio::test(flavor = "multi_thread")]
async fn reply_cap_reaches_the_builder() {
    let mut replies = happy(|_| usage(100, 20));
    let critique = "c".repeat(5 * 1024);
    let verdict = json!({"pass": false, "critiques": [critique]}).to_string();
    replies[5] = reply(&verdict, "end_turn", &usage(100, 20));
    let r = fake_run(&BASE, &replies).await;
    let o = outcome(&r.run, Role::Judge, "verdict");
    assert_eq!(
        o,
        &Outcome::TooLarge {
            len: verdict.len(),
            cap: 4096
        }
    );
    assert!(
        r.run
            .report
            .contains(&format!("reply too large ({} > 4096 bytes)", verdict.len()))
    );
}

/// Tests m4: S passes only on `end_turn` with non-empty text.
#[tokio::test(flavor = "multi_thread")]
async fn solve_needs_end_turn_and_text() {
    for (text, stop) in [("   ", "end_turn"), ("The answer is 36.", "stop_sequence")] {
        let mut replies = happy(|_| usage(100, 20));
        replies[0] = reply(text, stop, &usage(100, 20));
        let r = fake_run(&BASE, &replies).await;
        let o = outcome(&r.run, Role::Source, "solve");
        assert!(matches!(o, Outcome::Other(_)), "{stop}: {o:?}");
        assert!(!r.run.passed);
    }
}

/// Tests m5: a refusal is its own outcome.
#[tokio::test(flavor = "multi_thread")]
async fn refusal_is_its_own_outcome() {
    let mut replies = happy(|_| usage(100, 20));
    replies[5] = reply("no", "refusal", &usage(100, 1));
    let r = fake_run(&BASE, &replies).await;
    assert_eq!(outcome(&r.run, Role::Judge, "verdict"), &Outcome::Refused);
}

/// Codex B6, round-2 amendment: a truncated calibration call is reported as truncated, but it
/// does not fail the run (calibration reads only usage, which it still has).
#[tokio::test(flavor = "multi_thread")]
async fn truncated_calibration_is_reported_but_passes() {
    let mut replies = happy(|_| usage(100, 20));
    replies[9] = reply("{", "max_tokens", &usage(100, 256));
    let r = fake_run(&BASE, &replies).await;
    assert_eq!(
        outcome(&r.run, Role::Builder, "cal phase 2 with"),
        &Outcome::Truncated
    );
    assert!(
        r.run
            .report
            .contains("outcome B cal phase 2 with: truncated (max_tokens)")
    );
    assert!(r.run.passed, "{}", r.run.report);
    assert!(r.run.report.ends_with("result: PASS\n"));
    assert_eq!(live_lite::CALIBRATION_MAX_TOKENS, 256);
}

/// Codex M6, rust m2: a setup failure (a zero cap) reports every planned step, with no call.
#[tokio::test(flavor = "multi_thread")]
async fn zero_cap_reports_every_planned_step() {
    let pairs = [("ANTHROPIC_API_KEY", SENTINEL), ("ARC_BUDGET_USD", "0")];
    let r = fake_run(&pairs, &happy(|_| usage(100, 20))).await;
    assert_eq!(r.fake.calls(), 0);
    assert_eq!(r.run.steps.len(), 19);
    let outcomes = r
        .run
        .report
        .lines()
        .filter(|l| l.starts_with("outcome "))
        .count();
    assert_eq!(outcomes, 19);
    let names: Vec<String> = (r.run.steps.iter())
        .map(|s| format!("{} {}", s.role, s.name))
        .collect();
    let passing = fake_run(&BASE, &happy(|_| usage(100, 20))).await;
    let want: Vec<String> = (passing.run.steps.iter())
        .map(|s| format!("{} {}", s.role, s.name))
        .collect();
    assert_eq!(names, want, "every planned step, by role and name");
    for s in &r.run.steps[1..] {
        assert!(
            matches!(&s.outcome, Outcome::Other(e) if e.starts_with("setup: ")),
            "{} {}: {:?}",
            s.role,
            s.name,
            s.outcome
        );
    }
    assert!(!r.run.passed);
}

/// Codex M5: extreme usage values cannot stop the report.
#[tokio::test(flavor = "multi_thread")]
async fn extreme_usage_still_prints_the_report() {
    let mut replies = happy(|_| usage(100, 20));
    replies[1] = reply(&texts()[1], "end_turn", &usage(u64::MAX, u64::MAX));
    let r = fake_run(&BASE, &replies).await;
    assert!(!r.run.passed);
    assert!(r.run.report.contains("result: FAIL"), "{}", r.run.report);
    let total = line(&r.run.report, "total ");
    assert!(
        total.contains(&format!("in={}", u128::from(u64::MAX) + 100)),
        "{total}"
    );
}

/// Codex B3: an API stop reason is never printed (a known name or `other`).
#[tokio::test(flavor = "multi_thread")]
async fn unknown_stop_reason_is_not_printed() {
    let mut replies = happy(|_| usage(100, 20));
    replies[0] = reply(&texts()[0], &format!("odd-{SENTINEL}"), &usage(100, 20));
    let r = fake_run(&BASE, &replies).await;
    assert!(!r.run.report.contains(SENTINEL), "{}", r.run.report);
    assert!(line(&r.run.report, "call 1 ").contains(" stop=other "));
    assert!(line(&r.run.report, "outcome S solve: ").contains("stop reason other"));
}

/// Codex M7: a call log that overflowed fails the run (the report could not list every call).
#[tokio::test(flavor = "multi_thread")]
async fn full_call_log_fails_the_run() {
    let pairs = [
        ("ANTHROPIC_API_KEY", SENTINEL),
        ("ARC_BUDGET_USD", "0.000001"),
    ];
    let lookup = live_lite::lookup(env(&pairs));
    let roles = RoleConfigs::resolve(&lookup).unwrap();
    let mut config = BudgetConfig::from_env(&lookup).unwrap();
    let dir = private_tempdir();
    config.ledger_path = dir.path().join("ledger.jsonl");
    config.run_id = format!("live-lite-test-{}", dir.path().display());
    let cap = config.run_cap;
    let guard = BudgetGuard::for_tests(config).unwrap();
    let fake = Arc::new(FakeTransport::new());
    let client = LlmClient::fake_paid(roles, Arc::clone(&fake), guard).with_call_log();
    let req = client
        .roles()
        .get(Role::Source)
        .request(vec![], vec![Message::user("q")])
        .unwrap();
    for _ in 0..arc_llm::call_log::CALL_LOG_CAP {
        client
            .complete(Role::Source, req.clone())
            .await
            .unwrap_err();
    }
    let run = live_lite::run(Arc::new(client), cap).await;
    assert!(!run.passed);
    assert!(
        run.plumbing
            .iter()
            .any(|p| p.ends_with("calls were not logged (log full)")),
        "{:?}",
        run.plumbing
    );
    assert_eq!(fake.calls(), 0);
}

/// Reviewer-tests r2 m2: the live client turns its call log on (a structured request to a model
/// without structured outputs is refused before the guard, D61 c, and still logged; no network).
#[tokio::test(flavor = "multi_thread")]
async fn live_client_logs_its_calls() {
    let pairs = [
        (concat!("ARC_", "LIVE"), "1"),
        ("ANTHROPIC_API_KEY", SENTINEL),
        ("ARC_BUDGET_USD", "0.25"),
    ];
    let (client, cap) = live_lite::live_client(env(&pairs)).unwrap();
    let client = Arc::new(client);
    let cfg = live_lite::builder_config(cap);
    let budget = Arc::new(BuildBudget::new(&cfg).unwrap());
    let b = Builder::new(Arc::clone(&client), cfg, budget).unwrap();
    let schema = b.reply_schema(Phase::Isolation).unwrap();
    let role = client.roles().get(Role::Builder).clone();
    let msgs = vec![Message::user("u")];
    let mut req = role
        .structured_request(vec![SystemBlock::text("s")], msgs, schema)
        .unwrap();
    req.model = "claude-2.1".to_owned();
    assert!(client.complete(Role::Builder, req).await.is_err());
    assert_eq!(
        client.call_log().len(),
        1,
        "live_client must turn the call log on"
    );
}

/// Reviewer-tests r2 m3: T refused by the build budget is a cost-cap refusal.
#[tokio::test(flavor = "multi_thread")]
async fn t_build_budget_refusal_is_cap_refused() {
    let lookup = live_lite::lookup(env(&[("ARC_BUDGET_USD", "0.25")]));
    let roles = RoleConfigs::resolve(&lookup).unwrap();
    let fake = Arc::new(FakeTransport::new());
    let client = LlmClient::fake(roles, Arc::clone(&fake)).with_call_log();
    let run = live_lite::run(Arc::new(client), MicroUsd(1)).await;
    let t = outcome(&run, Role::Target, "extraction");
    assert!(
        matches!(t, Outcome::CapRefused(e) if e.contains("cost cap")),
        "{}",
        run.report
    );
}
