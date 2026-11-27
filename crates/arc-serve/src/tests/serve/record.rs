//! 08f2: the serve record (spec 08f, F1, F2, F4 and the 08f2 bullet): the fields of a hit, a
//! fallback and an error through a whole serve, raw text only with the setting, the secret
//! gate through a whole serve, the oversized question, the log's result beside the serve's,
//! the store refused at open, the per-key scores and the error record for 08g.

use super::opened::{self, private_tempdir};
use super::*;
use crate::record::{error_record, scores_fields};

/// A synthetic Anthropic-shaped key (never a real one).
const SYNTHETIC_KEY: &str = "sk-ant-api03-not-a-real-key-0123456789abcdef";

/// `f`'s session on a free client over `fake`, raw logging `raw`.
fn raw_session(f: Fixture, fake: &Arc<FakeTransport>, raw: bool) -> TestSession {
    let client = free_client(fake);
    let mut e = env(&client, roomy());
    let tmp = logging(&mut e);
    if let Some(l) = e.log.as_mut() {
        l.raw = raw;
    }
    let mut s = session_built_by(f, e, &provenance(&client, Some(S_MODEL))).unwrap();
    s.keep = tmp;
    s
}

#[tokio::test]
async fn a_hit_record_has_f1_fields_and_no_raw_text_by_default() {
    let fake = Arc::new(FakeTransport::new());
    let s = raw_session(apples(), &fake, false);
    fake.push_raw(extraction(json!([7, 4])));
    fake.push_raw(verdict(true, &[]));
    let served = s.serve(REWORDED).await.unwrap();
    let rec = assert_record(&s, "hit", None, Some(served.cost), None);
    assert_eq!(rec["question_bytes"], json!(REWORDED.len()));
    // A session assembled without a store never read a store key: no digest.
    assert!(rec.get("question_digest").is_none(), "{rec}");
    assert_eq!(rec["embedder_profile"], json!(identity().profile()));
    assert_eq!(
        rec["calibration"],
        json!({"min_score": 0.8, "min_margin": 0.1})
    );
    // Both keys of the one entry, in registration order, rounded to 4 places.
    assert_eq!(rec["scores"], json!([1.0, 1.0]));
    assert!(rec.get("truncated").is_none());
    assert_eq!(rec["best"], json!({"entry": 0, "score": 1.0}));
    assert!(rec.get("runner_up").is_none() && rec.get("margin").is_none());
    assert_eq!(rec["root"], json!("add two numbers"));
    assert_eq!(rec["template"], json!(APPLES));
    let value = json!({"kind": "integer", "d3": true, "d4": true});
    assert_eq!(rec["values"], json!([value, value]));
    assert_eq!(
        (rec["unexplained"].clone(), rec["number_words"].clone()),
        (json!(0), json!(0))
    );
    assert_eq!(rec["coverage"], json!("extrapolated"));
    assert_eq!(rec["answer_check"], json!("ok"));
    assert_eq!(rec["t_model"], json!(T_MODEL));
    assert!(rec.get("s_model").is_none());
    for step in ["is1", "is2", "checks", "is3", "equivalence", "total"] {
        assert!(rec["ms"][step].is_u64(), "{step}: {rec}");
    }
    assert!(rec.get("raw").is_none(), "{rec}");
    // The hit carries what the record needs (08f2: per-role cost, model id, checks).
    assert_eq!(served.role_cost.target, served.cost);
    assert_eq!(served.role_cost.source, None);
    assert_eq!(served.t_model, T_MODEL);
    let h = hit(&served);
    assert!(!h.fast_accept);
    assert_eq!(h.accounting.unexplained, 0);
}

