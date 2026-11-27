//! 08f2: the serve record (spec 08f, F1, F2, F4 and the 08f2 bullet): the fields of a hit, a
//! fallback and an error through a whole serve, raw text only with the setting, the secret
//! gate through a whole serve, the oversized question, the log's result beside the serve's,
//! the store refused at open, the per-key scores and the error record for 08g.

use super::opened::{self, private_tempdir};
use super::*;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;

use crate::StorePathError;
use crate::flow::{Matching, Trace};
use crate::record::{Context, error_record, scores_fields, serve_record};
use crate::select::Score;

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

// ---- 08f2 r3, fix round 1 ----

/// Every record in `log`.
fn read_all(log: &ServeLog) -> Vec<Value> {
    std::fs::read_to_string(log.live_path())
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// A session's contribution to a crafted record: no key, min score 0.8, min margin 0.1.
fn context() -> Context<'static> {
    Context {
        key: None,
        profile: "p",
        min_score: 0.8,
        min_margin: 0.1,
        t_model: T_MODEL,
        raw: false,
    }
}

/// `trace`'s record (an error result) as the writer stores it and a reader parses it back.
fn written(trace: &Trace) -> Value {
    let rec = serve_record(&context(), "q?", trace, &Err(ServeError::Busy));
    let tmp = private_tempdir();
    let log = ServeLog::in_dir(tmp.path().join("serve-log"));
    log.append(&rec).unwrap();
    read_all(&log).pop().unwrap()
}

/// A10 (tests M1): an error after IS1 keeps IS1's numbers in the record (08f2: "an error
/// result keeps IS1's numbers when IS1 ran").
#[tokio::test]
async fn an_error_after_is1_keeps_is1_numbers_in_the_record() {
    let (r, _calls, rec) = serve_with_run_headroom(-1).await;
    assert!(r.is_err());
    assert_eq!(rec["outcome"], json!("error"), "{rec}");
    assert_eq!(rec["scores"], json!([1.0, 1.0]), "{rec}");
    assert_eq!(rec["best"], json!({"entry": 0, "score": 1.0}), "{rec}");
    assert_eq!(rec["root"], json!("add two numbers"), "{rec}");
}

/// A8, A11 (Codex M7, tests m5): the runner-up and the margin are written when present, each
/// with its own value; the three decision numbers keep full precision, only the per-key
/// scores are rounded to 4 places.
#[test]
fn runner_up_and_margin_are_written_when_present() {
    let trace = Trace {
        matching: Some(Matching {
            best: Some(Score {
                entry: 2,
                score: 0.912_34,
            }),
            runner_up: Some(Score {
                entry: 0,
                score: 0.701_11,
            }),
            margin: Some(0.211_23),
        }),
        scores: vec![0.701_11, 0.5, 0.912_34],
        ..Trace::default()
    };
    let rec = written(&trace);
    assert_eq!(rec["best"], json!({"entry": 2, "score": 0.91234}), "{rec}");
    assert_eq!(
        rec["runner_up"],
        json!({"entry": 0, "score": 0.70111}),
        "{rec}"
    );
    assert_eq!(rec["margin"], json!(0.21123), "{rec}");
    assert_eq!(rec["scores"], json!([0.7011, 0.5, 0.9123]), "{rec}");
}

/// A8 (Codex M7): a best score just under the threshold (beyond the tolerance), which IS1
/// refuses, is logged under the logged threshold: the record explains the refusal.
#[test]
fn below_threshold_record_preserves_decision_score() {
    let best = 0.799_96_f32;
    assert!(!arc_core::meets_threshold(best, 0.8), "IS1 refuses it");
    let trace = Trace {
        matching: Some(Matching {
            best: Some(Score {
                entry: 0,
                score: best,
            }),
            runner_up: Some(Score {
                entry: 1,
                score: 0.699_96,
            }),
            margin: Some(0.099_996),
        }),
        scores: vec![best, 0.699_96],
        ..Trace::default()
    };
    let rec = written(&trace);
    let logged = rec["best"]["score"].as_f64().unwrap();
    let min_score = rec["calibration"]["min_score"].as_f64().unwrap();
    assert!(logged < min_score, "{rec}");
    let margin = rec["margin"].as_f64().unwrap();
    let min_margin = rec["calibration"]["min_margin"].as_f64().unwrap();
    assert!(margin < min_margin, "{rec}");
}

