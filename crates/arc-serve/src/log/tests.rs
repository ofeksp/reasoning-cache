//! The serve log's store (M5/08f1, D67 e part 1): F1's location, F2's secret gate, F3's
//! retention, file checks and concurrency, F4's store-path function.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use super::{
    LIVE_FILE, LOCK_WAIT, LogError, LogProblem, LogRecord, MAX_LOG_FILE_BYTES, MAX_MEMBERS,
    MAX_RECORD_BYTES, MAX_STRING_BYTES, ROTATED_FILE, SCORES_FIELD, SecretDropped, ServeLog,
    StorePathError, check_store_path,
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
    r.insert_raw("question", json!("q".repeat(65_000)));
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

/// `n` distinct 16-digit numbers (17 bytes each with the comma): 4,096 of them fill more than
/// one line within [`MAX_MEMBERS`].
fn big_numbers(n: usize) -> Vec<u64> {
    (0..n as u64).map(|i| 1_000_000_000_000_000 + i).collect()
}

/// When nothing else is left to shorten, the scores are shortened (their prefix kept).
#[test]
fn cut_reaches_scores_last() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    r.insert("n", json!(1));
    r.insert(SCORES_FIELD, json!(big_numbers(MAX_MEMBERS))); // ~70 KB
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, [SCORES_FIELD]);
    let last = lines(&log.live_path()).pop().unwrap();
    let scores = last[SCORES_FIELD].as_array().unwrap();
    assert!(!scores.is_empty() && scores.len() < MAX_MEMBERS);
    for (s, want) in scores.iter().zip(big_numbers(MAX_MEMBERS)) {
        assert_eq!(s, &json!(want));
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

/// Missing tails are compared with Unicode case folded on every platform (a case-folded
/// Linux directory, APFS folding `ſ` as `s`), so a case variant is refused everywhere:
/// stricter, never looser (08f1 review C5).
#[test]
fn store_path_case_variant_is_refused_everywhere() {
    let (tmp, dir) = setup();
    // Neither path exists yet: only the textual comparison applies.
    let base = tmp.path().join("state");
    assert!(refused_overlap(
        &base.join("SERVE-LOG").join("cache"),
        &base.join("serve-log")
    ));
    assert!(refused_overlap(
        &base.join("\u{17f}erve-log"),
        &base.join("serve-log")
    ));
    assert!(refused_overlap(
        &base.join("serve-log"),
        &base.join("\u{17f}erve-log")
    ));
    // The log exists; the store is a missing case variant beside it.
    fs::create_dir(&dir).unwrap();
    assert!(refused_overlap(
        &dir.parent().unwrap().join("SERVE-LOG"),
        &dir
    ));
    // A different name is still accepted.
    check_store_path(&base.join("serve-logs"), &base.join("serve-log")).unwrap();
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
    // The refused record is dropped as a caller drops it (its values iteratively, C7), and
    // a deep value replaced by `insert` too.
    drop(r);
    let mut deep = json!(1);
    for _ in 0..200_000 {
        deep = Value::Array(vec![deep]);
    }
    let mut r = record("fallback");
    r.insert("values", deep);
    r.insert("values", json!(1));
    log.append(&r).unwrap();
    drop(r);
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

// Review round 1 (08f1 r2).

/// The last line of `path`, newline included.
fn last_line(path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    text.split_inclusive('\n').next_back().unwrap().to_owned()
}

/// A credential split across strings (array elements, object values, a value and the next
/// key) is still caught: each part is also scanned as the concatenation of its strings (C1).
#[test]
fn split_credential_in_raw_array_is_dropped() {
    let (_tmp, dir) = setup();
    let key = ["live", "redacted", "marker"].join("-");
    let whole = key.clone();
    let log = ServeLog::in_dir(&dir).with_secret_scan(move |s: &str| s.contains(&whole));
    let (a, b) = key.split_at(7);
    let raws = [
        json!(["sk-an", "t-api03-AAAA"]),
        json!({"one": "x-api", "two": "-key"}),
        json!([a, b]),
        json!([{"k": "hf_aaaaaaaaaa"}, "bbbbbbbbbbbbbbbbbbbb"]),
    ];
    for raw in raws {
        let mut r = record("fallback");
        r.insert("n", json!(1));
        r.insert_raw("values", raw.clone());
        assert_eq!(
            log.append(&r).unwrap().secret_dropped,
            Some(SecretDropped::Raw),
            "{raw}"
        );
        let last = lines(&log.live_path()).pop().unwrap();
        assert!(last.get("raw").is_none());
        assert_eq!(last["secret_dropped"], json!("raw"));
        assert_eq!(last["n"], json!(1));
    }
    // Split across two non-raw fields: only the reserved keys are written.
    let mut r = record("fallback");
    r.insert("first", json!("sk-a"));
    r.insert("second", json!("nt-x"));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Fields)
    );
    // A split after a long neighbour, and a marker anywhere in a string up to the bound, are
    // seen (each string is scanned whole, alone and joined with its neighbours).
    let mut r = record("fallback");
    r.insert_raw("values", json!(["q".repeat(60_000), "sk-", "ant-"]));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Raw)
    );
    for at in [0, 1, 4_096, 61_440, MAX_STRING_BYTES - 16] {
        let mut r = record("fallback");
        let question = format!("{}sk-ant-{}", "q".repeat(at), "q".repeat(9));
        r.insert_raw("question", json!(question));
        assert_eq!(
            log.append(&r).unwrap().secret_dropped,
            Some(SecretDropped::Raw),
            "{at}"
        );
    }
    // Past the bound the raw part is dropped whole, unscanned, for its size.
    let mut r = record("fallback");
    let question = format!(
        "{}sk-ant-{}",
        "q".repeat(MAX_STRING_BYTES - 15),
        "q".repeat(9)
    );
    r.insert_raw("question", json!(question));
    let w = log.append(&r).unwrap();
    assert_eq!((w.secret_dropped, w.cut), (None, vec!["raw".to_owned()]));
    let text = fs::read_to_string(log.live_path()).unwrap();
    assert!(!text.contains("sk-") && !text.contains(&key), "{text}");
}

