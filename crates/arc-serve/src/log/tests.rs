//! The serve log's store (M5/08f1, D67 e part 1): F1's location, F2's secret gate, F3's
//! retention, file checks and concurrency, F4's store-path function.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::{
    LIVE_FILE, LOCK_WAIT, LogError, LogProblem, LogRecord, MAX_LOG_FILE_BYTES, MAX_RECORD_BYTES,
    ROTATED_FILE, SCORES_FIELD, SecretDropped, ServeLog, StorePathError, check_store_path,
};

/// A temp directory with a private `reasoning-cache` parent (as D45 wants) and the log
/// directory path under it (not created).
fn setup() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("reasoning-cache");
    fs::create_dir(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = parent.join("serve-log");
    (tmp, dir)
}

fn record(outcome: &str) -> LogRecord {
    LogRecord::at(1_700_000_000, outcome, Some("below-threshold"))
}

fn lines(path: &Path) -> Vec<Value> {
    let text = fs::read_to_string(path).unwrap_or_default();
    assert!(text.is_empty() || text.ends_with('\n'), "{text:?}");
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().mode() & 0o7777
}

fn unsafe_problem(e: &LogError) -> Option<(PathBuf, LogProblem)> {
    match e {
        LogError::Unsafe { path, problem } => Some((path.clone(), *problem)),
        _ => None,
    }
}

// F1: location.

/// The production log is `<state dir>/reasoning-cache/serve-log/serve.jsonl` (D18, D45's
/// base), with no environment override; finding it creates nothing.
#[test]
fn user_location_is_the_state_dir() {
    let base = dirs::state_dir().or_else(dirs::data_dir).unwrap();
    let log = ServeLog::user().unwrap();
    assert_eq!(log.dir(), base.join("reasoning-cache").join("serve-log"));
    assert_eq!(log.live_path(), log.dir().join("serve.jsonl"));
    assert_eq!(log.rotated_path(), log.dir().join("serve.1.jsonl"));
    assert_eq!(LIVE_FILE, "serve.jsonl");
    assert_eq!(ROTATED_FILE, "serve.1.jsonl");
}

/// One append writes one complete line: the reserved keys, the fields, the raw part under
/// `raw`, and no marks when nothing was dropped or cut.
#[test]
fn append_writes_one_line() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = LogRecord::at(42, "fallback", Some("no-entry"));
    r.insert("question_bytes", json!(14));
    r.insert("model_t", json!("claude-haiku"));
    r.insert_raw("question", json!("What is 2 + 2?"));
    let w = log.append(&r).unwrap();
    assert_eq!(w.secret_dropped, None);
    assert_eq!(w.cut, Vec::<String>::new());
    assert!(!w.rotated);
    let got = lines(&log.live_path());
    assert_eq!(got.len(), 1);
    assert_eq!(
        got[0],
        json!({"time": 42, "outcome": "fallback", "reason": "no-entry", "question_bytes": 14,
               "model_t": "claude-haiku", "raw": {"question": "What is 2 + 2?"}})
    );
    // A hit has no reason; an empty raw part writes no `raw` key.
    log.append(&LogRecord::at(43, "hit", None)).unwrap();
    let got = lines(&log.live_path());
    assert_eq!(got[1], json!({"time": 43, "outcome": "hit"}));
}

/// `LogRecord::new` stamps the current UTC time in seconds.
#[test]
fn new_stamps_now() {
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let r = LogRecord::new("hit", None);
    assert!(r.time() >= before && r.time() <= before + 5);
}

/// The record's shape is checked: the reserved keys and the writer's marks cannot be fields,
/// codes are kebab-case and short, field names are short `[a-z0-9_]`, and there are at most
/// `MAX_FIELDS` of each part. Nothing is written for a refused record.
#[test]
fn malformed_records_are_refused() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let invalid = |r: &LogRecord| matches!(log.append(r), Err(LogError::InvalidRecord(_)));
    for key in ["time", "outcome", "reason", "raw", "secret_dropped", "cut"] {
        let mut r = record("fallback");
        r.insert(key, json!(1));
        assert!(invalid(&r), "{key}");
        let mut r = record("fallback");
        r.insert_raw(key, json!(1));
        assert!(!invalid(&r), "raw key {key} is fine inside `raw`");
    }
    for key in ["", "Has-Upper", "dash-ed", &"k".repeat(65)] {
        let mut r = record("fallback");
        r.insert(key, json!(1));
        assert!(invalid(&r), "{key:?}");
        let mut r = record("fallback");
        r.insert_raw(key, json!(1));
        assert!(invalid(&r), "raw {key:?}");
    }
    assert!(invalid(&LogRecord::at(1, "Hit", None)));
    assert!(invalid(&LogRecord::at(1, "", None)));
    assert!(invalid(&LogRecord::at(1, &"a".repeat(65), None)));
    assert!(invalid(&LogRecord::at(1, "hit", Some("no entry"))));
    let mut many = record("fallback");
    for i in 0..=super::MAX_FIELDS {
        many.insert(format!("f{i}"), json!(i));
    }
    assert!(invalid(&many));
    let mut many_raw = record("fallback");
    for i in 0..=super::MAX_FIELDS {
        many_raw.insert_raw(format!("f{i}"), json!(i));
    }
    assert!(invalid(&many_raw));
    // Only the six records with reserved names inside `raw` were written.
    assert_eq!(lines(&log.live_path()).len(), 6);
}