#[tokio::test]
async fn raw_text_is_logged_only_with_the_setting() {
    let q = "Tom has 7 apples and buys 4 more. How many apples did he buy?";
    for raw in [false, true] {
        let fake = Arc::new(FakeTransport::new());
        let s = raw_session(apples(), &fake, raw);
        fake.push_raw(extraction(json!([7, 4])));
        fake.push_raw(verdict(false, &["asks for the apples bought"]));
        fake.push_raw(s_reply("Working.\nThe answer is 4.", "end_turn"));
        let served = s.serve(q).await.unwrap();
        let reason = Some("not-equivalent");
        let rec = assert_record(
            &s,
            "fallback",
            reason,
            Some(served.role_cost.target),
            Some(source(&served).source.cost),
        );
        assert_eq!(rec["equivalence"], json!("different"));
        assert_eq!(rec["s_model"], json!(S_MODEL));
        let text = rec.to_string();
        if raw {
            let want = json!({
                "question": q,
                "values": [7, 4],
                "differences": ["asks for the apples bought"],
                "s_answer": "4",
            });
            assert_eq!(rec["raw"], want);
        } else {
            assert!(rec.get("raw").is_none(), "{rec}");
            for secretish in ["did he buy", "apples bought", "The answer"] {
                assert!(!text.contains(secretish), "{secretish}: {text}");
            }
        }
        // The fallback carries T's differences for the log.
        assert_eq!(
            source(&served).fallback.differences,
            vec!["asks for the apples bought"]
        );
    }
}

#[tokio::test]
async fn a_cache_fault_names_its_class_and_its_cause_only_as_raw_text() {
    for raw in [false, true] {
        let fake = Arc::new(FakeTransport::new());
        let s = raw_session(one_number("panic"), &fake, raw);
        fake.push_raw(extraction(json!([21])));
        fake.push_raw(s_reply("The answer is 42.", "end_turn"));
        let served = s.serve("Double 21.").await.unwrap();
        let fallback = &source(&served).fallback;
        assert_eq!(fallback.reason, Reason::CacheFault);
        let rec = record_of(&s, "fallback", Some("cache-fault"));
        assert_eq!(rec["fault"], json!("trap"), "{rec}");
        let detail = fallback.detail.clone().unwrap();
        assert_eq!(
            rec["raw"].get("fault").and_then(Value::as_str),
            raw.then_some(detail.as_str())
        );
        if !raw {
            assert!(!rec.to_string().contains(&detail), "{rec}");
        }
    }
}