/// Secrets in both parts: the fields are dropped (the stronger drop), and no secret reaches
/// the file (T1).
#[test]
fn secret_in_both_parts_drops_fields() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("template", json!("sk-ant-in-cache-text"));
    r.insert_raw("question", json!("x-api-key: 1"));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Fields)
    );
    let text = fs::read_to_string(log.live_path())
        .unwrap()
        .to_ascii_lowercase();
    assert!(
        !text.contains("sk-ant-") && !text.contains("x-api-key"),
        "{text}"
    );
}

/// A secret in a nested object key is caught, in either part.
#[test]
fn secret_in_nested_field_key_drops_fields() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("values", json!([{"ok": {"x-API-key": 1}}]));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Fields)
    );
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("n", json!(1));
    r.insert_raw("values", json!({"k": [{"sk-ant-x": null}]}));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Raw)
    );
}

/// The `hf_` boundary: 19 alphanumerics after `hf_` are kept, 20 are a token, any case; a
/// field name shaped like a token is caught too (T4).
#[test]
fn hf_token_boundary() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let gate = |s: String| {
        let mut r = LogRecord::at(1, "fallback", None);
        r.insert_raw("question", json!(s));
        log.append(&r).unwrap().secret_dropped
    };
    assert_eq!(gate(format!("x hf_{}", "a".repeat(19))), None);
    assert_eq!(gate(format!("x hf_{}-", "a".repeat(19))), None);
    assert_eq!(
        gate(format!("x hf_{}", "a".repeat(20))),
        Some(SecretDropped::Raw)
    );
    assert_eq!(
        gate(format!("HF_{}", "Z9".repeat(10))),
        Some(SecretDropped::Raw)
    );
    assert_eq!(
        gate(format!("hf_hf_{}", "b".repeat(20))),
        Some(SecretDropped::Raw)
    );
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert(format!("hf_{}", "a".repeat(24)), json!(1));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Fields)
    );
    let text = last_line(&log.live_path());
    assert!(!text.contains("hf_aaaa"), "{text}");
    // The name of a field dropped whole for its size is written in `cut`, so it is scanned
    // too (Codex r3 #1).
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert(
        format!("hf_{}", "a".repeat(34)),
        json!("x".repeat(MAX_STRING_BYTES + 1)),
    );
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Fields)
    );
    let text = last_line(&log.live_path());
    assert!(!text.contains("hf_aaaa"), "{text}");
}

/// The cut counts the `cut` list's own bytes before shortening: two equal fields, only the
/// first is shortened, and the line is exactly 64 KiB (T2).
#[test]
fn cut_tie_takes_the_first() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("a", json!("a".repeat(40_000)));
    r.insert("b", json!("b".repeat(40_000)));
    assert_eq!(log.append(&r).unwrap().cut, ["a"]);
    assert_eq!(last_line(&log.live_path()).len(), MAX_RECORD_BYTES);
}