// F2: the secret gate.

/// A secret in the raw part drops the raw part and says so; the non-raw fields stay.
#[test]
fn secret_in_raw_drops_raw() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    for secret in [
        "my key is sk-ant-api03-AAAA",
        "header X-API-KEY: 1",
        "SK-ANT-upper",
        "token hf_AbCdEfGhIjKlMnOpQrStUvWxYz012345",
    ] {
        // In a key of a nested object too.
        let mut r = record("fallback");
        r.insert_raw("values", json!({"ok": {secret: 1}}));
        assert_eq!(
            log.append(&r).unwrap().secret_dropped,
            Some(SecretDropped::Raw)
        );
        let mut r = record("fallback");
        r.insert("question_bytes", json!(3));
        r.insert_raw("values", json!([1, {"deep": [secret]}]));
        let w = log.append(&r).unwrap();
        assert_eq!(w.secret_dropped, Some(SecretDropped::Raw), "{secret}");
        let last = lines(&log.live_path()).pop().unwrap();
        assert_eq!(
            last,
            json!({"time": 1_700_000_000, "outcome": "fallback", "reason": "below-threshold",
                   "question_bytes": 3, "secret_dropped": "raw"}),
            "{secret}"
        );
    }
}

/// A secret in the non-raw part (cache text, a model id) writes only `time`, `outcome`,
/// `reason` and the mark, raw part or not.
#[test]
fn secret_in_fields_writes_only_the_reserved_keys() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("hit");
    r.insert("template", json!({"text": "use sk-ant-xyz here"}));
    r.insert("question_bytes", json!(3));
    r.insert_raw("question", json!("fine"));
    let w = log.append(&r).unwrap();
    assert_eq!(w.secret_dropped, Some(SecretDropped::Fields));
    let last = lines(&log.live_path()).pop().unwrap();
    assert_eq!(
        last,
        json!({"time": 1_700_000_000, "outcome": "hit", "reason": "below-threshold",
               "secret_dropped": "fields"})
    );
    let text = fs::read_to_string(log.live_path()).unwrap();
    assert!(!text.to_ascii_lowercase().contains("sk-ant-"));
}

/// Text that only looks close to a credential is kept: a short `hf_` word, `sk-` alone.
#[test]
fn near_misses_are_kept() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    r.insert("template", json!("hf_short and sk-other and x-api"));
    r.insert_raw("question", json!("the hf_ prefix"));
    let w = log.append(&r).unwrap();
    assert_eq!(w.secret_dropped, None);
}

/// A caller-supplied scan (a live client's own key, `LlmClient::may_contain_secret`) is
/// applied too.
#[test]
fn extra_scan_is_applied() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir).with_secret_scan(|s: &str| s.contains("hunter2"));
    let mut r = record("fallback");
    r.insert_raw("question", json!("password hunter2"));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Raw)
    );
    let mut r = record("fallback");
    r.insert("template", json!("hunter2"));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Fields)
    );
}

// F3: cutting a record over 64 KiB.

fn line_len(path: &Path) -> Vec<usize> {
    let text = fs::read_to_string(path).unwrap();
    text.split_inclusive('\n').map(str::len).collect()
}

/// Over 64 KiB, the raw part goes first, and alone when that is enough.
#[test]
fn cut_drops_raw_first() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    r.insert("template", json!("t".repeat(1000)));
    r.insert_raw("question", json!("q".repeat(70_000)));
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["raw"]);
    let last = lines(&log.live_path()).pop().unwrap();
    assert_eq!(last["template"], json!("t".repeat(1000)));
    assert!(last.get("raw").is_none());
    assert_eq!(last["cut"], json!(["raw"]));
}