#[tokio::test]
async fn a_check_refusal_logs_each_values_d3_and_d4_and_the_counts() {
    let fake = Arc::new(FakeTransport::new());
    let s = raw_session(apples(), &fake, false);
    fake.push_raw(extraction(json!([9, 4])));
    fake.push_raw(s_reply("The answer is 11.", "end_turn"));
    s.serve(REWORDED).await.unwrap();
    let rec = record_of(&s, "fallback", Some("value-not-in-question"));
    let values = json!([
        {"kind": "integer", "d3": true, "d4": false},
        {"kind": "integer", "d3": true, "d4": true},
    ]);
    assert_eq!(rec["values"], values);
    assert_eq!(rec["unexplained"], json!(1));
    // Coverage was settled before accounting refused (Codex r1b #8): `[9, 4]` is untested.
    assert_eq!(rec["coverage"], json!("extrapolated"), "{rec}");
    // The steps that did not run have no field (absent, never substituted).
    for absent in ["fast_accept", "equivalence", "answer_check"] {
        assert!(rec.get(absent).is_none(), "{absent}: {rec}");
    }
    assert!(rec["ms"].get("is3").is_none(), "{rec}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_digest_is_keyed_per_store_and_present_once_the_key_was_read() {
    let mut digests = Vec::new();
    for _ in 0..2 {
        let fake = Arc::new(FakeTransport::new());
        let (store, s) = opened::opened(apples(), &free_client(&fake)).await;
        fake.push_raw(extraction(json!([7, 4])));
        fake.push_raw(verdict(true, &[]));
        s.serve(REWORDED).await.unwrap();
        let rec = record_of(&s, "hit", None);
        let want = store.store.key().question_digest(REWORDED.as_bytes());
        assert_eq!(rec["question_digest"], json!(want));
        digests.push(want);
    }
    assert_ne!(digests[0], digests[1], "each store has its own key");
}

#[tokio::test]
async fn a_synthetic_key_in_a_question_never_reaches_the_log_raw_or_not() {
    let q = format!("What is the capital of {SYNTHETIC_KEY}?");
    for raw in [false, true] {
        let fake = Arc::new(FakeTransport::new());
        let s = raw_session(apples(), &fake, raw);
        fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
        let served = s.serve(&q).await.unwrap();
        assert_eq!(source(&served).fallback.reason, Reason::BelowThreshold);
        let rec = record_of(&s, "fallback", Some("below-threshold"));
        let bytes = std::fs::read_to_string(s.log.as_ref().unwrap().live_path()).unwrap();
        assert!(!bytes.contains("sk-ant"), "{bytes}");
        assert!(rec.get("raw").is_none(), "{rec}");
        let mark = rec.get("secret_dropped").and_then(Value::as_str);
        assert_eq!(mark, raw.then_some("raw"), "{rec}");
    }
}

#[tokio::test]
async fn the_clients_own_key_scan_guards_the_log() {
    // A key only the client knows (no built-in marker matches it).
    let own = "zq-own-credential-0123456789abcdefXYZ";
    let fake = Arc::new(FakeTransport::new());
    let client = LlmClient::fake_with_test_key(RoleConfigs::defaults(), Arc::clone(&fake), own);
    let client = Arc::new(client);
    assert!(client.may_contain_secret(own) && !arc_llm::has_secret_marker(own));
    let mut e = env(&client, roomy());
    let tmp = logging(&mut e);
    e.log.as_mut().unwrap().raw = true;
    let mut s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    s.keep = tmp;
    fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
    s.serve(&format!("What is the capital of {own}?"))
        .await
        .unwrap();
    let rec = record_of(&s, "fallback", Some("below-threshold"));
    assert_eq!(rec["secret_dropped"], json!("raw"), "{rec}");
    assert!(!rec.to_string().contains("own-credential"), "{rec}");
}

#[tokio::test]
async fn oversized_question_is_rejected_without_hashing_or_scanning_its_body() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = env(&client, roomy());
    e.config.max_query_bytes = 64;
    let tmp = logging(&mut e);
    e.log.as_mut().unwrap().raw = true;
    let mut s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    s.keep = tmp;
    // A store key is in hand: a question within the bounds would be digested.
    let keys = private_tempdir();
    s.s.key = Some(StoreKey::at(&keys.path().join("store.key")).unwrap());
    let big = format!("{SYNTHETIC_KEY} {}", "7 ".repeat(40));
    for q in [big.as_str(), "", "  \n "] {
        let r = s.serve(q).await;
        assert!(matches!(r, Err(ServeError::Input { .. })), "{r:?}");
        let rec = record_of(&s, "error", Some("input"));
        let mut keys: Vec<&str> = rec
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            ["outcome", "question_bytes", "reason", "time"],
            "{rec}"
        );
        assert_eq!(rec["question_bytes"], json!(q.len()));
    }
    assert_eq!(fake.calls(), 0);
}

#[tokio::test]
async fn a_log_failure_changes_neither_the_answer_nor_the_error() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = env(&client, roomy());
    // The log directory is a regular file: every append fails.
    let tmp = private_tempdir();
    let path = tmp.path().join("serve-log");
    std::fs::write(&path, b"not a directory").unwrap();
    e.log = Some(LogSetting {
        log: ServeLog::in_dir(&path),
        raw: false,
    });
    let s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    fake.push_raw(extraction(json!([7, 4])));
    fake.push_raw(verdict(true, &[]));
    let serving = s.s.serve(REWORDED).await;
    assert!(
        matches!(serving.log, Logged::Failed(_)),
        "{:?}",
        serving.log
    );
    assert_eq!(hit(serving.result.as_ref().unwrap()).answer, json!(11));
    // An error stays the error.
    let serving = s.s.serve("   ").await;
    assert!(
        matches!(serving.log, Logged::Failed(_)),
        "{:?}",
        serving.log
    );
    assert!(matches!(serving.result, Err(ServeError::Input { .. })));
    assert_eq!(std::fs::read(&path).unwrap(), b"not a directory");
    // A session that does not log reports so.
    let mut e = env(&client, roomy());
    e.log = None;
    let quiet = build_session(apples(), e, &provenance(&client, None), false).unwrap();
    let serving = quiet.s.serve("   ").await;
    assert!(matches!(serving.log, Logged::Off), "{:?}", serving.log);
}