/// After the raw part is dropped, a line over by less than the `cut` list's own bytes
/// shortens one field to make room for the list, and the line still fits (T2).
#[test]
fn cut_list_room_after_raw() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    // `{"time":1,"outcome":"fallback"` (30) + `,"a":"…"` (7 + n) + `}\n` (2): with n = 65,490
    // the line is 65,529 bytes, which fits without the 14 bytes of `,"cut":["raw"]`.
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("a", json!("a".repeat(65_490)));
    r.insert_raw("question", json!("q"));
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["raw", "a"]);
    assert_eq!(last_line(&log.live_path()).len(), MAX_RECORD_BYTES);
}

/// The secret mark counts toward the 64 KiB: a record that needs the cut and carries the mark
/// still fits (T5).
#[test]
fn secret_mark_is_counted_in_the_cut() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    for pad in [
        65_400usize,
        65_450,
        65_480,
        65_500,
        65_520,
        MAX_STRING_BYTES,
    ] {
        let mut r = LogRecord::at(1, "fallback", None);
        r.insert("template", json!("t".repeat(pad)));
        r.insert_raw("question", json!("sk-ant-x"));
        let w = log.append(&r).unwrap();
        assert_eq!(w.secret_dropped, Some(SecretDropped::Raw));
        let len = last_line(&log.live_path()).len();
        assert!(len <= MAX_RECORD_BYTES, "{pad}: {len}");
    }
}

/// A shortened string keeps the longest prefix that fits: the line is exactly 64 KiB (within
/// one byte for a two-byte character), and so for spaces (one byte each, T6).
#[test]
fn shortened_string_fills_the_line_exactly() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    for (big, slack) in [
        ("t".repeat(MAX_STRING_BYTES), 0),
        (" ".repeat(MAX_STRING_BYTES), 0),
        ("é".repeat(MAX_STRING_BYTES / 2), 1),
    ] {
        let mut r = LogRecord::at(1, "fallback", None);
        r.insert("template", json!(big));
        log.append(&r).unwrap();
        let len = last_line(&log.live_path()).len();
        assert!(
            len <= MAX_RECORD_BYTES && len >= MAX_RECORD_BYTES - slack,
            "{len}"
        );
    }
}

/// An array is shortened to the longest prefix that fits (commas counted): the line ends
/// within one element (17 bytes here) of 64 KiB, and the array is not emptied (T6).
#[test]
fn shortened_array_fills_the_line() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert(SCORES_FIELD, json!(big_numbers(MAX_MEMBERS)));
    assert_eq!(log.append(&r).unwrap().cut, [SCORES_FIELD]);
    let len = last_line(&log.live_path()).len();
    assert!(
        (MAX_RECORD_BYTES - 17..=MAX_RECORD_BYTES).contains(&len),
        "{len}"
    );
    let last = lines(&log.live_path()).pop().unwrap();
    assert_ne!(last[SCORES_FIELD].as_array().unwrap().len(), 0);
}

/// An array is cut to the longest prefix that fits: with one-byte elements the line ends
/// within one byte of 64 KiB, whatever the parity of the rest of the line (tests r2, T-m4;
/// adapted to [`MAX_MEMBERS`]: the array is the longest of nine fields, so it alone is cut).
#[test]
fn array_cut_is_exact_for_both_parities() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    for outcome in ["fallback", "fallbacks"] {
        let mut r = LogRecord::at(1, outcome, None);
        r.insert("diffs", json!(vec![1u8; MAX_MEMBERS])); // 8,193 bytes
        for i in 0..8 {
            r.insert(format!("pad{i}"), json!("p".repeat(7_500)));
        }
        assert_eq!(log.append(&r).unwrap().cut, ["diffs"], "{outcome}");
        let len = last_line(&log.live_path()).len();
        assert!(
            (MAX_RECORD_BYTES - 1..=MAX_RECORD_BYTES).contains(&len),
            "{outcome}: {len}"
        );
    }
}

/// F3's order: every other string or array, short ones too, is cut before the scores (R2).
#[test]
fn short_fields_are_cut_before_scores() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("label", json!("s".repeat(60)));
    r.insert(SCORES_FIELD, json!(big_numbers(MAX_MEMBERS)));
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["label", SCORES_FIELD]);
    let last = lines(&log.live_path()).pop().unwrap();
    assert!(last.get("label").is_none());
    assert_ne!(last[SCORES_FIELD].as_array().unwrap().len(), 0);
}