/// Then the longest other strings and arrays are shortened (never cut mid-character), the
/// per-key scores last; the line is exactly within the cap and lists what was cut.
#[test]
fn cut_shortens_longest_fields_then_scores() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let scores = json!(vec![0.123_456_f64; 4096]); // ~37 KB
    // The longest string is shortened.
    let mut r = record("fallback");
    r.insert("small", json!("keep me"));
    r.insert("template", json!("é".repeat(30_000))); // 60,000 bytes
    r.insert("diffs", json!(vec!["x".repeat(100); 30])); // ~3 KB
    r.insert(SCORES_FIELD, scores.clone());
    r.insert_raw("question", json!("q"));
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["raw", "template"]);
    let last = lines(&log.live_path()).pop().unwrap();
    let len = *line_len(&log.live_path()).last().unwrap();
    assert!(
        len <= MAX_RECORD_BYTES && len > MAX_RECORD_BYTES - 100,
        "{len}"
    );
    assert_eq!(last["small"], json!("keep me"));
    assert_eq!(last["cut"], json!(["raw", "template"]));
    let template = last["template"].as_str().unwrap();
    assert!(template.chars().all(|c| c == 'é'));
    assert!(!template.is_empty() && template.len() < 60_000);
    assert_eq!(last["diffs"], json!(vec!["x".repeat(100); 30]));
    assert_eq!(last[SCORES_FIELD], scores);

    // The longest array is shortened to a prefix; the scores stay whole.
    let mut r = record("fallback");
    let diffs: Vec<String> = (0..300)
        .map(|i| format!("{i:03}{}", "x".repeat(200)))
        .collect();
    r.insert("diffs", json!(diffs)); // ~62 KB
    r.insert("template", json!("t".repeat(500)));
    r.insert(SCORES_FIELD, scores.clone());
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["diffs"]);
    let last = lines(&log.live_path()).pop().unwrap();
    let kept = last["diffs"].as_array().unwrap();
    assert!(!kept.is_empty() && kept.len() < 300);
    assert_eq!(kept[..], json!(diffs[..kept.len()]).as_array().unwrap()[..]);
    assert_eq!(last["template"], json!("t".repeat(500)));
    assert_eq!(last[SCORES_FIELD], scores);
}

/// When nothing else is left to shorten, the scores are shortened (their prefix kept).
#[test]
fn cut_reaches_scores_last() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    r.insert("n", json!(1));
    r.insert(SCORES_FIELD, json!((0..20_000).collect::<Vec<u32>>()));
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, [SCORES_FIELD]);
    let last = lines(&log.live_path()).pop().unwrap();
    let scores = last[SCORES_FIELD].as_array().unwrap();
    assert!(!scores.is_empty() && scores.len() < 20_000);
    for (i, s) in scores.iter().enumerate() {
        assert_eq!(s, &json!(i));
    }
    assert_eq!(last["n"], json!(1));
    assert!(*line_len(&log.live_path()).last().unwrap() <= MAX_RECORD_BYTES);
}

/// A field that can be neither shortened nor kept (a large object) is dropped and listed.
#[test]
fn cut_drops_what_it_cannot_shorten() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    let mut big = Map::new();
    for i in 0..2000 {
        big.insert(format!("k{i}"), json!("v".repeat(40)));
    }
    r.insert("values", Value::Object(big));
    r.insert("n", json!(1));
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["values"]);
    let last = lines(&log.live_path()).pop().unwrap();
    assert!(last.get("values").is_none());
    assert_eq!(last["n"], json!(1));
}

/// Many fields, every one big: the line still fits and stays one JSON object.
#[test]
fn cut_handles_many_big_fields() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    for i in 0..super::MAX_FIELDS {
        r.insert(
            format!("field_{i:03}_{}", "n".repeat(50)),
            json!("\u{1}".repeat(1000)),
        );
    }
    let w = log.append(&r).unwrap();
    assert_ne!(w.cut, Vec::<String>::new());
    let len = *line_len(&log.live_path()).last().unwrap();
    assert!(len <= MAX_RECORD_BYTES, "{len}");
    assert_eq!(lines(&log.live_path()).len(), 1);
}

// F3: retention.

