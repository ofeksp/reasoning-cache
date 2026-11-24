use super::*;
use crate::RoleConfig;
use crate::test_util::{Fixed, kinds, lines};
use crate::wire::Message;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::sync::Barrier;
use std::thread;
use std::time::Duration;

const OPUS: &str = "claude-opus-5-5";
const HAIKU: &str = "claude-haiku-5-5";
const NOV: &str = "2026-11-20T12:00:00Z";

fn ts(s: &str) -> Timestamp {
    s.parse().unwrap()
}

fn config(path: &Path, run_id: &str, run_cap: u64, monthly_cap: u64) -> BudgetConfig {
    BudgetConfig {
        run_cap: MicroUsd(run_cap),
        monthly_cap: MicroUsd(monthly_cap),
        ledger_path: path.to_owned(),
        run_id: run_id.to_owned(),
        lock_timeout: Duration::from_secs(5),
    }
}

fn guard_at(cfg: BudgetConfig, now: &str) -> BudgetGuard {
    let prices = Arc::new(PriceTable::bundled().unwrap());
    BudgetGuard::new(cfg, prices, Arc::new(Fixed(ts(now))))
}

fn guard(cfg: BudgetConfig) -> BudgetGuard {
    guard_at(cfg, NOV)
}

fn req(role: Role) -> MessagesRequest {
    RoleConfig::default_for(role)
        .request(vec![], vec![Message::user("SECRET-PROMPT what is 2+2?")])
        .unwrap()
}

fn est(role: Role) -> u64 {
    PriceTable::bundled()
        .unwrap()
        .max_cost(&req(role))
        .unwrap()
        .0
}

fn served(model: &str, usage: &Value) -> ServedUsage {
    serde_json::from_value(json!({ "model": model, "usage": usage })).unwrap()
}

fn small_usage(model: &str) -> ServedUsage {
    served(model, &json!({"input_tokens": 100, "output_tokens": 50}))
}

/// `(dir, ledger path)`; the path is in a subdirectory that does not exist yet.
fn ledger() -> (tempfile::TempDir, PathBuf) {
    let dir = crate::test_util::private_tempdir();
    let path = dir.path().join("runs").join("ledger.jsonl");
    (dir, path)
}

fn would_exceed(r: Result<Reservation, BudgetError>) -> (Cap, u64, u64, u64) {
    match r {
        Err(BudgetError::WouldExceed {
            cap,
            spent,
            estimate,
            limit,
        }) => (cap, spent.0, estimate.0, limit.0),
        other => panic!("expected WouldExceed, got {other:?}"),
    }
}

#[test]
fn refuses_over_run_cap_without_writing() {
    let (_d, path) = ledger();
    let e = est(Role::Source);
    let g = guard(config(&path, "run", e - 1, u64::MAX));
    let err = g.reserve(Role::Source, &req(Role::Source)).unwrap_err();
    let msg = err.to_string();
    assert_eq!(
        would_exceed(Err(err)),
        (Cap::Run, 0, e, e - 1),
        "names cap, spent and estimate"
    );
    assert!(msg.contains("run cap"), "{msg}");
    assert!(msg.contains(&MicroUsd(e).to_string()), "{msg}");
    assert!(kinds(&path).is_empty(), "refusal writes nothing");

    // Exactly at the cap is allowed.
    let g = guard(config(&path, "run", e, u64::MAX));
    let r = g.reserve(Role::Source, &req(Role::Source)).unwrap();
    assert_eq!(r.estimate(), MicroUsd(e));
    assert_eq!(kinds(&path), ["reserve"]);
}

#[test]
fn refuses_over_monthly_cap_across_runs() {
    let (_d, path) = ledger();
    let e = est(Role::Source);
    let a = guard(config(&path, "a", u64::MAX, 2 * e - 1));
    let _open = a.reserve(Role::Source, &req(Role::Source)).unwrap();
    let b = guard(config(&path, "b", u64::MAX, 2 * e - 1));
    let (cap, spent, estimate, limit) = would_exceed(b.reserve(Role::Source, &req(Role::Source)));
    assert_eq!(
        (cap, spent, estimate, limit),
        (Cap::Monthly, e, e, 2 * e - 1)
    );
    assert_eq!(kinds(&path), ["reserve"]);
    let msg = b
        .reserve(Role::Source, &req(Role::Source))
        .unwrap_err()
        .to_string();
    assert!(msg.contains("monthly cap"), "{msg}");
}

#[test]
fn previous_month_not_counted() {
    let (_d, path) = ledger();
    let e = est(Role::Source);
    let oct = guard_at(config(&path, "oct", u64::MAX, e), "2026-10-31T23:59:59Z");
    let _open = oct.reserve(Role::Source, &req(Role::Source)).unwrap();
    // Same month, another run: counted.
    let oct2 = guard_at(config(&path, "oct2", u64::MAX, e), "2026-10-31T23:59:59.9Z");
    assert_eq!(
        would_exceed(oct2.reserve(Role::Source, &req(Role::Source))).0,
        Cap::Monthly
    );
    // A second later it is November (UTC): last month's spend does not count.
    let nov = guard_at(config(&path, "nov", u64::MAX, e), "2026-11-01T00:00:00Z");
    let _ok = nov.reserve(Role::Source, &req(Role::Source)).unwrap();
    assert_eq!(kinds(&path), ["reserve", "reserve"]);
}

#[test]
fn open_reservation_counts_at_estimate() {
    let (_d, path) = ledger();
    let e = est(Role::Source);
    let g = guard(config(&path, "run", e + e / 2, u64::MAX));
    let first = g.reserve(Role::Source, &req(Role::Source)).unwrap();
    let (_, spent, ..) = would_exceed(g.reserve(Role::Source, &req(Role::Source)));
    assert_eq!(spent, e, "open reservation counts at its estimate");

    let cost = first.settle(&small_usage(OPUS)).unwrap().total().0;
    assert!(cost < e / 2);
    let second = g.reserve(Role::Source, &req(Role::Source)).unwrap();
    let (_, spent, ..) = would_exceed(g.reserve(Role::Source, &req(Role::Source)));
    assert_eq!(spent, cost + e, "settled at actual, open at estimate");

    // A dropped reservation stays counted, and logs nothing.
    drop(second);
    let (_, spent, ..) = would_exceed(g.reserve(Role::Source, &req(Role::Source)));
    assert_eq!(spent, cost + e);
    assert_eq!(kinds(&path), ["reserve", "settle", "reserve"]);
}