/// The raw part keeps its insertion order, like the non-raw fields (R3).
#[test]
fn raw_part_keeps_insertion_order() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = LogRecord::at(1, "hit", None);
    r.insert("zeta", json!(1));
    r.insert("alpha", json!(2));
    r.insert_raw("question", json!("q"));
    r.insert_raw("answer_line", json!("a"));
    log.append(&r).unwrap();
    assert_eq!(
        last_line(&log.live_path()),
        "{\"time\":1,\"outcome\":\"hit\",\"zeta\":1,\"alpha\":2,\
         \"raw\":{\"question\":\"q\",\"answer_line\":\"a\"}}\n"
    );
}

/// Under a grandparent others can write, the parent's mode is never changed through a name:
/// a directory swapped in after the parent's `mkdir` is checked as found (here:
/// group-readable, so not what this call created) and left untouched (C2).
#[test]
fn parent_replaced_after_mkdir_is_left_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o770)).unwrap();
    let parent = tmp.path().join("reasoning-cache");
    let dir = parent.join("serve-log");
    let moved = tmp.path().join("moved");
    let (p, m) = (parent.clone(), moved.clone());
    super::file::AFTER_PARENT_MKDIR.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            fs::rename(&p, &m).unwrap();
            fs::create_dir(&p).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o750)).unwrap();
            fs::write(p.join("keep"), b"mine").unwrap();
        }));
    });
    let e = ServeLog::in_dir(&dir).append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((parent.clone(), LogProblem::Exposed))
    );
    assert_eq!(mode(&parent), 0o750);
    let names: Vec<_> = fs::read_dir(&parent)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["keep"]);
    assert!(moved.is_dir());
}

/// An oversized rotated file is refused under the lock before any append, both files
/// unchanged, so the log never holds more than twice the cap (C8).
#[test]
fn oversized_rotated_file_refuses_small_append() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    log.append(&record("hit")).unwrap();
    let live = fs::read(log.live_path()).unwrap();
    let big = vec![b'\n'; 3 << 20];
    fs::write(log.rotated_path(), &big).unwrap();
    fs::set_permissions(log.rotated_path(), fs::Permissions::from_mode(0o600)).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.rotated_path(), LogProblem::Oversized))
    );
    assert_eq!(fs::read(log.live_path()).unwrap(), live);
    assert_eq!(fs::read(log.rotated_path()).unwrap().len(), big.len());
}

/// The owner decision: an entry owned by another user is `Foreign` whatever its mode (C9).
#[test]
fn foreign_owner_is_refused() {
    use super::file::owner_mode_as;
    let me = 1000;
    let foreign = Some(LogProblem::Foreign);
    assert_eq!(owner_mode_as(me, me + 1, 0o600, 0o077), foreign);
    assert_eq!(owner_mode_as(me, 0, 0o700, 0o022), foreign);
    assert_eq!(owner_mode_as(me, me, 0o600, 0o077), None);
    assert_eq!(
        owner_mode_as(me, me, 0o640, 0o077),
        Some(LogProblem::Exposed)
    );
    assert_eq!(
        owner_mode_as(me, me, 0o620, 0o077),
        Some(LogProblem::Writable)
    );
    assert_eq!(owner_mode_as(me, me, 0o755, 0o022), None);
}