/// A cap below one maximal record, or above 1 MiB, is refused.
#[test]
fn cap_bounds() {
    let (_tmp, dir) = setup();
    let below = ServeLog::in_dir(&dir).with_cap(MAX_RECORD_BYTES as u64 - 1);
    assert!(matches!(below, Err(LogError::CapOutOfRange { .. })));
    let above = ServeLog::in_dir(&dir).with_cap(MAX_LOG_FILE_BYTES + 1);
    assert!(matches!(above, Err(LogError::CapOutOfRange { .. })));
    ServeLog::in_dir(&dir)
        .with_cap(MAX_RECORD_BYTES as u64)
        .unwrap();
    ServeLog::in_dir(&dir).with_cap(MAX_LOG_FILE_BYTES).unwrap();
    assert_eq!(ServeLog::in_dir(&dir).cap(), MAX_LOG_FILE_BYTES);
}

/// After every append the live file is within the cap; an append that would pass it rotates
/// the live file to `serve.1.jsonl` first, replacing the old one; no record is split.
#[test]
fn rotation_keeps_the_cap() {
    let (_tmp, dir) = setup();
    let cap = MAX_RECORD_BYTES as u64;
    let log = ServeLog::in_dir(&dir).with_cap(cap).unwrap();
    let mut rotations = 0;
    let sizes = [
        10, 5000, 30_000, 20, 60_000, 1, 40_000, 40_000, 100, 65_000, 3,
    ];
    for (seq, size) in (0u64..).zip(sizes) {
        let mut r = record("fallback");
        r.insert("seq", json!(seq));
        r.insert("pad", json!("p".repeat(size)));
        let before_live = fs::metadata(log.live_path()).map_or(0, |m| m.len());
        let w = log.append(&r).unwrap();
        let after = fs::metadata(log.live_path()).unwrap().len();
        assert!(after <= cap, "{after}");
        if w.rotated {
            rotations += 1;
            assert!(before_live > 0);
            let rotated = lines(&log.rotated_path());
            assert_eq!(rotated.last().unwrap()["seq"], json!(seq - 1));
            assert_eq!(lines(&log.live_path()).len(), 1);
        }
        assert_eq!(lines(&log.live_path()).last().unwrap()["seq"], json!(seq));
    }
    assert!(rotations >= 4, "{rotations}");
    assert!(fs::metadata(log.rotated_path()).unwrap().len() <= cap);
}

/// The cap is inclusive: a line that brings the live file to exactly the cap is appended; the
/// next one rotates.
#[test]
fn rotation_boundary_is_inclusive() {
    let (_tmp, dir) = setup();
    let cap = MAX_RECORD_BYTES as u64;
    let log = ServeLog::in_dir(&dir).with_cap(cap).unwrap();
    let padded = |n: usize| {
        let mut r = record("fallback");
        r.insert("pad", json!("p".repeat(n)));
        r
    };
    log.append(&padded(100)).unwrap();
    let first = fs::metadata(log.live_path()).unwrap().len();
    assert_eq!(first, 177);
    let w = log.append(&padded(65_536 - 177 - 77)).unwrap();
    assert!(!w.rotated);
    assert_eq!(fs::metadata(log.live_path()).unwrap().len(), cap);
    assert!(log.append(&LogRecord::at(1, "hit", None)).unwrap().rotated);
    assert_eq!(fs::metadata(log.rotated_path()).unwrap().len(), cap);
}

/// A last line without its newline is never extended: the next append restores the file to
/// its last complete line first.
#[test]
fn torn_last_line_is_dropped_before_appending() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    r.insert("seq", json!(0));
    log.append(&r).unwrap();
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(log.live_path())
        .unwrap();
    f.write_all(b"{\"time\": 1, \"outc").unwrap();
    drop(f);
    let mut r = record("fallback");
    r.insert("seq", json!(1));
    log.append(&r).unwrap();
    let got = lines(&log.live_path());
    assert_eq!(got.len(), 2);
    assert_eq!(got[0]["seq"], json!(0));
    assert_eq!(got[1]["seq"], json!(1));
    // A file holding only a torn line is emptied first.
    fs::write(log.live_path(), "{\"partial").unwrap();
    log.append(&r).unwrap();
    assert_eq!(lines(&log.live_path()).len(), 1);
}

// F3: directory and file checks.

/// Created on first use: `serve-log` `0700`, a missing `reasoning-cache` parent `0700` too,
/// files `0600`.
#[test]
fn creates_private_dirs_and_files() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("state").join("reasoning-cache");
    let dir = parent.join("serve-log");
    let log = ServeLog::in_dir(&dir)
        .with_cap(MAX_RECORD_BYTES as u64)
        .unwrap();
    log.append(&record("hit")).unwrap();
    assert_eq!(mode(&parent), 0o700);
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&log.live_path()), 0o600);
    let mut r = record("fallback");
    r.insert("pad", json!("p".repeat(40_000)));
    assert!(!log.append(&r).unwrap().rotated);
    assert!(log.append(&r).unwrap().rotated);
    assert_eq!(mode(&log.rotated_path()), 0o600);
    assert_eq!(mode(&log.live_path()), 0o600);
}