#[tokio::test]
async fn a_session_that_logs_refuses_a_store_inside_its_log_directory() {
    let fake = Arc::new(FakeTransport::new());
    let mut e = env(&free_client(&fake), roomy());
    let tmp = private_tempdir();
    let log_dir = tmp.path().join("serve-log");
    e.log = Some(LogSetting {
        log: ServeLog::in_dir(&log_dir),
        raw: false,
    });
    let keys = private_tempdir();
    let key = StoreKey::at(&keys.path().join("store.key")).unwrap();
    for store_dir in [
        log_dir.join("cache"),
        log_dir.clone(),
        tmp.path().to_owned(),
    ] {
        let store = CacheStore::new(&store_dir, key.clone());
        let r = ServeSession::open(store, e.clone(), |_| None).await;
        assert!(
            matches!(r, Err(OpenError::LogStore(_))),
            "{store_dir:?}: {r:?}"
        );
    }
    assert!(!log_dir.exists(), "nothing was created");
    assert_eq!(fake.calls(), 0);
}

#[test]
fn every_score_up_to_4096_keys_is_kept_rounded_then_the_top_64() {
    // A 33-entry cache: 66 keys, all kept, in order, at 4 decimal places.
    let scores: Vec<f32> = (0..66u8).map(|k| f32::from(k) / 66.0 + 0.000_04).collect();
    let fields = scores_fields(&scores);
    let (name, kept) = &fields[0];
    assert_eq!((*name, fields.len()), ("scores", 1));
    let kept = kept.as_array().unwrap();
    assert_eq!(kept.len(), 66);
    assert_eq!(kept[1], json!(0.0152));
    assert_eq!(kept[65], json!(0.9849));
    // NaN (a key the search did not score) is null.
    assert_eq!(scores_fields(&[f32::NAN])[0].1, json!([null]));
    // 4,096 keys: all kept and the record still fits.
    let full: Vec<f32> = (0..4096u16).map(|k| f32::from(k) / 4096.0).collect();
    let fields = scores_fields(&full);
    assert_eq!(fields[0].1.as_array().unwrap().len(), 4096);
    assert!(fields[0].1.to_string().len() < 40 * 1024);
    // Above 4,096 keys: the top 64 (descending), their key indices and `truncated`.
    let over: Vec<f32> = (0..5000u16).map(|k| f32::from(k) / 5000.0).collect();
    let fields: BTreeMap<&str, Value> = scores_fields(&over).into_iter().collect();
    let top = fields["scores"].as_array().unwrap();
    assert_eq!(top.len(), 64);
    assert_eq!(top[0], json!(0.9998));
    assert_eq!(fields["score_keys"][0], json!(4999));
    assert_eq!(fields["score_keys"].as_array().unwrap().len(), 64);
    assert_eq!(fields["truncated"], json!(true));
}

#[test]
fn an_error_record_for_08g_has_the_code_the_length_and_the_digest_when_keyed() {
    let keys = private_tempdir();
    let key = StoreKey::at(&keys.path().join("store.key")).unwrap();
    let q = "What is 2 + 2?";
    let tmp = private_tempdir();
    let log = ServeLog::in_dir(tmp.path().join("serve-log"));
    log.append(&error_record("store", q, Some(&key), 64))
        .unwrap();
    log.append(&error_record("store", q, None, 64)).unwrap();
    log.append(&error_record("input", &"x".repeat(65), Some(&key), 64))
        .unwrap();
    let text = std::fs::read_to_string(log.live_path()).unwrap();
    let recs: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(recs[0]["outcome"], json!("error"));
    assert_eq!(recs[0]["reason"], json!("store"));
    assert_eq!(recs[0]["question_bytes"], json!(q.len()));
    assert_eq!(
        recs[0]["question_digest"],
        json!(key.question_digest(q.as_bytes()))
    );
    assert!(recs[1].get("question_digest").is_none());
    assert!(
        recs[2].get("question_digest").is_none(),
        "oversized: not hashed"
    );
    assert_eq!(recs[2]["question_bytes"], json!(65));
}