/// The rotated file's checks before a rotation replaces it: a symlink (target untouched),
/// group-readable, group-writable and a directory are refused, the live file kept; a private
/// regular rotated file is replaced (T3).
#[test]
fn rotated_symlink_exposed_or_dir_is_refused_before_rotating() {
    let (tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir)
        .with_cap(MAX_RECORD_BYTES as u64)
        .unwrap();
    let big = || {
        let mut r = LogRecord::at(1, "fallback", None);
        r.insert("pad", json!("p".repeat(40_000)));
        r
    };
    log.append(&big()).unwrap();
    let live_before = fs::read(log.live_path()).unwrap();
    let target = tmp.path().join("target");
    fs::write(&target, b"precious\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();

    std::os::unix::fs::symlink(&target, log.rotated_path()).unwrap();
    let e = log.append(&big()).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.rotated_path(), LogProblem::Symlink))
    );
    assert_eq!(fs::read(&target).unwrap(), b"precious\n");
    assert_eq!(fs::read(log.live_path()).unwrap(), live_before);
    fs::remove_file(log.rotated_path()).unwrap();

    fs::write(log.rotated_path(), b"old\n").unwrap();
    for (m, problem) in [(0o640, LogProblem::Exposed), (0o660, LogProblem::Writable)] {
        fs::set_permissions(log.rotated_path(), fs::Permissions::from_mode(m)).unwrap();
        let e = log.append(&big()).unwrap_err();
        assert_eq!(unsafe_problem(&e), Some((log.rotated_path(), problem)));
        assert_eq!(fs::read(log.live_path()).unwrap(), live_before);
    }
    fs::remove_file(log.rotated_path()).unwrap();

    fs::create_dir(log.rotated_path()).unwrap();
    let e = log.append(&big()).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.rotated_path(), LogProblem::NotRegular))
    );
    assert_eq!(fs::read(log.live_path()).unwrap(), live_before);
    fs::remove_dir(log.rotated_path()).unwrap();

    fs::write(log.rotated_path(), b"old\n").unwrap();
    fs::set_permissions(log.rotated_path(), fs::Permissions::from_mode(0o600)).unwrap();
    assert!(log.append(&big()).unwrap().rotated);
    assert_eq!(fs::read(log.rotated_path()).unwrap(), live_before);
}

const UMASK_CHILD_ENV: &str = "ARC_SERVE_LOG_TEST_UMASK";

/// No repair (F3, K3): under umask 022 and 002 the log's directories and file are created
/// `0700`/`0600`; under a umask that strips owner bits (0277) each directory or file this
/// append creates (a missing ancestor, the parent, `serve-log`, the live file) is a log failure
/// naming it and its mode, left as created: nothing is ever chmodded. Each umask runs in a
/// child process (the umask is process-wide) that sets it before creating anything, so the
/// result does not depend on the umask the suite runs under (T-M1).
#[test]
fn created_modes_hold_under_a_hostile_umask() {
    let Ok(mask) = std::env::var(UMASK_CHILD_ENV) else {
        let exe = std::env::current_exe().unwrap();
        for mask in ["022", "002", "277", "477"] {
            let status = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "log::tests::created_modes_hold_under_a_hostile_umask",
                ])
                .env(UMASK_CHILD_ENV, mask)
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "umask {mask}");
        }
        return;
    };
    let bits = u32::from_str_radix(&mask, 8).unwrap();
    let mask = rustix::fs::RawMode::from_str_radix(&mask, 8).unwrap();
    rustix::process::umask(rustix::fs::Mode::from_raw_mode(mask));
    let private = |p: &Path, m: u32| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    private(tmp.path(), 0o700);
    let state = tmp.path().join("state");
    let parent = state.join("reasoning-cache");
    let dir = parent.join("serve-log");
    let log = ServeLog::in_dir(&dir);
    if mask & 0o700 == 0 {
        log.append(&record("hit")).unwrap();
        for d in [&state, &parent, &dir] {
            assert_eq!(mode(d), 0o700, "{}", d.display());
        }
        assert_eq!(mode(&log.live_path()), 0o600);
        return;
    }
    let refused = |path: &Path, created: u32| {
        let e = log.append(&record("hit")).unwrap_err();
        assert_eq!(
            unsafe_problem(&e),
            Some((path.to_owned(), LogProblem::Restricted(created)))
        );
        let text = e.to_string();
        assert!(
            text.contains("umask") && text.contains(&format!("{created:04o}")),
            "{text}"
        );
        assert_eq!(mode(path), created, "never chmodded: {}", path.display());
    };
    // 0277 leaves `0500`/`0400`; 0477 leaves `0300`/`0200`, a directory this user cannot
    // open (Codex r3 #4: still `Restricted`, from its mode read without following).
    let made_dir = 0o700 & !bits;
    let made_file = 0o600 & !bits;
    refused(&state, made_dir);
    private(&state, 0o700); // the user's repair, as the error asks
    refused(&parent, made_dir);
    private(&parent, 0o700);
    assert!(fs::read_dir(&parent).unwrap().next().is_none());
    refused(&dir, made_dir);
    private(&dir, 0o700);
    refused(&log.live_path(), made_file);
}

/// A state directory this user may search but not read still reaches an existing parent:
/// the parent is opened as named, not through a read handle on its ancestors (Codex r3 #5).
#[test]
fn append_through_search_only_state_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let state = tmp.path().join("state");
    let parent = state.join("reasoning-cache");
    fs::create_dir_all(&parent).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o300)).unwrap();
    let log = ServeLog::in_dir(parent.join("serve-log"));
    let result = log.append(&record("hit"));
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    result.unwrap();
    assert_eq!(lines(&log.live_path()).len(), 1);
}