/// A11 (tests m6): `error_record` digests a question of exactly `max_query_bytes`, never a
/// blank one.
#[test]
fn an_error_record_digests_at_the_cap_and_not_a_blank_question() {
    let keys = private_tempdir();
    let key = StoreKey::at(&keys.path().join("store.key")).unwrap();
    let tmp = private_tempdir();
    let log = ServeLog::in_dir(tmp.path().join("serve-log"));
    let at_cap = "x".repeat(64);
    log.append(&error_record("store", &at_cap, Some(&key), 64))
        .unwrap();
    log.append(&error_record("store", "  \n ", Some(&key), 64))
        .unwrap();
    let recs = read_all(&log);
    assert_eq!(
        recs[0]["question_digest"],
        json!(key.question_digest(at_cap.as_bytes())),
        "{}",
        recs[0]
    );
    assert!(recs[1].get("question_digest").is_none(), "{}", recs[1]);
}

/// A11 (tests m5): T's verdict `uncertain` is logged as such (not `different`).
#[tokio::test]
async fn an_uncertain_verdict_is_logged_uncertain() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    let q = "Tom has 7 apples and buys 4 more. How many apples did he buy?";
    let t = [extraction(json!([7, 4])), verdict(true, &["x"])];
    fallback_on(&s, &fake, q, &t).await;
    let rec = s.record();
    assert_eq!(rec["reason"], json!("equivalence-uncertain"), "{rec}");
    assert_eq!(rec["equivalence"], json!("uncertain"), "{rec}");
    assert_eq!(rec["fast_accept"], json!(false), "{rec}");
}

/// A11 (tests m5): a value that failed D3 has no `d4` (D4 never ran on it): absent, never
/// substituted.
#[tokio::test]
async fn a_d3_failure_has_no_d4_field() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    fallback_on(&s, &fake, REWORDED, &[extraction(json!([-7, 4]))]).await;
    let rec = s.record();
    let first = &rec["values"][0];
    assert_eq!(first["d3"], json!(false), "{rec}");
    assert!(first.get("d4").is_none(), "{rec}");
}

/// A5 (Codex B4): per value the record logs the kind of the value T extracted (F1), so a
/// value-type refusal shows what came back: text in an integer slot.
#[tokio::test]
async fn a_value_type_fallback_logs_the_extracted_values_kind() {
    let fake = Arc::new(FakeTransport::new());
    let s = session(apples(), &free_client(&fake));
    let got = fallback_on(&s, &fake, REWORDED, &[extraction(json!(["seven", 4]))]).await;
    assert_eq!(got.0, Reason::ValueType);
    let rec = s.record();
    assert_eq!(rec["values"][0]["kind"], json!("text"), "{rec}");
    assert_eq!(rec["values"][0]["d3"], json!(false), "{rec}");
    // A number with a fractional part is a number; booleans, lists and records have theirs.
    for (value, kind) in [
        (json!(4), json!("integer")),
        (json!(4.0), json!("integer")),
        (json!(2.5), json!("number")),
        (json!(true), json!("boolean")),
        (json!([1, 2]), json!("integer")),
        (json!([1, 2.5]), json!("number")),
        (json!({"a": "x", "b": 2}), json!("mixed")),
        (json!(9_007_199_254_740_992_i64), json!("integer")),
        (json!(-9_007_199_254_740_992_i64), json!("integer")),
        (json!(9_007_199_254_740_993_i64), json!("number")),
        (json!(-9_007_199_254_740_993_i64), json!("number")),
        (json!(9_007_199_254_740_993_u64), json!("number")),
    ] {
        let got = crate::record::observed_kind(&value).map(|k| serde_json::to_value(k).unwrap());
        assert_eq!(got, Some(kind), "{value}");
    }
    for absent in [json!(null), json!([]), json!([1, null])] {
        assert_eq!(crate::record::observed_kind(&absent), None, "{absent}");
    }
}