/// A log directory with group or world bits, a symlink, or not a directory is refused,
/// naming the path; nothing is repaired or followed.
#[test]
fn unsafe_log_dir_is_refused() {
    let (_tmp, dir) = setup();
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o750)).unwrap();
    let e = ServeLog::in_dir(&dir).append(&record("hit")).unwrap_err();
    assert_eq!(unsafe_problem(&e), Some((dir.clone(), LogProblem::Exposed)));
    assert!(e.to_string().contains("serve-log"), "{e}");
    assert_eq!(mode(&dir), 0o750, "not repaired");
    fs::remove_dir(&dir).unwrap();

    let elsewhere = dir.with_file_name("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fs::set_permissions(&elsewhere, fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
    let e = ServeLog::in_dir(&dir).append(&record("hit")).unwrap_err();
    assert_eq!(unsafe_problem(&e), Some((dir.clone(), LogProblem::Symlink)));
    assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
    fs::remove_file(&dir).unwrap();

    fs::write(&dir, b"").unwrap();
    let e = ServeLog::in_dir(&dir).append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((dir.clone(), LogProblem::NotDirectory))
    );
}

/// The parent passes D45's check: not group or world writable, not a symlink.
#[test]
fn unsafe_parent_is_refused() {
    let (_tmp, dir) = setup();
    let parent = dir.parent().unwrap().to_owned();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o770)).unwrap();
    let e = ServeLog::in_dir(&dir).append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((parent.clone(), LogProblem::Writable))
    );
    // Readable by others but not writable is fine for the parent (D45).
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
    ServeLog::in_dir(&dir).append(&record("hit")).unwrap();

    let real = parent.with_file_name("real");
    fs::create_dir(&real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o700)).unwrap();
    let linked = real.with_file_name("linked");
    std::os::unix::fs::symlink(&real, &linked).unwrap();
    let e = ServeLog::in_dir(linked.join("serve-log"))
        .append(&record("hit"))
        .unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((linked.clone(), LogProblem::Symlink))
    );
    assert!(fs::read_dir(&real).unwrap().next().is_none());
}

/// The live file must be a private regular file of this user with one link: group or world
/// bits, a symlink, a FIFO or a hard link to another file are refused, untouched.
#[test]
fn unsafe_live_file_is_refused() {
    let (tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    log.append(&record("hit")).unwrap();
    let live = log.live_path();

    fs::set_permissions(&live, fs::Permissions::from_mode(0o640)).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((live.clone(), LogProblem::Exposed))
    );
    assert_eq!(mode(&live), 0o640);
    fs::remove_file(&live).unwrap();

    let target = tmp.path().join("target");
    fs::write(&target, b"precious\n").unwrap();
    std::os::unix::fs::symlink(&target, &live).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((live.clone(), LogProblem::Symlink))
    );
    assert_eq!(fs::read(&target).unwrap(), b"precious\n");
    fs::remove_file(&live).unwrap();

    // A hard link to, say, the store key is never written to.
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&target, &live).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((live.clone(), LogProblem::HardLinked))
    );
    assert_eq!(fs::read(&target).unwrap(), b"precious\n");
    fs::remove_file(&live).unwrap();

    let made = std::process::Command::new("mkfifo")
        .arg(&live)
        .status()
        .unwrap();
    assert!(made.success());
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((live.clone(), LogProblem::NotRegular))
    );
}

/// The rotated file is checked before a rotation replaces it: a hard link to another file is
/// refused before anything is renamed, so the live file stays and the target is untouched.
#[test]
fn unsafe_rotated_file_is_refused_before_rotating() {
    let (tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir)
        .with_cap(MAX_RECORD_BYTES as u64)
        .unwrap();
    let mut big = record("fallback");
    big.insert("pad", json!("p".repeat(40_000)));
    log.append(&big).unwrap();
    let target = tmp.path().join("target");
    fs::write(&target, b"precious\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&target, log.rotated_path()).unwrap();
    let live_before = fs::read(log.live_path()).unwrap();
    let e = log.append(&big).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.rotated_path(), LogProblem::HardLinked))
    );
    assert_eq!(fs::read(log.live_path()).unwrap(), live_before);
    assert_eq!(fs::read(&target).unwrap(), b"precious\n");
    // A small append that needs no rotation still works.
    log.append(&record("hit")).unwrap();
}