/// An existing regular live file this user cannot open (mode 000) is an I/O error, not "not a
/// regular file" (T7).
#[test]
fn unopenable_regular_live_file_is_io_not_not_regular() {
    if rustix::process::geteuid().is_root() {
        return; // root opens it anyway
    }
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    log.append(&record("hit")).unwrap();
    fs::set_permissions(log.live_path(), fs::Permissions::from_mode(0o000)).unwrap();
    match log.append(&record("hit")).unwrap_err() {
        LogError::Io { path, source } => {
            assert_eq!(path, log.live_path());
            assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
        }
        other => panic!("{other:?}"),
    }
}

/// A parent that cannot be created (its own parent is read-only) is the `mkdir` error, not a
/// later "not found" (T7).
#[test]
fn uncreatable_parent_reports_the_mkdir_error() {
    if rustix::process::geteuid().is_root() {
        return; // root creates it anyway
    }
    let tmp = tempfile::tempdir().unwrap();
    let ro = tmp.path().join("ro");
    fs::create_dir(&ro).unwrap();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o500)).unwrap();
    let parent = ro.join("reasoning-cache");
    let e = ServeLog::in_dir(parent.join("serve-log"))
        .append(&record("hit"))
        .unwrap_err();
    fs::set_permissions(&ro, fs::Permissions::from_mode(0o700)).unwrap();
    match e {
        LogError::Io { path, source } => {
            assert_eq!(path, parent);
            assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
        }
        other => panic!("{other:?}"),
    }
}

/// macOS firmlinks are a real second name that `canonicalize` keeps:
/// `/System/Volumes/Data/private/var/...` is `/private/var/...`. The identity comparison,
/// through `check_store_path`, catches a store equal to, inside or containing the log under
/// that name.
#[cfg(target_os = "macos")]
#[test]
fn firmlink_alias_is_refused_on_macos() {
    let (_tmp, dir) = setup();
    fs::create_dir(&dir).unwrap();
    let canon = fs::canonicalize(&dir).unwrap();
    let alias = PathBuf::from(format!("/System/Volumes/Data{}", canon.display()));
    if fs::metadata(&alias).is_err() {
        return; // no firmlinked data volume here
    }
    assert_ne!(fs::canonicalize(&alias).unwrap(), canon);
    assert!(refused_overlap(&alias, &dir), "equal");
    assert!(refused_overlap(&alias.join("cache"), &dir), "inside");
    assert!(refused_overlap(alias.parent().unwrap(), &dir), "containing");
    assert!(
        refused_overlap(&canon.join("cache"), &alias),
        "log by alias"
    );
}

/// A log directory given relative to the current directory is resolved too.
#[test]
fn relative_log_dir_is_resolved() {
    let cwd = std::env::current_dir().unwrap();
    let rel = PathBuf::from("target-relative-serve-log-test");
    assert!(refused_overlap(&cwd.join(&rel).join("c"), &rel));
    check_store_path(&cwd.join("target-relative-other-store"), &rel).unwrap();
}

/// The spec's name (08f tests bullet): a hard link to another file at the live file's name is
/// refused before any append, and the target's bytes are unchanged.
#[test]
fn hardlinked_log_is_refused_and_target_bytes_are_unchanged() {
    let (tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    log.append(&record("hit")).unwrap();
    fs::remove_file(log.live_path()).unwrap();
    let target = tmp.path().join("store.key");
    fs::write(&target, b"secret key bytes").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    fs::hard_link(&target, log.live_path()).unwrap();
    let e = log.append(&record("hit")).unwrap_err();
    assert_eq!(
        unsafe_problem(&e),
        Some((log.live_path(), LogProblem::HardLinked))
    );
    assert_eq!(fs::read(&target).unwrap(), b"secret key bytes");
}

/// The spec's name (08f tests bullet): a partial last line is not joined; after the next
/// append every line is a complete JSON object and the complete records are kept.
#[test]
fn partial_append_then_reopen_preserves_complete_json_lines() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    log.append(&record("hit")).unwrap();
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(log.live_path())
        .unwrap();
    f.write_all(b"{\"time\":2,\"outc").unwrap();
    drop(f);
    log.append(&record("fallback")).unwrap();
    let all = lines(&log.live_path());
    assert_eq!(all.len(), 2);
    assert_eq!(all[0]["outcome"], json!("hit"));
    assert_eq!(all[1]["outcome"], json!("fallback"));
}