#[test]
fn settle_records_actual_per_model() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let prices = PriceTable::bundled().unwrap();
    // A refused Opus attempt, then a Haiku fallback attempt: each at its own model's price.
    let usage = json!({
        "input_tokens": 0, "output_tokens": 0,
        "iterations": [
            {"type": "message", "model": OPUS, "input_tokens": 1000, "output_tokens": 10},
            {"type": "fallback_message", "model": HAIKU, "input_tokens": 1000, "output_tokens": 500}
        ]
    });
    let s = served(HAIKU, &usage);
    let expected = prices.cost(&s.usage, &s.model);
    assert_eq!(expected.by_model().len(), 2);

    let cost = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle(&s)
        .unwrap();
    assert_eq!(cost, expected);
    let settle = &lines(&path)[1];
    assert_eq!(settle["kind"], "settle");
    assert_eq!(settle["model"], HAIKU);
    assert_eq!(settle["cost_micro_usd"], expected.total().0);
    assert_eq!(settle["by_model"][OPUS], expected.by_model()[OPUS].0);
    assert_eq!(settle["by_model"][HAIKU], expected.by_model()[HAIKU].0);

    // A refusal response is settled at the model that served it.
    let refusal: MessagesResponse =
        serde_json::from_str(include_str!("../../tests/fixtures/wire/refusal.json")).unwrap();
    let cost = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle_response(&refusal)
        .unwrap();
    assert_eq!(cost, prices.cost(&refusal.usage, &refusal.model));
    assert_eq!(lines(&path)[3]["model"], refusal.model.as_str());
}

#[test]
fn missing_run_cap_is_an_error() {
    let none = |_: &str| None;
    assert!(matches!(
        BudgetConfig::from_env(none),
        Err(BudgetError::NoRunCap)
    ));
    assert!(matches!(
        BudgetGuard::from_env(none),
        Err(BudgetError::NoRunCap)
    ));
    let blank = |k: &str| (k == BUDGET_ENV).then(|| "  ".to_owned());
    assert!(matches!(
        BudgetConfig::from_env(blank),
        Err(BudgetError::NoRunCap)
    ));

    let only_cap = |k: &str| (k == BUDGET_ENV).then(|| "1.5".to_owned());
    let cfg = BudgetConfig::from_env(only_cap).unwrap();
    assert_eq!(cfg.run_cap, MicroUsd(1_500_000));
    assert_eq!(cfg.monthly_cap, MicroUsd(200_000_000));
    assert!(
        cfg.ledger_path.is_absolute(),
        "{}",
        cfg.ledger_path.display()
    );
    assert!(cfg.ledger_path.ends_with("reasoning-cache/ledger.jsonl"));
    assert_eq!(Some(cfg.ledger_path.clone()), default_ledger_path());
    assert_eq!(cfg.lock_timeout, Duration::from_secs(30));
    assert!(cfg.run_id.contains(&std::process::id().to_string()));

    let all = |k: &str| match k {
        BUDGET_ENV => Some("0.000001".to_owned()),
        MONTHLY_ENV => Some("50".to_owned()),
        "ARC_LEDGER_PATH" => Some("/x/l.jsonl".to_owned()),
        RUN_ID_ENV => Some("my-run".to_owned()),
        _ => None,
    };
    let cfg = BudgetConfig::from_env(all).unwrap();
    assert_eq!(
        cfg,
        BudgetConfig {
            run_cap: MicroUsd(1),
            monthly_cap: MicroUsd(50_000_000),
            ledger_path: default_ledger_path().unwrap(),
            run_id: "my-run".to_owned(),
            lock_timeout: Duration::from_secs(30),
        }
    );

    for bad in [
        "-1",
        "1e3",
        "abc",
        "1.0000001",
        ".",
        "1.2.3",
        "99999999999999999999",
    ] {
        let lookup = |k: &str| (k == BUDGET_ENV).then(|| bad.to_owned());
        assert!(
            matches!(
                BudgetConfig::from_env(lookup),
                Err(BudgetError::InvalidEnv {
                    var: BUDGET_ENV,
                    ..
                })
            ),
            "{bad}"
        );
    }
    let bad_monthly = |k: &str| match k {
        BUDGET_ENV => Some("1".to_owned()),
        MONTHLY_ENV => Some("lots".to_owned()),
        _ => None,
    };
    assert!(matches!(
        BudgetConfig::from_env(bad_monthly),
        Err(BudgetError::InvalidEnv {
            var: MONTHLY_ENV,
            ..
        })
    ));
}

#[test]
fn corrupt_ledger_fails_closed() {
    let valid = format!(
        "{{\"v\":1,\"ts\":\"{NOV}\",\"kind\":\"reserve\",\"reservation_id\":\"r1\",\
         \"run_id\":\"x\",\"role\":\"S\",\"model\":\"{OPUS}\",\"estimate_micro_usd\":5}}\n"
    );
    // The valid line alone is accepted.
    {
        let (_d, path) = ledger();
        crate::test_util::create_private_dir_all(path.parent().unwrap()).unwrap();
        crate::test_util::write_private(&path, &valid).unwrap();
        let g = guard(config(&path, "run", u64::MAX, u64::MAX));
        assert!(g.reserve(Role::Target, &req(Role::Target)).is_ok());
    }
    let corrupt = [
        format!("{valid}not json\n"),
        format!("{valid}{{\"v\":1,\"ts\":\"{NOV}\""), // torn write
        valid.replace("\"v\":1", "\"v\":2"),
        valid.replace("\"S\"", "\"Q\""),
        valid.replace(NOV, "yesterday"),
        valid.replace(",\"estimate_micro_usd\":5", ""),
        valid.replace("\"x\"", "\"x\",\"extra\":1"),
        format!("{valid}{valid}"), // duplicate reservation id
        valid
            .replace("reserve", "settle")
            .replace("estimate", "cost"), // no reserve
    ];
    for text in corrupt {
        let (_d, path) = ledger();
        crate::test_util::create_private_dir_all(path.parent().unwrap()).unwrap();
        crate::test_util::write_private(&path, &text).unwrap();
        let g = guard(config(&path, "run", u64::MAX, u64::MAX));
        let r = g.reserve(Role::Target, &req(Role::Target));
        assert!(
            matches!(r, Err(BudgetError::Ledger { .. })),
            "{text}: {r:?}"
        );
        assert!(matches!(g.report(), Err(BudgetError::Ledger { .. })));
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "untouched");
    }
}