/// A11 (tests m5): a fast accept times no equivalence step and logs no verdict.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fast_accept_has_no_equivalence_time() {
    let fake = Arc::new(FakeTransport::new());
    let number = contract(Kind::Number, Shape::Scalar, Some(0), None);
    let (_store, s) = opened::opened(pen(number, "the half"), &free_client(&fake)).await;
    fake.push_raw(extraction(json!([7])));
    s.serve("A pen costs 7 dollars. What is half the price?")
        .await
        .unwrap();
    let rec = s.record();
    assert_eq!(rec["fast_accept"], json!(true), "{rec}");
    assert!(rec["ms"].get("equivalence").is_none(), "{rec}");
    assert!(rec.get("equivalence").is_none(), "{rec}");
}

/// A11 (tests m7): each exec fault's class, not only the trap's.
#[test]
fn each_exec_fault_has_its_class() {
    use arc_build::HostFault;
    use arc_host::ExecError;

    use crate::check::FaultClass;
    use crate::run::fault_class;
    let class = |e: ExecError| fault_class(&HostFault::Exec(e));
    assert_eq!(class(ExecError::OutOfFuel), FaultClass::Fuel);
    assert_eq!(class(ExecError::Timeout), FaultClass::Time);
    assert_eq!(
        class(ExecError::ResourceLimit("memory")),
        FaultClass::ResourceLimit
    );
    assert_eq!(class(ExecError::Trap(String::new())), FaultClass::Trap);
    assert_eq!(
        class(ExecError::Instantiate(String::new())),
        FaultClass::Instantiate
    );
    assert_eq!(class(ExecError::Guest(String::new())), FaultClass::Exec);
}

/// A key text `key <k>` scores `(10 + 37k mod 66) / 100` against any other text (in 0.10 to
/// 0.75, never monotonic in `k`); any other text is the first axis.
#[derive(Debug)]
struct Graded;

/// The score [`Graded`] gives key `k`.
fn graded(k: usize) -> f64 {
    let hundredths = 10 + (k * 37) % 66;
    f64::from(u32::try_from(hundredths).unwrap()) / 100.0
}

impl Embedder for Graded {
    fn dim(&self) -> usize {
        3
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        (texts.iter())
            .map(|t| {
                let v = match t.strip_prefix("key ") {
                    Some(k) => {
                        #[allow(clippy::cast_possible_truncation, reason = "test scores")]
                        let s = graded(k.parse().unwrap()) as f32;
                        vec![s, (1.0 - s * s).sqrt(), 0.0]
                    }
                    None => vec![1.0, 0.0, 0.0],
                };
                Embedding::from_unit(v)
            })
            .collect()
    }
}

/// A9 (Codex M8, spec m2): a 33-entry cache (66 keys) served once: the JSONL line holds all
/// 66 scores, in registration order, at 4 places, through the whole serve and the writer.
#[tokio::test]
async fn a_33_entry_serve_logs_all_66_scores_in_registration_order() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let built = provenance(&client, Some(S_MODEL));
    let keys = |record: Arc<EntryRecord>, _seed: String| {
        let mut entries = DescriptionRegistry::new(Arc::new(Graded), 0.5).unwrap();
        for j in 0..33 {
            // Each pair its own entry: IS1 groups keys by template.
            let mut entry = (*record).clone();
            entry.template = format!("template {j}");
            let entry = Arc::new(entry);
            entries
                .register(format!("key {}", 2 * j), Arc::clone(&entry))
                .unwrap();
            entries
                .register(format!("key {}", 2 * j + 1), entry)
                .unwrap();
        }
        entries
    };
    let s = build_session_keyed(apples(), env(&client, roomy()), &built, true, keys).unwrap();
    fake.push_raw(s_reply("The answer is Paris.", "end_turn"));
    s.serve(UNRELATED).await.unwrap();
    let rec = record_of(&s, "fallback", Some("below-threshold"));
    let want: Vec<Value> = (0..66).map(|k| json!(graded(k))).collect();
    assert_eq!(rec["scores"], Value::Array(want), "{rec}");
    assert!(rec.get("truncated").is_none(), "{rec}");
    // 33 entries: the best is key 41's (entry 20, 0.75), the runner-up key 16's (entry 8,
    // 0.74).
    assert_eq!(rec["best"]["entry"], json!(20), "{rec}");
    assert_eq!(rec["runner_up"]["entry"], json!(8), "{rec}");
    let near = |v: &Value, x: f64| (v.as_f64().unwrap() - x).abs() < 1e-6;
    assert!(near(&rec["best"]["score"], 0.75), "{rec}");
    assert!(near(&rec["runner_up"]["score"], 0.74), "{rec}");
    assert!(near(&rec["margin"], 0.01), "{rec}");
}