/// Waiting for another writer is bounded: a held lock makes the append a log failure after
/// about `LOCK_WAIT`, with nothing written.
#[test]
fn lock_wait_is_bounded() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    log.append(&record("hit")).unwrap();
    let held = fs::File::open(&dir).unwrap();
    rustix::fs::flock(&held, rustix::fs::FlockOperation::NonBlockingLockExclusive).unwrap();
    let start = Instant::now();
    let e = log.append(&record("hit")).unwrap_err();
    let waited = start.elapsed();
    assert!(matches!(e, LogError::Busy { .. }), "{e}");
    assert!(
        waited >= LOCK_WAIT && waited < LOCK_WAIT + Duration::from_secs(3),
        "{waited:?}"
    );
    assert_eq!(lines(&log.live_path()).len(), 1);
    assert_eq!(LOCK_WAIT, Duration::from_secs(2));
    drop(held);
    log.append(&record("hit")).unwrap();
}

// F3: concurrent writers (real processes).

const CHILD_ENV: &str = "ARC_SERVE_LOG_TEST_CHILD";
const CHILD_RECORDS: u64 = 300;

/// The child half of [`two_processes_never_interleave_or_lose`]: appends `CHILD_RECORDS`
/// records tagged with its writer id. A no-op unless the parent set the variables.
#[test]
fn log_test_child_writer() {
    let Ok(spec) = std::env::var(CHILD_ENV) else {
        return;
    };
    let (writer, dir) = spec.split_once(':').unwrap();
    let log = ServeLog::in_dir(dir)
        .with_cap(MAX_RECORD_BYTES as u64)
        .unwrap();
    for seq in 0..CHILD_RECORDS {
        let mut r = record("fallback");
        r.insert("writer", json!(writer));
        r.insert("seq", json!(seq));
        r.insert(
            "pad",
            json!("w".repeat(20 + usize::try_from(seq * 7 % 40).unwrap())),
        );
        log.append(&r).unwrap();
    }
}