#[test]
fn every_error_and_open_refusal_has_a_kebab_case_code() {
    let e = ServeError::Busy;
    assert_eq!(e.code(), "busy");
    assert_eq!(ServeError::Input { problems: vec![] }.code(), "input");
    assert_eq!(OpenError::TargetMismatch.code(), "target-mismatch");
}

/// The 08e2 addition to F1: a refused T call is reported at what the guard settled for it
/// (the refusal's usage), not at the estimate the cache path's cap still charges.
#[tokio::test]
async fn a_refused_extraction_is_reported_at_the_guards_settlement() {
    let fake = Arc::new(FakeTransport::new());
    let dir = private_tempdir();
    let s = session(apples(), &paid_client(&fake, &dir, 5_000_000));
    let refusal = reply_blocks(T_MODEL, json!([{"type": "text", "text": ""}]), "refusal");
    fake.push_raw(refusal);
    fake.push_raw(priced_reply(S_MODEL, "The answer is 11.", 100, 50));
    let served = s.serve(REWORDED).await.unwrap();
    assert_eq!(source(&served).fallback.reason, Reason::ExtractionError);
    let t = price(T_MODEL, 100, 50);
    assert_eq!(served.role_cost.target, t);
    assert_eq!(served.cost, t.saturating_add(price(S_MODEL, 100, 50)));
    let reason = Some("extraction-error");
    assert_record(
        &s,
        "fallback",
        reason,
        Some(t),
        Some(price(S_MODEL, 100, 50)),
    );
}

/// The size check comes first, on the raw input (manager, from 08g's Codex spec review): an
/// oversized all-whitespace question is refused for its size alone, not its blankness, so
/// nothing is trimmed or scanned before the length is known.
#[tokio::test]
async fn an_oversized_blank_question_is_refused_for_its_size_alone() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = env(&client, roomy());
    e.config.max_query_bytes = 64;
    let s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    let q = " \n\t".repeat(30);
    match s.serve(&q).await {
        Err(ServeError::Input { problems }) => {
            assert_eq!(
                problems,
                [format!("the question is {} bytes, over 64", q.len())]
            );
        }
        r => panic!("{r:?}"),
    }
    // Within the cap, blank is still refused for its blankness.
    match s.serve("  \n ").await {
        Err(ServeError::Input { problems }) => {
            assert_eq!(problems, ["the question is empty"]);
        }
        r => panic!("{r:?}"),
    }
    assert_eq!(fake.calls(), 0);
}

/// Pins today's behaviour (manager, 08f2 r1b point b): with raw logging on, a question with a
/// backslash (LaTeX) loses its raw part to the client's `may_contain_secret`, which treats
/// non-JSON text with a backslash as a possible secret. 08g adds an arc-llm scan without that
/// verdict; 08f2 switches to it after 08g merges (PR follow-up), and this test then flips.
#[tokio::test]
async fn a_raw_question_with_a_backslash_loses_its_raw_part_today() {
    // A client with its own key, as a live one has (the backslash verdict is in that scan).
    let fake = Arc::new(FakeTransport::new());
    let own = "zq-own-credential-0123456789abcdefXYZ";
    let client = LlmClient::fake_with_test_key(RoleConfigs::defaults(), Arc::clone(&fake), own);
    let client = Arc::new(client);
    let mut e = env(&client, roomy());
    let tmp = logging(&mut e);
    e.log.as_mut().unwrap().raw = true;
    let mut s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    s.keep = tmp;
    fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
    s.serve(r"What is the capital of France, \frac{1}{2}?")
        .await
        .unwrap();
    let rec = record_of(&s, "fallback", Some("below-threshold"));
    assert_eq!(rec["secret_dropped"], json!("raw"), "{rec}");
    assert!(rec.get("raw").is_none(), "{rec}");
    assert!(!rec.to_string().contains("frac"), "{rec}");
    // The same client keeps the raw part of a question without a backslash.
    fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
    s.serve(UNRELATED).await.unwrap();
    let rec = record_of(&s, "fallback", Some("below-threshold"));
    assert!(rec.get("secret_dropped").is_none(), "{rec}");
    assert_eq!(rec["raw"]["question"], json!(UNRELATED), "{rec}");
}