#[test]
fn concurrent_guards_share_cap() {
    let e = est(Role::Source);
    for _ in 0..20 {
        let (_d, path) = ledger();
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|run| {
                // Separate guards (as two processes would be), sharing only the ledger file.
                let g = guard(config(&path, run, u64::MAX, e));
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    g.reserve(Role::Source, &req(Role::Source))
                        .map(|r| r.id().to_owned())
                })
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            1,
            "{results:?}"
        );
        assert_eq!(kinds(&path), ["reserve"]);
    }
}

#[test]
fn report_groups_by_role() {
    let (_d, path) = ledger();
    let et = est(Role::Target);
    let other = guard(config(&path, "other", u64::MAX, u64::MAX));
    let _ = other
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle(&small_usage(OPUS));

    let eb = est(Role::Builder);
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let cs = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle(&small_usage(OPUS))
        .unwrap()
        .total();
    let ct = g
        .reserve(Role::Target, &req(Role::Target))
        .unwrap()
        .settle(&small_usage(HAIKU))
        .unwrap()
        .total();
    let _open = g.reserve(Role::Builder, &req(Role::Builder)).unwrap();
    // Leave just enough room for nothing more: a Target refusal.
    let spent = cs.0 + ct.0 + eb;
    let tight = guard(config(&path, "run", spent + et - 1, u64::MAX));
    assert!(tight.reserve(Role::Target, &req(Role::Target)).is_err());

    let report = tight.report().unwrap();
    assert_eq!(report.run_id, "run");
    let stats = |role: Role| {
        let x = report.role(role);
        (x.calls, x.refusals, x.open, x.cost)
    };
    assert_eq!(stats(Role::Source), (1, 0, 0, cs));
    assert_eq!(stats(Role::Target), (1, 1, 0, ct));
    assert_eq!(stats(Role::Builder), (1, 0, 1, MicroUsd(eb)));
    assert_eq!(report.total_cost(), MicroUsd(spent));
    assert_eq!(report.role(Role::Judge).calls, 0);

    let table = report.to_string();
    assert!(table.contains("run"), "{table}");
    assert!(table.contains(&cs.to_string()), "{table}");
    assert!(table.contains(&MicroUsd(spent).to_string()), "{table}");
    // No ledger yet: an empty report, and nothing is created.
    let (_d2, fresh) = ledger();
    let r = guard(config(&fresh, "run", 1, 1)).report().unwrap();
    assert_eq!(r.total_cost(), MicroUsd::ZERO);
    assert!(!fresh.exists());
}

fn spent_after(g: &BudgetGuard) -> u64 {
    match g.reserve(Role::Source, &req(Role::Source)) {
        Err(BudgetError::WouldExceed { spent, .. }) => spent.0,
        other => panic!("{other:?}"),
    }
}

#[test]
fn timeout_after_send_stays_reserved() {
    let e = est(Role::Source);
    let kept = [
        TransportError::Network {
            message: "timed out".into(),
            sent: true,
        },
        TransportError::Decode {
            message: "eof".into(),
            body: String::new(),
        },
        TransportError::Io("disk".into()),
        TransportError::ReplayMiss { key: "k".into() },
    ];
    for err in kept {
        let (_d, path) = ledger();
        let g = guard(config(&path, "run", e, u64::MAX));
        assert!(!err.is_definitely_unbilled(), "{err:?}");
        // Held open: the client drops the reservation unsettled.
        drop(g.reserve(Role::Source, &req(Role::Source)).unwrap());
        assert_eq!(kinds(&path), ["reserve"], "{err:?}");
        assert_eq!(spent_after(&g), e, "{err:?}");
    }
}

#[test]
fn connect_failure_before_send_is_released() {
    let e = est(Role::Source);
    let released = [
        TransportError::Network {
            message: "dns".into(),
            sent: false,
        },
        TransportError::Api {
            status: 529,
            error_type: "overloaded_error".into(),
            message: "Overloaded".into(),
            request_id: None,
            retry_after: None,
        },
    ];
    for err in released {
        let (_d, path) = ledger();
        let g = guard(config(&path, "run", e, u64::MAX));
        assert!(err.is_definitely_unbilled(), "{err:?}");
        let r = g.reserve(Role::Source, &req(Role::Source)).unwrap();
        r.release().unwrap();
        assert_eq!(kinds(&path), ["reserve", "release"], "{err:?}");
        assert_eq!(lines(&path)[1]["cost_micro_usd"], 0);
        let again = g.reserve(Role::Source, &req(Role::Source)).unwrap();
        assert_eq!(again.estimate(), MicroUsd(e), "released spend is 0");
    }
}

#[test]
fn unknown_model_refused_without_writing() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let mut r = req(Role::Source);
    r.model = "claude-mystery-1".into();
    let err = g.reserve(Role::Source, &r).unwrap_err();
    assert!(
        matches!(&err, BudgetError::Pricing(PricingError::UnknownModel(m)) if m == "claude-mystery-1"),
        "{err:?}"
    );
    assert!(!path.exists(), "nothing written, not even the file");
    assert_eq!(g.report().unwrap().role(Role::Source).refusals, 0);
}