/// `apples`' signed cache built by `client`'s roles (S declared, no primitives) on `e`.
fn signed_on(client: &Arc<LlmClient>, e: &ServeEnv) -> opened::Signed {
    let built = Provenance::new(Some(S_MODEL), client, client, &identity(), false).unwrap();
    opened::signed(apples(), e, &built)
}

/// A4 (Codex B2), C8 (tests r2 n1): a relative store is bound to its absolute path against
/// the working directory at open, beside the log, so the store checked against the log is the
/// one loaded and served. The working directory given is the test's own temporary root, so
/// nothing is created in the crate directory; the store exists only there, so the open also
/// shows the load used the bound path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_relative_store_is_bound_absolute_at_open() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let mut e = opened::opened_env(&client, roomy());
    let signed = signed_on(&client, &e);
    let root = private_tempdir();
    // Private (the loader refuses a group-writable store under umask 002) and uniquely
    // named, so no file in the process's working directory can share its name.
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    let child = builder.prefix("store-").tempdir_in(root.path()).unwrap();
    let rel = PathBuf::from(child.path().file_name().unwrap());
    for file in std::fs::read_dir(signed.store.dir()).unwrap() {
        let file = file.unwrap();
        std::fs::copy(file.path(), child.path().join(file.file_name())).unwrap();
    }
    assert!(!rel.exists(), "no such store under the working directory");
    let store = CacheStore::new(&rel, signed.store.key().clone());
    let tmp = logging(&mut e);
    let cwd = root.path().to_owned();
    let s = ServeSession::open_in(store, e, |_| None, move || Ok(cwd))
        .await
        .unwrap();
    assert_eq!(s.store_dir, child.path());
    drop(tmp);
}

// ---- 08f2 r4, round-2 cleanup ----

/// C2 (Codex r2 M2): an empty log directory or store path names no directory; joined to the
/// working directory it would silently select it, so open refuses either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_rejects_empty_log_and_store_paths() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let signed = signed_on(&client, &opened::opened_env(&client, roomy()));
    // Control: the same store and a real log open.
    let mut e = opened::opened_env(&client, roomy());
    let tmp = logging(&mut e);
    ServeSession::open(signed.store.clone(), e, |_| None)
        .await
        .unwrap();
    // An empty log directory.
    let mut e = opened::opened_env(&client, roomy());
    e.log = Some(LogSetting {
        log: ServeLog::in_dir(""),
        raw: false,
    });
    let err = ServeSession::open(signed.store.clone(), e, |_| None)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            OpenError::LogStore(StorePathError::Empty {
                which: "log directory"
            })
        ),
        "{err:?}"
    );
    // An empty store path.
    let mut e = opened::opened_env(&client, roomy());
    let tmp2 = logging(&mut e);
    let store = CacheStore::new("", signed.store.key().clone());
    let err = ServeSession::open(store, e, |_| None).await.unwrap_err();
    assert!(
        matches!(
            err,
            OpenError::LogStore(StorePathError::Empty { which: "store" })
        ),
        "{err:?}"
    );
    drop((tmp, tmp2));
}

/// C3 (Codex r2 M3): an empty row of a table contributes no leaves, so the kind observed in
/// the other rows is logged beside the row's D3 refusal.
#[test]
fn empty_table_row_preserves_observed_leaf_kind() {
    use crate::check::ValueCheck;
    let kind = |v: Value| crate::record::observed_kind(&v);
    assert_eq!(kind(json!([[1], []])), Some(Kind::Integer));
    assert_eq!(kind(json!([[], [2.5]])), Some(Kind::Number));
    assert_eq!(kind(json!({"a": [], "b": "x"})), Some(Kind::Text));
    // Nothing observed at all, or a null leaf anywhere: absent.
    assert_eq!(kind(json!([[], []])), None);
    assert_eq!(kind(json!([[1], [], [null]])), None);
    let trace = Trace {
        values: Some(json!([[[1], []]])),
        value_checks: vec![ValueCheck {
            d3: false,
            d4: None,
        }],
        ..Trace::default()
    };
    let rec = written(&trace);
    assert_eq!(rec["values"][0]["kind"], json!("integer"), "{rec}");
    assert_eq!(rec["values"][0]["d3"], json!(false), "{rec}");
}