/// Codex r1b #1: a scan the caller gave the log survives the session adding the client's own:
/// either one drops the raw part.
#[tokio::test]
async fn a_callers_own_scan_survives_the_clients() {
    const CALLER: &str = "zq-callers-token-0123456789abcdefXYZ";
    let own = "zq-own-credential-0123456789abcdefXYZ";
    let fake = Arc::new(FakeTransport::new());
    let client = LlmClient::fake_with_test_key(RoleConfigs::defaults(), Arc::clone(&fake), own);
    let client = Arc::new(client);
    let mut e = env(&client, roomy());
    let tmp = logging(&mut e);
    let l = e.log.as_mut().unwrap();
    l.raw = true;
    l.log = l.log.clone().with_secret_scan(|s| s.contains(CALLER));
    let mut s = session_built_by(apples(), e, &provenance(&client, Some(S_MODEL))).unwrap();
    s.keep = tmp;
    for (secret, word) in [(CALLER, "callers-token"), (own, "own-credential")] {
        fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
        s.serve(&format!("What is the capital of {secret}?"))
            .await
            .unwrap();
        let rec = record_of(&s, "fallback", Some("below-threshold"));
        assert_eq!(rec["secret_dropped"], json!("raw"), "{word}: {rec}");
        assert!(!rec.to_string().contains(word), "{rec}");
    }
}

/// Codex r1b #10: an embedding failure keeps IS1's time; IS1's numbers stay absent.
#[tokio::test]
async fn an_embedding_failure_records_is1_time() {
    let fake = Arc::new(FakeTransport::new());
    let s = raw_session(apples(), &fake, false);
    let r = s.serve("a zero-norm question").await;
    assert!(matches!(r, Err(ServeError::Embed(_))), "{r:?}");
    let rec = record_of(&s, "error", Some("embed"));
    assert!(rec["ms"].get("is1").is_some(), "{rec}");
    for absent in ["scores", "best", "margin"] {
        assert!(rec.get(absent).is_none(), "{absent}: {rec}");
    }
    assert_eq!(fake.calls(), 0);
}

/// Codex r1b #7: the session binds its log to the directory's absolute path at open, so a
/// later change of the working directory cannot move the log after the store check.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relative_log_directory_is_bound_absolute_at_open() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = opened::opened_env(&client, roomy());
    let rel = Path::new("target-08f2-relative-serve-log");
    e.log = Some(LogSetting {
        log: ServeLog::in_dir(rel),
        raw: false,
    });
    let (_signed, s) = opened::open_with(apples(), e, false).await;
    let s = s.unwrap();
    let dir = s.s.log.as_ref().unwrap().log.dir().to_owned();
    assert!(dir.is_absolute(), "{dir:?}");
    assert_eq!(dir, std::env::current_dir().unwrap().join(rel));
    assert!(!dir.exists(), "opening writes nothing");
}

/// Codex r1b #11: the scores keep registration order (not sorted) up to 4,096 keys.
#[test]
fn scores_keep_registration_order() {
    let fields = scores_fields(&[0.2, 0.9, 0.1, 0.5]);
    assert_eq!(fields, vec![("scores", json!([0.2, 0.9, 0.1, 0.5]))]);
}