#[test]
fn flagged_costs_are_recorded_then_stop() {
    let cases = [
        (
            served(
                "claude-opus-5-5-20261101",
                &json!({"input_tokens": 10, "output_tokens": 10}),
            ),
            vec!["claude-opus-5-5-20261101".to_owned()],
            vec![],
        ),
        (
            served(
                OPUS,
                &json!({"input_tokens": 10, "output_tokens": 10, "inference_geo": "us"}),
            ),
            vec![],
            vec!["inference_geo=us".to_owned()],
        ),
    ];
    let prices = PriceTable::bundled().unwrap();
    for (s, unknown, odd) in cases {
        let (_d, path) = ledger();
        let g = guard(config(&path, "run", u64::MAX, u64::MAX));
        let err = g
            .reserve(Role::Source, &req(Role::Source))
            .unwrap()
            .settle(&s)
            .unwrap_err();
        let total = prices.cost(&s.usage, &s.model).total();
        let BudgetError::Flagged {
            unknown_models,
            nonstandard,
            cost,
        } = err
        else {
            panic!("{err:?}")
        };
        assert_eq!(
            (unknown_models, nonstandard, cost),
            (unknown.clone(), odd.clone(), total)
        );
        let settle = &lines(&path)[1];
        assert_eq!(settle["kind"], "settle", "recorded before the error");
        assert_eq!(settle["cost_micro_usd"], total.0);
        assert_eq!(
            settle.get("unknown_models").cloned().unwrap_or(json!([])),
            json!(unknown)
        );
        assert_eq!(
            settle["nonstandard"].as_array().map_or(0, Vec::len),
            odd.len()
        );
    }
}

#[test]
fn estimate_exceeded_is_recorded_then_reported() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let r = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    let estimate = r.estimate();
    let huge = served(
        HAIKU,
        &json!({"input_tokens": 0, "output_tokens": 1_000_000_000u64}),
    );
    let err = r.settle(&huge).unwrap_err();
    let BudgetError::EstimateExceeded { estimate: e, cost } = err else {
        panic!("{err:?}")
    };
    assert_eq!(e, estimate);
    assert!(cost > estimate);
    assert_eq!(lines(&path)[1]["cost_micro_usd"], cost.0);
}

#[test]
fn settle_reply_decodes_or_falls_back_to_usage() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let ok = RawReply {
        body: include_str!("../../tests/fixtures/wire/text.json").to_owned(),
    };
    let (resp, cost) = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle_reply(&ok)
        .unwrap();
    assert_eq!(cost.total().0, lines(&path)[1]["cost_micro_usd"]);
    assert_eq!(
        resp.usage,
        serde_json::from_str::<MessagesResponse>(&ok.body)
            .unwrap()
            .usage
    );

    // Full decode fails (bad stop_reason type) but usage is readable: settled.
    let partial = RawReply {
        body: json!({"model": OPUS, "stop_reason": 7,
            "usage": {"input_tokens": 10, "output_tokens": 10}})
        .to_string(),
    };
    let err = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle_reply(&partial)
        .unwrap_err();
    assert!(
        matches!(err, BudgetError::Undecodable { settled: true, .. }),
        "{err:?}"
    );
    assert_eq!(kinds(&path), ["reserve", "settle", "reserve", "settle"]);

    // Nothing readable: the reservation stays open at its estimate.
    let garbage = RawReply {
        body: "{\"model\":".into(),
    };
    let err = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle_reply(&garbage)
        .unwrap_err();
    assert!(
        matches!(err, BudgetError::Undecodable { settled: false, .. }),
        "{err:?}"
    );
    assert_eq!(kinds(&path).last().map(String::as_str), Some("reserve"));
    assert_eq!(g.report().unwrap().role(Role::Source).open, 1);
}

#[test]
fn ledger_holds_no_bodies() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let r = g.reserve(Role::Source, &req(Role::Source)).unwrap();
    let _ = r.settle(&small_usage(OPUS)).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("SECRET-PROMPT"));
    let keys = |l: &Value| {
        let mut k: Vec<_> = l.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    let all = lines(&path);
    assert_eq!(
        keys(&all[0]),
        [
            "estimate_micro_usd",
            "kind",
            "model",
            "reservation_id",
            "role",
            "run_id",
            "ts",
            "v"
        ]
    );
    assert_eq!(
        keys(&all[1]),
        [
            "by_model",
            "cost_micro_usd",
            "kind",
            "model",
            "reservation_id",
            "role",
            "run_id",
            "ts",
            "v"
        ]
    );
    assert_eq!(all[0]["v"], 1);
    assert_eq!(all[0]["ts"], NOV);
    assert_eq!(all[0]["reservation_id"], all[1]["reservation_id"]);
}

#[test]
fn default_run_id_is_fixed_per_process() {
    let only_cap = |k: &str| (k == BUDGET_ENV).then(|| "1".to_owned());
    let a = BudgetConfig::from_env(only_cap).unwrap().run_id;
    let b = BudgetGuard::from_env(only_cap)
        .unwrap()
        .config()
        .run_id
        .clone();
    assert_eq!(a, b, "every guard in a process shares one run cap");
    let named = |k: &str| match k {
        BUDGET_ENV => Some("1".to_owned()),
        RUN_ID_ENV => Some("named".to_owned()),
        _ => None,
    };
    assert_eq!(BudgetConfig::from_env(named).unwrap().run_id, "named");
}