/// Two processes append concurrently with a small cap (about one rotation's worth of data
/// beyond it, so no record may fall off): every line is one complete record, each writer's
/// records are all there, in order, across the rotated and live files, and both files are
/// within the cap.
#[test]
fn two_processes_never_interleave_or_lose() {
    let (_tmp, dir) = setup();
    // Create the directory first so the children race on appends, not on creation.
    ServeLog::in_dir(&dir).append(&record("hit")).unwrap();
    let exe = std::env::current_exe().unwrap();
    let children: Vec<_> = ["a", "b"]
        .iter()
        .map(|w| {
            std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "log::tests::log_test_child_writer",
                    "--nocapture",
                ])
                .env(CHILD_ENV, format!("{w}:{}", dir.display()))
                .spawn()
                .unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let log = ServeLog::in_dir(&dir);
    let cap = MAX_RECORD_BYTES as u64;
    assert!(fs::metadata(log.rotated_path()).unwrap().len() <= cap);
    assert!(fs::metadata(log.live_path()).unwrap().len() <= cap);
    let mut all = lines(&log.rotated_path());
    all.extend(lines(&log.live_path()));
    // About 80 KB were written: more than one file, less than two, so exactly one rotation
    // and nothing fell off. Every record of both writers is there, in its writer's order.
    assert_eq!(all.len() as u64, 2 * CHILD_RECORDS + 1);
    for w in ["a", "b"] {
        let seqs: Vec<u64> = (all.iter())
            .filter(|r| r["writer"] == json!(w))
            .map(|r| r["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(seqs, (0..CHILD_RECORDS).collect::<Vec<_>>(), "writer {w}");
    }
}

// F4: the store-path check.

fn refused_overlap(store: &Path, log: &Path) -> bool {
    matches!(
        check_store_path(store, log),
        Err(StorePathError::Overlaps { .. })
    )
}

/// The log directory itself, a directory inside it and one containing it are refused; an
/// unrelated sibling is accepted.
#[test]
fn store_path_overlaps() {
    let (tmp, dir) = setup();
    fs::create_dir(&dir).unwrap();
    assert!(refused_overlap(&dir, &dir));
    assert!(refused_overlap(&dir.join("cache"), &dir));
    assert!(refused_overlap(&dir.join("a").join("b"), &dir));
    assert!(refused_overlap(dir.parent().unwrap(), &dir));
    assert!(refused_overlap(tmp.path(), &dir));
    check_store_path(&dir.with_file_name("serve-log2"), &dir).unwrap();
    check_store_path(&tmp.path().join("cache"), &dir).unwrap();
    // A log directory that does not exist yet is compared the same way.
    let missing = tmp.path().join("nope").join("serve-log");
    assert!(refused_overlap(&missing.join("x"), &missing));
    check_store_path(&tmp.path().join("cache"), &missing).unwrap();
}

/// Existing parts are resolved through symlinks, and a missing tail is joined.
#[test]
fn store_path_resolves_symlinks_and_missing_tails() {
    let (tmp, dir) = setup();
    fs::create_dir(&dir).unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink(&dir, &link).unwrap();
    assert!(refused_overlap(&link, &dir));
    assert!(refused_overlap(&link.join("missing").join("tail"), &dir));
    let up = tmp.path().join("up");
    std::os::unix::fs::symlink(dir.parent().unwrap(), &up).unwrap();
    assert!(refused_overlap(&up.join("serve-log").join("c"), &dir));
    // The log directory given through a symlink is resolved too.
    assert!(refused_overlap(&dir.join("c"), &link));
    // A relative store path is taken from the current directory.
    let rel = check_store_path(Path::new("some-relative-store"), &dir);
    assert!(rel.is_ok(), "{rel:?}");
}

/// A `..` component is refused, existing or not (as D53 d).
#[test]
fn store_path_parent_traversal() {
    let (tmp, dir) = setup();
    fs::create_dir(&dir).unwrap();
    for store in [
        tmp.path().join("x").join("..").join("cache"),
        dir.join(".."),
        PathBuf::from("../cache"),
    ] {
        assert!(
            matches!(
                check_store_path(&store, &dir),
                Err(StorePathError::ParentTraversal { .. })
            ),
            "{store:?}"
        );
    }
}

/// A dangling symlink among the existing parts cannot be resolved: refused, never joined
/// as text (its target could be the log directory once created).
#[test]
fn store_path_dangling_link_is_refused() {
    let (tmp, dir) = setup();
    let dangling = tmp.path().join("dangling");
    std::os::unix::fs::symlink(dir.join("later"), &dangling).unwrap();
    let got = check_store_path(&dangling.join("cache"), &dir);
    assert!(
        matches!(got, Err(StorePathError::Unresolved { .. })),
        "{got:?}"
    );
    // A trailing separator or `.` does not hide it (Codex r1 #5).
    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(&dir, &alias).unwrap();
    for store in [
        PathBuf::from(format!("{}/", alias.display())),
        alias.join("."),
        alias.clone(),
    ] {
        let got = check_store_path(&store, &dir);
        assert!(
            matches!(got, Err(StorePathError::Unresolved { .. })),
            "{store:?}: {got:?}"
        );
    }
    // Once the log directory exists, the same names overlap it.
    fs::create_dir(&dir).unwrap();
    assert!(refused_overlap(
        Path::new(&format!("{}/", alias.display())),
        &dir
    ));
    assert!(refused_overlap(&alias.join("."), &dir));
}

/// On macOS the comparison ignores ASCII case (APFS is case-insensitive by default), so a
/// case variant of the log directory is refused there.
#[cfg(target_os = "macos")]
#[test]
fn store_path_case_variant_on_macos() {
    let (tmp, dir) = setup();
    fs::create_dir(&dir).unwrap();
    // A missing tail that differs only in case is compared without case.
    let missing = tmp.path().join("Nope").join("Serve-Log");
    assert!(refused_overlap(
        &tmp.path().join("nope").join("serve-log").join("c"),
        &missing
    ));
    // The existing part, given in another case, resolves (case-insensitive volume) or not;
    // either way it is refused.
    let upper = dir.parent().unwrap().join("SERVE-LOG");
    assert!(refused_overlap(&upper.join("cache"), &dir));
}

/// On Linux, a case variant is a different directory.
#[cfg(target_os = "linux")]
#[test]
fn store_path_case_variant_on_linux() {
    let (_tmp, dir) = setup();
    fs::create_dir(&dir).unwrap();
    check_store_path(&dir.parent().unwrap().join("SERVE-LOG"), &dir).unwrap();
}

// Codex r1 regressions.

/// An outcome or reason that a scan flags refuses the record, and no refusal echoes a code, a
/// name or a value (the error goes to stderr).
#[test]
fn reserved_metadata_never_exposes_a_secret() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir).with_secret_scan(|s: &str| s.contains("synthetic-key"));
    let secretish = [
        LogRecord::at(1, "hit", Some("synthetic-key")),
        LogRecord::at(1, "synthetic-key", None),
        LogRecord::at(1, "hit", Some("sk-ant-api")),
        LogRecord::at(1, "SK_ANT_PASTED", None),
    ];
    for r in &secretish {
        let e = log.append(r).unwrap_err();
        assert!(matches!(e, LogError::InvalidRecord(_)), "{e}");
        let shown = e.to_string().to_ascii_lowercase();
        assert!(
            !shown.contains("synthetic") && !shown.contains("sk"),
            "{shown}"
        );
    }
    let mut r = record("fallback");
    r.insert("sk_ant_name_TOO_UPPER", json!(1));
    let shown = log.append(&r).unwrap_err().to_string();
    assert!(!shown.to_ascii_lowercase().contains("sk_ant"), "{shown}");
    assert!(!log.live_path().exists());
}