/// C7 (tests r2 m1): a JSON integer above `i64::MAX` (`serde_json`'s u64 arm) is over 2^53: a
/// number, not an integer.
#[test]
fn a_u64_above_i64_max_is_a_number() {
    let kind = |v: Value| crate::record::observed_kind(&v);
    assert_eq!(kind(json!(u64::MAX)), Some(Kind::Number));
    assert_eq!(
        kind(json!(9_223_372_036_854_775_808_u64)),
        Some(Kind::Number)
    );
}

/// C7 (tests r2 m2): an answer-kind refusal is logged as `answer_check` `answer-kind`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_kind_refusal_logs_its_answer_check() {
    let fake = Arc::new(FakeTransport::new());
    let small = contract(Kind::Integer, Shape::Scalar, Some(0), Some(10));
    let f = apples_with(small, "the sum of the numbers");
    let (_store, s) = opened::opened(f, &free_client(&fake)).await;
    let t = [extraction(json!([7, 4]))];
    let reason = fallback_on(&s, &fake, REWORDED, &t).await.0;
    assert_eq!(reason, Reason::AnswerKind);
    let rec = s.record();
    assert_eq!(rec["answer_check"], json!("answer-kind"), "{rec}");
}

/// C6 (rust r2 n1): when the working directory cannot be read, the error names the path that
/// needed it: the relative log directory beside an absolute store, the relative store beside
/// an absolute log directory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cwd_failure_names_the_relative_path() {
    let fake = Arc::new(FakeTransport::new());
    let client = free_client(&fake);
    let signed = signed_on(&client, &opened::opened_env(&client, roomy()));
    let gone = || Err(std::io::Error::other("no working directory"));
    let unresolved = |r: Result<ServeSession, OpenError>| match r.unwrap_err() {
        OpenError::LogStore(StorePathError::Unresolved { path, .. }) => path,
        other => panic!("{other:?}"),
    };
    // A relative log directory, an absolute store.
    let mut e = opened::opened_env(&client, roomy());
    e.log = Some(LogSetting {
        log: ServeLog::in_dir("relative-serve-log"),
        raw: false,
    });
    let r = ServeSession::open_in(signed.store.clone(), e, |_| None, gone).await;
    assert_eq!(unresolved(r), Path::new("relative-serve-log"));
    // A relative store, an absolute log directory.
    let mut e = opened::opened_env(&client, roomy());
    let tmp = logging(&mut e);
    let store = CacheStore::new("relative-store", signed.store.key().clone());
    let r = ServeSession::open_in(store, e, |_| None, gone).await;
    assert_eq!(unresolved(r), Path::new("relative-store"));
    drop(tmp);
}

/// C8 (A11 partial, tests m7): each non-exec host fault's class.
#[tokio::test]
async fn each_non_exec_fault_has_its_class() {
    use arc_build::HostFault;
    use arc_host::HostError;

    use crate::check::FaultClass;
    use crate::run::fault_class;
    let host = || HostError::InvalidComponent;
    assert_eq!(fault_class(&HostFault::Build(host())), FaultClass::Build);
    let registry = arc_core::RegistryError::Duplicate {
        description: String::new(),
    };
    let registry = HostFault::Registry(registry);
    assert_eq!(fault_class(&registry), FaultClass::Registry);
    let narration = HostFault::Narration(arc_build::NarrationError::Internal);
    assert_eq!(fault_class(&narration), FaultClass::Narration);
    let context = arc_core::ContextError::NotFound {
        query: String::new(),
    };
    let context = HostFault::Context(context);
    assert_eq!(fault_class(&context), FaultClass::Context);
    let task = tokio::spawn(std::future::pending::<()>());
    task.abort();
    let join = task.await.unwrap_err();
    assert_eq!(fault_class(&HostFault::Task(join)), FaultClass::Task);
    let environment = HostFault::Environment {
        candidate: Box::new(host()),
        probe: Box::new(host()),
    };
    assert_eq!(fault_class(&environment), FaultClass::Host);
}