#[test]
fn monthly_cap_has_a_hard_ceiling() {
    let monthly = |v: &'static str| {
        move |k: &str| match k {
            BUDGET_ENV => Some("1".to_owned()),
            MONTHLY_ENV => Some(v.to_owned()),
            _ => None,
        }
    };
    assert_eq!(
        BudgetConfig::from_env(monthly("200")).unwrap().monthly_cap,
        MONTHLY_CEILING
    );
    let err = BudgetConfig::from_env(monthly("200.000001")).unwrap_err();
    let msg = err.to_string();
    assert!(
        matches!(
            err,
            BudgetError::InvalidEnv {
                var: MONTHLY_ENV,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(
        msg.contains("code change") && msg.contains("user's OK"),
        "{msg}"
    );
}

#[test]
fn ledger_path_is_not_configurable() {
    for p in ["runs/ledger.jsonl", "/tmp/elsewhere.jsonl"] {
        let lookup = |k: &str| match k {
            BUDGET_ENV => Some("1".to_owned()),
            "ARC_LEDGER_PATH" => Some(p.to_owned()),
            _ => None,
        };
        let cfg = BudgetConfig::from_env(lookup).unwrap();
        assert_eq!(Some(cfg.ledger_path), default_ledger_path(), "{p}");
    }
    let bad_timeout = |k: &str| match k {
        BUDGET_ENV => Some("1".to_owned()),
        LOCK_TIMEOUT_ENV => Some("soon".to_owned()),
        _ => None,
    };
    assert!(matches!(
        BudgetConfig::from_env(bad_timeout),
        Err(BudgetError::InvalidEnv {
            var: LOCK_TIMEOUT_ENV,
            ..
        })
    ));
}

#[cfg(unix)]
#[test]
fn ledger_is_private_and_unsafe_files_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let _r = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(path.parent().unwrap()), 0o700);

    // World-writable ledger: refused for reserve and report, untouched.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    let before = fs::read_to_string(&path).unwrap();
    let r = g.reserve(Role::Target, &req(Role::Target));
    assert!(matches!(r, Err(BudgetError::UnsafeLedger { .. })), "{r:?}");
    assert!(matches!(g.report(), Err(BudgetError::UnsafeLedger { .. })));
    assert_eq!(fs::read_to_string(&path).unwrap(), before);

    // A symlink to a (valid) ledger: refused, the target untouched.
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let link = path.with_file_name("link.jsonl");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    let lg = guard(config(&link, "run", u64::MAX, u64::MAX));
    let r = lg.reserve(Role::Target, &req(Role::Target));
    assert!(matches!(r, Err(BudgetError::UnsafeLedger { .. })), "{r:?}");
    assert!(matches!(lg.report(), Err(BudgetError::UnsafeLedger { .. })));
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn lock_wait_has_a_deadline() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let _r = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    let holder = fs::File::open(&path).unwrap();
    holder.lock().unwrap();
    let mut cfg = config(&path, "run", u64::MAX, u64::MAX);
    cfg.lock_timeout = Duration::from_millis(50);
    let impatient = guard(cfg);
    let r = impatient.reserve(Role::Target, &req(Role::Target));
    assert!(matches!(r, Err(BudgetError::LockTimeout { .. })), "{r:?}");
    assert!(matches!(
        impatient.report(),
        Err(BudgetError::LockTimeout { .. })
    ));
    holder.unlock().unwrap();
    assert!(impatient.reserve(Role::Target, &req(Role::Target)).is_ok());
}

#[test]
fn response_strings_are_cleaned_but_still_flagged() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let long = "m".repeat(129);
    let weird = "claude\"\n{evil}";
    let prices = PriceTable::bundled().unwrap();
    let usage = json!({
        "input_tokens": 0, "output_tokens": 0, "speed": "warp\u{0}drive",
        "iterations": [
            {"type": "message", "model": long, "input_tokens": 10, "output_tokens": 10},
            {"type": "fallback_message", "model": weird, "input_tokens": 10, "output_tokens": 10}
        ]
    });
    let s = served(weird, &usage);
    let total = prices.cost(&s.usage, &s.model).total();
    let err = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle(&s)
        .unwrap_err();
    let BudgetError::Flagged {
        unknown_models,
        nonstandard,
        cost,
    } = err
    else {
        panic!("{err:?}")
    };
    assert_eq!(cost, total, "still priced (at the dearest rates)");
    assert_eq!(unknown_models, [INVALID, INVALID]);
    assert_eq!(nonstandard, [format!("speed={INVALID}")]);
    let line = &lines(&path)[1];
    assert_eq!(line["model"], INVALID);
    assert_eq!(line["by_model"], json!({ INVALID: total.0 }));
    let text = fs::read_to_string(&path).unwrap();
    assert!(!text.contains("evil") && !text.contains("mmmm") && !text.contains("warp"));
    // Ordinary names pass through.
    assert_eq!(clean("claude-opus-5-5"), "claude-opus-5-5");
    assert_eq!(clean(&"a".repeat(128)), "a".repeat(128));
    assert_eq!(clean_flag("inference_geo=us"), "inference_geo=us");
}

/// A 0600 ledger holding `lines` (with a trailing newline unless `torn`).
fn ledger_with(lines: &[Value], torn: bool) -> (tempfile::TempDir, PathBuf) {
    let (d, path) = ledger();
    crate::test_util::create_private_dir_all(path.parent().unwrap()).unwrap();
    let mut text = lines
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    if !torn {
        text.push('\n');
    }
    crate::test_util::write_private(&path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }
    (d, path)
}

fn reserve_line(id: &str, run: &str, ts: &str, estimate: u64) -> Value {
    json!({"v":1,"ts":ts,"kind":"reserve","reservation_id":id,"run_id":run,
        "role":"S","model":OPUS,"estimate_micro_usd":estimate})
}

fn close_line(kind: &str, id: &str, cost: Option<u64>) -> Value {
    let mut l = json!({"v":1,"ts":NOV,"kind":kind,"reservation_id":id,"run_id":"x",
        "role":"S","model":OPUS});
    if let Some(c) = cost {
        l["cost_micro_usd"] = json!(c);
    }
    l
}

fn assert_corrupt(path: &Path, line: usize) {
    let g = guard(config(path, "run", u64::MAX, u64::MAX));
    match g.reserve(Role::Target, &req(Role::Target)) {
        Err(BudgetError::Ledger { line: l, .. }) => assert_eq!(l, line),
        other => panic!("{other:?}"),
    }
}

#[test]
fn closing_line_needs_a_cost_and_an_open_reservation() {
    let r1 = reserve_line("r1", "x", NOV, 5);
    let (_d, p) = ledger_with(&[r1.clone(), close_line("settle", "r1", None)], false);
    assert_corrupt(&p, 2);
    for second in ["settle", "release"] {
        let mut settle = close_line("settle", "r1", Some(1));
        settle["by_model"] = json!({ OPUS: 1 });
        let lines = [r1.clone(), settle, close_line(second, "r1", Some(0))];
        let (_d, p) = ledger_with(&lines, false);
        assert_corrupt(&p, 3);
    }
    // A complete JSON line without its newline is torn too.
    let (_d, p) = ledger_with(&[r1], true);
    assert_corrupt(&p, 1);
}

#[test]
fn later_month_reservation_counts_this_month() {
    let e = est(Role::Source);
    let future = reserve_line("r1", "future", "2026-12-01T00:00:00Z", 1);
    let (_d, p) = ledger_with(&[future], false);
    let g = guard(config(&p, "run", u64::MAX, e));
    let (cap, spent, ..) = would_exceed(g.reserve(Role::Source, &req(Role::Source)));
    assert_eq!((cap, spent), (Cap::Monthly, 1));
}