// Codex before ready (r2).

/// A caller scan that matches only a whole string still sees each string alone.
#[test]
fn caller_scan_sees_each_raw_value() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir).with_secret_scan(|s: &str| s == "private-token");
    let mut r = record("fallback");
    r.insert_raw("values", json!(["context", "private-token"]));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Raw)
    );
    assert!(
        !fs::read_to_string(log.live_path())
            .unwrap()
            .contains("private-token")
    );
}

/// A secret the cut itself makes is caught by the scan of what the cut keeps (K5): before
/// the cut, `…hf_ab!!!…` (13 `!`) and the next string `ccc…` hold no token, alone or joined
/// (the `!` ends it); the cut removes exactly the 13 `!`, and `hf_ab` joined with `ccc…` is
/// a Hugging Face token. Without the post-cut scan the line would carry it.
#[test]
fn secret_made_by_the_cut_is_caught() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    // `{"time":1,"outcome":"fallback"` (30) + `,"a":"…"` (7 + 65,471) + `,"b":"…"` (27) +
    // `}\n` (2) is 65,537, one byte over; with `,"cut":["a"]` (12) the cut takes 13 bytes.
    let tail = "!".repeat(13);
    let a = format!("{}hf_ab{tail}", "q".repeat(65_453));
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("a", json!(a));
    r.insert("b", json!("c".repeat(20)));
    let w = log.append(&r).unwrap();
    assert_eq!(w.secret_dropped, Some(SecretDropped::Fields), "{w:?}");
    let text = fs::read_to_string(log.live_path()).unwrap();
    assert!(!text.contains("hf_"), "{text}");
    // The same record with the `!` kept (a line that fits): no token, nothing dropped.
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("a", json!(format!("{}hf_ab{tail}", "q".repeat(100))));
    r.insert("b", json!("c".repeat(20)));
    assert_eq!(log.append(&r).unwrap().secret_dropped, None);
}

/// What the cut keeps is scanned with all its strings joined, not only neighbours: a caller
/// token split into four strings, every three-string join of which is clean, is caught
/// (Codex r3 #6).
#[test]
fn four_way_split_is_caught_in_what_is_kept() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir).with_secret_scan(|s: &str| s.contains("wxyz-private"));
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("n", json!(1));
    r.insert_raw("values", json!(["wx", "yz", "-priv", "ate"]));
    assert_eq!(
        log.append(&r).unwrap().secret_dropped,
        Some(SecretDropped::Raw)
    );
    let text = last_line(&log.live_path());
    assert!(!text.contains("-priv"), "{text}");
}

/// Bounded input: a string or key over [`MAX_STRING_BYTES`], or an array or object over
/// [`MAX_MEMBERS`] members, anywhere in a field drops the field whole before any scan or
/// measurement (listed in `cut`); anywhere in the raw part, the raw part. The scan never sees
/// them. At the bounds, values are kept (and cut as usual).
#[test]
fn oversized_values_are_dropped_whole_before_any_scan() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let (_tmp, dir) = setup();
    let seen = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&seen);
    let log = ServeLog::in_dir(&dir).with_secret_scan(move |s: &str| {
        if s.contains('Q') {
            flag.store(true, Ordering::Relaxed);
        }
        false
    });
    let big = "Q".repeat(MAX_STRING_BYTES + 1);
    let wide_object: Map<String, Value> = (0..=MAX_MEMBERS)
        .map(|i| (format!("Q{i}"), json!(1)))
        .collect();
    let mut long_key = Map::new();
    long_key.insert(big.clone(), json!(1));
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("a", json!(big));
    r.insert("n", json!(1));
    r.insert("b", json!(vec!["Q"; MAX_MEMBERS + 1]));
    r.insert("c", Value::Object(wide_object));
    r.insert("d", json!([{"k": [big]}]));
    r.insert("e", Value::Object(long_key));
    r.insert("f", json!([[vec![0u8; MAX_MEMBERS + 1]]]));
    r.insert_raw("ok", json!("x"));
    r.insert_raw("values", json!([vec!["Q"; MAX_MEMBERS + 1]]));
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut, ["raw", "a", "b", "c", "d", "e", "f"]);
    assert_eq!(w.secret_dropped, None);
    assert!(
        !seen.load(Ordering::Relaxed),
        "the scan saw a dropped value"
    );
    let text = last_line(&log.live_path());
    assert!(!text.contains('Q'), "{text}");
    let last = lines(&log.live_path()).pop().unwrap();
    assert_eq!(last["n"], json!(1));
    assert!(last.get("raw").is_none());
    assert_eq!(last["cut"], json!(["raw", "a", "b", "c", "d", "e", "f"]));
    // At the bounds: kept, the long string shortened by the usual cut.
    let mut r = LogRecord::at(1, "fallback", None);
    r.insert("m", json!(vec![1u8; MAX_MEMBERS]));
    r.insert("s", json!("x".repeat(MAX_STRING_BYTES)));
    assert_eq!(log.append(&r).unwrap().cut, ["s"]);
    let last = lines(&log.live_path()).pop().unwrap();
    assert_eq!(last["m"].as_array().unwrap().len(), MAX_MEMBERS);
    assert_ne!(last["s"].as_str().unwrap().len(), 0);
}