/// A live file over the cap is refused before any scan or rotation, complete or torn, and so
/// is a torn tail longer than one record.
#[test]
fn oversized_live_file_is_refused_before_scan_or_rotation() {
    let (_tmp, dir) = setup();
    let cap = MAX_RECORD_BYTES as u64;
    let log = ServeLog::in_dir(&dir).with_cap(cap).unwrap();
    log.append(&record("hit")).unwrap();
    for tail in ["\n", ""] {
        let body = format!("{}{tail}", "x".repeat(MAX_RECORD_BYTES + 10));
        fs::write(log.live_path(), &body).unwrap();
        let e = log.append(&record("hit")).unwrap_err();
        assert_eq!(
            unsafe_problem(&e),
            Some((log.live_path(), LogProblem::Oversized))
        );
        assert_eq!(fs::read_to_string(log.live_path()).unwrap(), body);
        assert!(!log.rotated_path().exists());
    }
    // Within the default cap, but the torn tail is longer than any record the log writes.
    let log = ServeLog::in_dir(&dir);
    let body = format!("{{}}\n{}", "x".repeat(MAX_RECORD_BYTES + 10));
    fs::write(log.live_path(), &body).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.live_path(), LogProblem::Oversized))
    );
    assert_eq!(fs::read_to_string(log.live_path()).unwrap(), body);
}

/// A value nested deeper than the limit is refused without recursing into it (a child
/// process, so a stack overflow would fail the test rather than abort the suite).
#[test]
fn deep_record_returns_error_without_aborting() {
    if std::env::var(DEEP_CHILD_ENV).is_err() {
        let exe = std::env::current_exe().unwrap();
        let status = std::process::Command::new(exe)
            .args([
                "--exact",
                "log::tests::deep_record_returns_error_without_aborting",
            ])
            .env(DEEP_CHILD_ENV, "1")
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut deep = json!(1);
    for _ in 0..200_000 {
        deep = Value::Array(vec![deep]);
    }
    let mut r = record("fallback");
    r.insert_raw("values", deep);
    assert!(matches!(log.append(&r), Err(LogError::InvalidRecord(_))));
    // `Value`'s own drop recurses; leak it so only the writer is under test.
    std::mem::forget(r);
    let mut ok = json!(1);
    for _ in 0..31 {
        ok = Value::Array(vec![ok]);
    }
    let mut r = record("fallback");
    r.insert("values", ok);
    log.append(&r).unwrap();
}

const DEEP_CHILD_ENV: &str = "ARC_SERVE_LOG_TEST_DEEP";

/// A string of escaped characters keeps the longest prefix that fits, not nothing.
#[test]
fn cut_preserves_fitting_prefix_of_escaped_string() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    r.insert("template", json!("\u{1}".repeat(20_000))); // ~120,000 bytes escaped
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["template"]);
    let last = lines(&log.live_path()).pop().unwrap();
    let kept = last["template"].as_str().unwrap();
    assert!(kept.len() > 10_000, "{}", kept.len());
    let len = *line_len(&log.live_path()).last().unwrap();
    assert!(
        len <= MAX_RECORD_BYTES && len > MAX_RECORD_BYTES - 16,
        "{len}"
    );
}

/// An existing entry that cannot be opened as a file (a socket, a directory) is refused as
/// not a regular file, not as an I/O error.
#[test]
fn socket_or_directory_live_file_is_not_regular() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    log.append(&record("hit")).unwrap();
    fs::remove_file(log.live_path()).unwrap();
    fs::create_dir(log.live_path()).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.live_path(), LogProblem::NotRegular))
    );
    fs::remove_dir(log.live_path()).unwrap();
    let _socket = std::os::unix::net::UnixListener::bind(log.live_path()).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.live_path(), LogProblem::NotRegular))
    );
}