#[test]
fn other_runs_do_not_count_against_the_run_cap() {
    let e = est(Role::Source);
    let (_d, p) = ledger_with(&[reserve_line("r1", "other", NOV, 1_000_000)], false);
    let g = guard(config(&p, "run", e, u64::MAX));
    assert!(g.reserve(Role::Source, &req(Role::Source)).is_ok());
}

#[test]
fn reservation_ids_are_sequential() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let r1 = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    let r2 = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    assert_eq!((r1.id(), r2.id()), ("r1", "r2"));
    r1.settle(&small_usage(HAIKU)).unwrap();
    let r3 = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    assert_eq!(r3.id(), "r3");
    let ids: Vec<_> = lines(&path)
        .iter()
        .map(|l| l["reservation_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["r1", "r2", "r1", "r3"]);
    drop((r2, r3));
}

#[test]
fn guard_prices_only_with_the_bundled_table() {
    let dir = crate::test_util::private_tempdir();
    let zero = dir.path().join("zero.toml");
    crate::test_util::write_private(
        &zero,
        "[[models.\"claude-opus-5-5\".tiers]]\nmax_prompt_tokens = \"inf\"\ninput = 0\n\
         output = 0\ncache_read = 0\ncache_write_5m = 0\ncache_write_1h = 0\n",
    )
    .unwrap();
    let zero_path = zero.to_str().unwrap().to_owned();
    let lookup = |k: &str| match k {
        BUDGET_ENV => Some("1".to_owned()),
        "ARC_PRICES_PATH" => Some(zero_path.clone()),
        _ => None,
    };
    // The override is real: the pricing module itself would load it and price at 0.
    let overridden = PriceTable::from_env(lookup).unwrap();
    assert_eq!(
        overridden.max_cost(&req(Role::Source)).unwrap(),
        MicroUsd::ZERO
    );
    // The guard ignores it.
    let g = BudgetGuard::from_env(lookup).unwrap();
    assert_eq!(*g.inner.prices, PriceTable::bundled().unwrap());
    assert_eq!(
        g.inner.prices.max_cost(&req(Role::Source)).unwrap(),
        MicroUsd(est(Role::Source))
    );
}

#[test]
fn run_id_is_fixed_across_a_second_boundary() {
    let cell = OnceLock::new();
    let a = run_id_once(&cell, || ts("2026-11-20T12:00:00.999Z"));
    let b = run_id_once(&cell, || ts("2026-11-20T12:00:01.001Z"));
    assert_eq!(a, b);
    assert_eq!(a, format!("20261120T120000Z-{}", std::process::id()));
    // A fresh cell (a new process) would get the new second.
    let fresh = run_id_once(&OnceLock::new(), || ts("2026-11-20T12:00:01.001Z"));
    assert_ne!(a, fresh);
}

#[test]
fn failed_append_is_rolled_back() {
    use ledger::fault::{self, Fault};
    for f in [Fault::ShortWrite, Fault::Sync] {
        let (_d, path) = ledger();
        let g = guard(config(&path, "run", u64::MAX, u64::MAX));
        let first = g.reserve(Role::Target, &req(Role::Target)).unwrap();
        let before = fs::read(&path).unwrap();

        fault::arm(f);
        let r = g.reserve(Role::Target, &req(Role::Target));
        assert!(matches!(r, Err(BudgetError::Io { .. })), "{f:?}: {r:?}");
        assert_eq!(
            fs::read(&path).unwrap(),
            before,
            "{f:?}: reserve left bytes"
        );

        fault::arm(f);
        let r = first.settle(&small_usage(HAIKU));
        assert!(matches!(r, Err(BudgetError::Io { .. })), "{f:?}: {r:?}");
        assert_eq!(fs::read(&path).unwrap(), before, "{f:?}: settle left bytes");
        // The ledger still reads cleanly.
        assert_eq!(g.report().unwrap().role(Role::Target).open, 1);
    }
}

#[test]
fn exclusive_lock_waits_for_a_shared_holder() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let _r = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    let holder = fs::File::open(&path).unwrap();
    holder.lock_shared().unwrap();
    let mut cfg = config(&path, "run", u64::MAX, u64::MAX);
    cfg.lock_timeout = Duration::from_millis(50);
    let r = guard(cfg).reserve(Role::Target, &req(Role::Target));
    assert!(matches!(r, Err(BudgetError::LockTimeout { .. })), "{r:?}");
}

#[cfg(unix)]
#[test]
fn file_not_owned_by_the_user_is_refused() {
    if rustix::process::geteuid().is_root() {
        return; // root owns /etc/hosts
    }
    let st = rustix::fs::stat("/etc/hosts").unwrap();
    assert_eq!(
        ledger::secure::check_file(&st),
        Err("not owned by the current user")
    );
    let g = guard(config(Path::new("/etc/hosts"), "run", u64::MAX, u64::MAX));
    assert!(matches!(g.report(), Err(BudgetError::UnsafeLedger { .. })));
}

#[cfg(unix)]
#[test]
fn each_write_bit_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let _r = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    for m in [0o620, 0o602] {
        fs::set_permissions(&path, fs::Permissions::from_mode(m)).unwrap();
        assert!(
            matches!(g.report(), Err(BudgetError::UnsafeLedger { .. })),
            "{m:o}"
        );
        let r = g.reserve(Role::Target, &req(Role::Target));
        assert!(matches!(r, Err(BudgetError::UnsafeLedger { .. })), "{m:o}");
    }
}

#[test]
fn a_directory_is_not_a_ledger() {
    let (_d, path) = ledger();
    fs::create_dir_all(&path).unwrap();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    assert!(matches!(g.report(), Err(BudgetError::UnsafeLedger { .. })));
    let r = g.reserve(Role::Target, &req(Role::Target));
    assert!(matches!(r, Err(BudgetError::UnsafeLedger { .. })), "{r:?}");
}