/// Fields longer than one line (within the input bounds) are cut in order of their real
/// length.
#[test]
fn cut_orders_unequal_oversized_fields_by_actual_length() {
    let (_tmp, dir) = setup();
    let log = ServeLog::in_dir(&dir);
    let mut r = record("fallback");
    r.insert("a", json!(vec!["a".repeat(20); MAX_MEMBERS])); // ~94 KB
    r.insert("b", json!(vec!["b".repeat(30); MAX_MEMBERS])); // ~139 KB
    let w = log.append(&r).unwrap();
    assert_eq!(w.cut[0], "b");
    let last = lines(&log.live_path()).pop().unwrap();
    assert!(last.get("a").is_some());
}

// Fix round 2 (r3).

/// A rotated file of exactly the cap is one the log made (rotation is inclusive), so the next
/// append still works (tests r2, T-m2).
#[test]
fn rotated_file_at_exactly_the_cap_is_accepted() {
    let (_tmp, dir) = setup();
    let cap = MAX_RECORD_BYTES as u64;
    let log = ServeLog::in_dir(&dir).with_cap(cap).unwrap();
    let padded = |n: usize| {
        let mut r = LogRecord::at(1, "fallback", None);
        r.insert("pad", json!("p".repeat(n)));
        r
    };
    log.append(&padded(100)).unwrap();
    let first = usize::try_from(fs::metadata(log.live_path()).unwrap().len()).unwrap();
    log.append(&padded(0)).unwrap();
    let both = usize::try_from(fs::metadata(log.live_path()).unwrap().len()).unwrap();
    let empty_line = both - first;
    log.append(&padded(MAX_RECORD_BYTES - both - empty_line))
        .unwrap();
    assert_eq!(fs::metadata(log.live_path()).unwrap().len(), cap);
    assert!(log.append(&LogRecord::at(1, "hit", None)).unwrap().rotated);
    assert_eq!(fs::metadata(log.rotated_path()).unwrap().len(), cap);
    log.append(&LogRecord::at(2, "hit", None)).unwrap();
}

/// Security r2 proof of concept (K3): an ancestor above the parent swapped for a symlink to the user's
/// other directory right after the parent's `mkdir` redirects nothing. The parent is made and
/// opened relative to the grandparent opened before, and no mode is ever changed, so the
/// other directory keeps its mode and gets no log; the log is made in the real (moved) tree.
#[test]
fn reviewer_security_ancestor_swap_redirects_chmod() {
    let tmp = tempfile::tempdir().unwrap();
    let x = tmp.path().join("x");
    fs::create_dir(&x).unwrap();
    let home = tmp.path().join("home");
    let victim = home.join("y");
    fs::create_dir_all(&victim).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o755)).unwrap();
    let dir = x.join("y").join("serve-log");
    let moved = tmp.path().join("x-moved");
    let (from, to, target) = (x.clone(), moved.clone(), home.clone());
    super::file::AFTER_PARENT_MKDIR.with(|h| {
        *h.borrow_mut() = Some(Box::new(move || {
            fs::rename(&from, &to).unwrap();
            std::os::unix::fs::symlink(&target, &from).unwrap();
        }));
    });
    let result = ServeLog::in_dir(&dir).append(&record("hit"));
    assert_eq!(mode(&victim), 0o755, "the other directory was chmodded");
    assert!(fs::read_dir(&victim).unwrap().next().is_none());
    result.unwrap();
    let made = moved.join("y");
    assert_eq!(mode(&made), 0o700);
    assert!(made.join("serve-log").join(LIVE_FILE).is_file());
}