#[cfg(unix)]
#[test]
fn loose_directory_and_hard_links_are_refused() {
    use std::os::unix::fs::PermissionsExt;
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let _r = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    let dir = path.parent().unwrap();
    for m in [0o770, 0o707] {
        fs::set_permissions(dir, fs::Permissions::from_mode(m)).unwrap();
        assert!(
            matches!(g.report(), Err(BudgetError::UnsafeLedger { .. })),
            "{m:o}"
        );
        let r = g.reserve(Role::Target, &req(Role::Target));
        assert!(matches!(r, Err(BudgetError::UnsafeLedger { .. })), "{m:o}");
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(g.report().is_ok());

    let before = fs::read(&path).unwrap();
    fs::hard_link(&path, dir.join("alias.jsonl")).unwrap();
    assert!(matches!(g.report(), Err(BudgetError::UnsafeLedger { .. })));
    let r = g.reserve(Role::Target, &req(Role::Target));
    assert!(matches!(r, Err(BudgetError::UnsafeLedger { .. })), "{r:?}");
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn invalid_served_model_is_flagged_even_when_iterations_priced_it() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let usage = json!({
        "input_tokens": 0, "output_tokens": 0,
        "iterations": [
            {"type": "message", "model": OPUS, "input_tokens": 10, "output_tokens": 10}
        ]
    });
    let err = g
        .reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle(&served("bad model\n", &usage))
        .unwrap_err();
    let BudgetError::Flagged { unknown_models, .. } = err else {
        panic!("{err:?}")
    };
    assert_eq!(unknown_models, [INVALID]);
    assert_eq!(lines(&path)[1]["model"], INVALID);
}

#[test]
fn sanitiser_rejects_each_bad_character() {
    for bad in ["", "a/b", "a b", "a\"b", "a\\b", "a=b", "é", "a\nb"] {
        assert_eq!(clean(bad), INVALID, "{bad:?}");
    }
    assert_eq!(clean_flag("sp eed=fast"), format!("{INVALID}=fast"));
    assert_eq!(clean("Az09._:@-"), "Az09._:@-");
}

#[cfg(unix)]
#[test]
fn planted_fifo_is_refused_without_hanging() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    let _r = g.reserve(Role::Target, &req(Role::Target)).unwrap();
    fs::remove_file(&path).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&path)
        .status()
        .unwrap();
    assert!(made.success());
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let report = g.report().err();
        let reserve = g.reserve(Role::Target, &req(Role::Target)).err();
        let _ = tx.send((report, reserve));
    });
    let (report, reserve) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("opening a FIFO must not block");
    assert!(
        matches!(report, Some(BudgetError::UnsafeLedger { .. })),
        "{report:?}"
    );
    assert!(
        matches!(reserve, Some(BudgetError::UnsafeLedger { .. })),
        "{reserve:?}"
    );
}

/// A closing line must agree with the reservation it closes; a release must be free and a
/// settle's `by_model` must sum (saturating) to its cost (D50 e, M2-triage ledger M2).
#[test]
fn closing_line_must_match_its_reservation() {
    let r1 = || reserve_line("r1", "x", NOV, 5);
    let close = |kind: &str, cost: u64, edit: &dyn Fn(&mut Value)| {
        let mut l = close_line(kind, "r1", Some(cost));
        edit(&mut l);
        l
    };
    let corrupt = [
        (
            "wrong run",
            close("release", 0, &|l| l["run_id"] = json!("y")),
        ),
        (
            "wrong role",
            close("release", 0, &|l| l["role"] = json!("T")),
        ),
        ("release with a cost", close("release", 1, &|_| {})),
        (
            "release with by_model",
            close("release", 0, &|l| l["by_model"] = json!({ OPUS: 0 })),
        ),
        (
            "settle over by_model",
            close("settle", 3, &|l| {
                l["by_model"] = json!({ OPUS: 1, HAIKU: 1 });
            }),
        ),
        (
            "settle under by_model",
            close("settle", 1, &|l| {
                l["by_model"] = json!({ OPUS: 1, HAIKU: 1 });
            }),
        ),
        ("settle without by_model", close("settle", 2, &|_| {})),
        (
            "by_model sum saturates",
            close("settle", u64::MAX - 1, &|l| {
                l["by_model"] = json!({ OPUS: u64::MAX, HAIKU: 1 });
            }),
        ),
    ];
    for (name, line) in corrupt {
        let (_d, p) = ledger_with(&[r1(), line], false);
        let g = guard(config(&p, "run", u64::MAX, u64::MAX));
        match g.reserve(Role::Target, &req(Role::Target)) {
            Err(BudgetError::Ledger { line: 2, .. }) => {}
            other => panic!("{name}: {other:?}"),
        }
        assert!(
            matches!(g.report(), Err(BudgetError::Ledger { .. })),
            "{name}"
        );
    }
    // The matching forms read.
    let ok = [
        close("release", 0, &|_| {}),
        close("settle", 0, &|_| {}),
        close("settle", 2, &|l| {
            l["by_model"] = json!({ OPUS: 1, HAIKU: 1 });
        }),
        close("settle", u64::MAX, &|l| {
            l["by_model"] = json!({ OPUS: u64::MAX, HAIKU: 1 });
        }),
    ];
    for line in ok {
        let (_d, p) = ledger_with(&[r1(), line.clone()], false);
        let g = guard(config(&p, "run", u64::MAX, u64::MAX));
        assert!(g.report().is_ok(), "{line}");
    }
}

/// Every kind of line the current writer produces reads back (D50 e).
#[test]
fn every_written_line_reads_back() {
    let (_d, path) = ledger();
    let g = guard(config(&path, "run", u64::MAX, u64::MAX));
    // Several models via iterations, one model twice.
    let usage = json!({
        "input_tokens": 0, "output_tokens": 0,
        "iterations": [
            {"type": "message", "model": OPUS, "input_tokens": 1000, "output_tokens": 10},
            {"type": "message", "model": OPUS, "input_tokens": 10, "output_tokens": 10},
            {"type": "fallback_message", "model": HAIKU, "input_tokens": 1000, "output_tokens": 500}
        ]
    });
    g.reserve(Role::Source, &req(Role::Source))
        .unwrap()
        .settle(&served(HAIKU, &usage))
        .unwrap();
    // Flagged: two invalid models merge into one `<invalid>` entry, plus a non-standard flag.
    let flagged = json!({
        "input_tokens": 0, "output_tokens": 0, "speed": "warp",
        "iterations": [
            {"type": "message", "model": "bad one", "input_tokens": 10, "output_tokens": 10},
            {"type": "message", "model": "bad two", "input_tokens": 10, "output_tokens": 10}
        ]
    });
    let err = g
        .reserve(Role::Builder, &req(Role::Builder))
        .unwrap()
        .settle(&served("bad\n", &flagged))
        .unwrap_err();
    assert!(matches!(err, BudgetError::Flagged { .. }), "{err:?}");
    g.reserve(Role::Target, &req(Role::Target))
        .unwrap()
        .release()
        .unwrap();
    let _open = g.reserve(Role::Judge, &req(Role::Judge)).unwrap();
    assert_eq!(
        kinds(&path),
        [
            "reserve", "settle", "reserve", "settle", "reserve", "release", "reserve"
        ]
    );
    assert_eq!(lines(&path)[1]["by_model"].as_object().unwrap().len(), 2);
    assert_eq!(lines(&path)[3]["by_model"].as_object().unwrap().len(), 1);
    let report = g.report().unwrap();
    assert_eq!(report.role(Role::Target).cost, MicroUsd::ZERO);
    assert_eq!(report.role(Role::Judge).open, 1);
    assert!(g.reserve(Role::Target, &req(Role::Target)).is_ok());
}

/// Codex m2: a `by_model` naming one model twice fails closed (a map would keep only the
/// last amount). Raw JSONL, since `json!` would drop the duplicate.
#[test]
fn duplicate_by_model_name_is_corrupt() {
    let reserve = reserve_line("r1", "x", NOV, 5).to_string();
    let settle = |by_model: &str| {
        format!(
            r#"{{"v":1,"ts":"{NOV}","kind":"settle","reservation_id":"r1","run_id":"x","role":"S","model":"{OPUS}","cost_micro_usd":1,"by_model":{by_model}}}"#
        )
    };
    for (by_model, ok) in [
        (format!(r#"{{"{OPUS}":1}}"#), true),
        (format!(r#"{{"{OPUS}":5,"{OPUS}":1}}"#), false),
    ] {
        let (_d, path) = ledger();
        crate::test_util::create_private_dir_all(path.parent().unwrap()).unwrap();
        let text = format!("{reserve}\n{}\n", settle(&by_model));
        crate::test_util::write_private(&path, &text).unwrap();
        let g = guard(config(&path, "run", u64::MAX, u64::MAX));
        match g.report() {
            Ok(_) => assert!(ok, "{by_model}: accepted"),
            Err(BudgetError::Ledger { line: 2, .. }) => assert!(!ok, "{by_model}: refused"),
            Err(e) => panic!("{by_model}: {e:?}"),
        }
    }
}

// ---- ledger creation notice (M4/16 D, D58 d) ------------------------------------------------

/// A writer that always fails, like stderr on a closed pipe.
struct Failing;

impl std::io::Write for Failing {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Err(std::io::ErrorKind::BrokenPipe.into())
    }
}

/// A writer that keeps what it is given, shared with the test.
#[derive(Clone, Default)]
struct Captured(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// D1/D3 (review round 1, Codex 5): creating a ledger with a notice writer that always fails
/// succeeds and creates the file; no panic.
#[test]
fn creating_a_ledger_with_a_failing_notice_writer_succeeds() {
    let dir = crate::test_util::private_tempdir();
    let path = dir.path().join("sub/ledger.jsonl");
    ledger::notice_sink::install(Box::new(Failing));
    let opened = Ledger::exclusive(&path, Duration::from_secs(5));
    ledger::notice_sink::remove();
    assert!(opened.is_ok(), "{:?}", opened.err());
    assert!(path.is_file());
}

/// D (review round 1, tests m4): creating a ledger writes exactly one escaped notice line;
/// opening an existing one writes none.
#[test]
fn creating_a_ledger_writes_the_escaped_notice() {
    let dir = crate::test_util::private_tempdir();
    let path = dir.path().join("a\u{1b}b/ledger.jsonl");
    let captured = Captured::default();
    ledger::notice_sink::install(Box::new(captured.clone()));
    drop(Ledger::exclusive(&path, Duration::from_secs(5)).unwrap());
    drop(Ledger::exclusive(&path, Duration::from_secs(5)).unwrap());
    ledger::notice_sink::remove();
    let text = String::from_utf8(captured.0.borrow().clone()).unwrap();
    let escaped = path.display().to_string().replace('\u{1b}', "\\u{1b}");
    assert_eq!(text, format!("arc: created budget ledger {escaped}\n"));
}

/// D1/D3: `write_notice` itself ignores a writer that always fails.
#[test]
fn ledger_notice_ignores_a_failing_writer() {
    ledger::write_notice(&mut Failing, Path::new("/tmp/ledger.jsonl"));
    let dir = crate::test_util::private_tempdir();
    let path = dir.path().join("sub/ledger.jsonl");
    let mut out = Vec::new();
    ledger::write_notice(&mut out, &path);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!("arc: created budget ledger {}\n", path.display())
    );
}

/// D2/D3: the path in the notice is escaped as `display_safe` escapes: control characters
/// (C0, DEL, C1), Unicode format characters (the D37 set, with U+2028/U+2029) and the
/// backslash, so the notice stays one line.
#[test]
fn ledger_notice_escapes_the_path() {
    let evil = "/tmp/a\u{1b}[2J\nb\u{7f}\u{9b}\u{202e}\u{200b}\u{2066}\u{feff}\u{e0001}\u{2028}\u{2029}\\c\u{0}/ledger";
    let mut out = Vec::new();
    ledger::write_notice(&mut out, Path::new(evil));
    let out = String::from_utf8(out).unwrap();
    assert_eq!(
        out,
        "arc: created budget ledger /tmp/a\\u{1b}[2J\\u{a}b\\u{7f}\\u{9b}\\u{202e}\\u{200b}\\u{2066}\\u{feff}\\u{e0001}\\u{2028}\\u{2029}\\\\c\\u{0}/ledger\n"
    );
    assert_eq!(out.lines().count(), 1);
    // Ordinary non-ASCII text is kept.
    let mut out = Vec::new();
    ledger::write_notice(&mut out, Path::new("/tmp/caf\u{e9}/ledger"));
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "arc: created budget ledger /tmp/caf\u{e9}/ledger\n"
    );
}
