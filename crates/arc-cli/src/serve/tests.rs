//! G1's order (calibration trust, `--replay`, the calibration's profile, the store key, the
//! open), G5's serve side and logging, and the interrupt (M5/08g). In process, with an
//! embedder that loads without weights, a key in a temp directory, a recording environment
//! lookup and an injected serve-log directory; no cache is built here (`e2e_serve_cli`
//! serves real ones).

#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;

use arc_build::EmbedderIdentity;
use arc_embed::{EMBEDDING_DIM, FakeEmbedder};
use arc_serve::MaxServeCost;
use serde_json::Value;

use super::*;
use crate::args::EmbedderSource;
use crate::embedder::Selected;

/// The fake embedder's profile (`EmbedderIdentity::for_tests`).
fn fake_profile() -> String {
    EmbedderIdentity::for_tests(EMBEDDING_DIM)
        .profile()
        .to_owned()
}

/// A calibration file's bytes for `profile`.
fn calibration_for(profile: &str) -> Vec<u8> {
    serde_json::json!({"format": "arc-serve-calibration", "version": 1, "profile": profile,
                       "min_score": 0.5, "min_margin": 0.05})
    .to_string()
    .into_bytes()
}

/// A private temp directory (`0700`) with a question, a calibration for the fake embedder
/// (`0600`) and a replay directory; the store, the key and the serve log are paths under it.
struct Fixture {
    dir: tempfile::TempDir,
}

/// What the question file holds.
const QUESTION: &str = "What is 1/2 + 1/3?";

impl Fixture {
    fn new() -> Self {
        let mut builder = tempfile::Builder::new();
        builder.permissions(std::fs::Permissions::from_mode(0o700));
        let dir = builder.tempdir().unwrap();
        let f = Self { dir };
        std::fs::write(f.path("question.txt"), QUESTION).unwrap();
        std::fs::create_dir(f.path("cal")).unwrap();
        std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(f.calibration(), calibration_for(&fake_profile())).unwrap();
        std::fs::set_permissions(f.calibration(), std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::create_dir(f.path("replay")).unwrap();
        f
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn calibration(&self) -> PathBuf {
        self.path("cal").join("calibration.json")
    }

    fn args(&self, replay: bool) -> ServeArgs {
        ServeArgs {
            question: self.path("question.txt"),
            store: self.path("store"),
            calibration: self.calibration(),
            replay: replay.then(|| self.path("replay")),
            embedder: if replay {
                EmbedderSource::Recorded
            } else {
                EmbedderSource::Gemma
            },
            embedding_dim: EMBEDDING_DIM,
            max_serve_cost: MaxServeCost::from_usd(0.5).unwrap(),
            log_raw_question: false,
            trace: None,
            record_fixtures: false,
            record_embeddings: None,
        }
    }

    fn log_dir(&self) -> PathBuf {
        self.path("state").join("reasoning-cache").join("serve-log")
    }

    /// The serve log's records (none when the live file does not exist).
    fn records(&self) -> Vec<Value> {
        match std::fs::read_to_string(self.log_dir().join(arc_serve::log::LIVE_FILE)) {
            Ok(text) => text
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

/// An embedder setup that loads without weights (the fake, under its test identity).
#[allow(clippy::unnecessary_wraps, reason = "the `ServeSetup` signature")]
fn loads(_: &Choice<'_>, _: &Path, _: &dyn Fn(&str) -> Option<String>) -> Result<Selected, String> {
    Ok(Selected {
        embedder: Arc::new(FakeEmbedder::new(EMBEDDING_DIM).unwrap()),
        identity: EmbedderIdentity::for_tests(EMBEDDING_DIM),
        line: "embedder: test fake".to_owned(),
    })
}

/// How a test run is wired: the key step and when (if ever) the first signal arrives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wiring {
    /// A key under the fixture, no signal.
    Plain,
    /// The key step fails (an unreadable store key).
    NoKey,
    /// The first signal arrives during the embedder's setup.
    SignalAtEmbedder,
    /// The first signal arrives once the key was read: the serve future is then dropped.
    SignalAtServe,
    /// The first signal arrives during the key step, which then fails (Codex r4 M3).
    SignalAtFailedKey,
    /// The signal handlers cannot be installed (Codex r4 M4).
    NoSignals,
}

/// Runs the serve with a lookup that records every variable it is asked for; the result,
/// those variables and stdout.
fn serve_wired(
    f: &Fixture,
    args: &ServeArgs,
    log: Option<&Path>,
    wiring: Wiring,
) -> (Result<(), RunError>, Vec<String>, String) {
    let read = RefCell::new(Vec::new());
    let lookup = |k: &str| {
        read.borrow_mut().push(k.to_owned());
        None
    };
    let sender = Mutex::new(None);
    let signals = || {
        if wiring == Wiring::NoSignals {
            return Err(io::Error::other("no handlers (test)"));
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        if wiring == Wiring::SignalAtEmbedder {
            tx.send("SIGTERM").unwrap();
        } else {
            *sender.lock().unwrap() = Some(tx);
        }
        Ok(rx)
    };
    let key_path = f.path("keys").join("store.key");
    let key = || {
        if matches!(wiring, Wiring::SignalAtServe | Wiring::SignalAtFailedKey)
            && let Some(tx) = sender.lock().unwrap().take()
        {
            tx.send("SIGINT").unwrap();
        }
        match wiring {
            Wiring::NoKey | Wiring::SignalAtFailedKey => {
                Err("store key: cannot read it (test)".to_owned())
            }
            _ => StoreKey::at(&key_path).map_err(|e| e.to_string()),
        }
    };
    let hooks = Hooks {
        serve_log: log,
        key: &key,
        signals: &signals,
        embedder: &loads,
    };
    let mut out = Vec::new();
    let result = run_with(args, &lookup, &hooks, &mut out);
    (result, read.into_inner(), String::from_utf8(out).unwrap())
}

fn serve(f: &Fixture, args: &ServeArgs, log: Option<&Path>) -> (Result<(), RunError>, Vec<String>) {
    let (result, read, out) = serve_wired(f, args, log, Wiring::Plain);
    assert!(out.is_empty(), "{out}");
    (result, read)
}

/// The replay serve got past every check before the client and the key: it stops at the
/// open (no cache in the fixture), exit 1.
fn assert_reached_open(result: Result<(), RunError>) {
    let e = result.unwrap_err();
    assert_eq!(e.code, 1, "{}", e.message);
    assert!(e.message.contains("opening the cache in"), "{}", e.message);
}

/// The live serve got past every check before the client: the live gate refuses (no
/// `ARC_LIVE` in the test lookup), exit 1.
fn assert_reached_live_gate(result: Result<(), RunError>, read: &[String]) {
    let e = result.unwrap_err();
    assert_eq!(e.code, 1, "{}", e.message);
    assert!(
        e.message.contains("live runs need ARC_LIVE=1"),
        "{}",
        e.message
    );
    assert!(read.iter().any(|k| k == "ARC_LIVE"), "{read:?}");
}

/// Refused before the client: exit 1, the file and the cause named, no variable read
/// (`ARC_LIVE`, the key, the budget), no store created.
fn assert_refused_before_client(f: &Fixture, args: &ServeArgs, needle: &str) {
    let (result, read) = serve(f, args, Some(&f.log_dir()));
    let e = result.unwrap_err();
    assert_eq!(e.code, 1, "{}", e.message);
    assert!(e.message.contains("--calibration"), "{}", e.message);
    assert!(e.message.contains(needle), "{needle}: {}", e.message);
    assert!(e.message.contains("nothing was sent"), "{}", e.message);
    assert!(read.is_empty(), "variables read: {read:?}");
    assert!(!args.store.exists());
    assert!(!f.path("state").exists());
}

/// The hint a trust refusal carries (and no other calibration error).
const TRUST_HINT: &str =
    "(a live serve trusts the calibration only when nobody else could have written it)";

#[test]
fn live_group_writable_calibration_refused_before_client() {
    let f = Fixture::new();
    for mode in [0o620, 0o602, 0o666] {
        std::fs::set_permissions(f.calibration(), std::fs::Permissions::from_mode(mode)).unwrap();
        assert_refused_before_client(&f, &f.args(false), "group or world writable");
        // 08g review T-m6: the trust hint is shown on a trust refusal.
        assert_refused_before_client(&f, &f.args(false), TRUST_HINT);
    }
    // The same file is read on a replay serve (free), which then reaches the open.
    let (result, _) = serve(&f, &f.args(true), None);
    assert_reached_open(result);
    // A foreign owner where the platform allows it without root: `/etc/hosts` is root's.
    if !rustix::process::geteuid().is_root() {
        let mut args = f.args(false);
        args.calibration = PathBuf::from("/etc/hosts");
        assert_refused_before_client(&f, &args, "owned by uid 0");
    }
    // A trusted file reaches the live gate.
    std::fs::set_permissions(f.calibration(), std::fs::Permissions::from_mode(0o600)).unwrap();
    let (result, read) = serve(&f, &f.args(false), None);
    assert_reached_live_gate(result, &read);
}

/// 08g review T-m3: a live serve given the calibration as a bare file name
/// (`--calibration calibration.json`, the working directory its directory) passes the trust
/// read (the parent of a bare name is the working directory, not the empty path) and reaches
/// the live gate. nextest runs each test in its own process, so changing the working
/// directory touches no other test.
#[test]
fn live_bare_relative_calibration_name_is_trusted() {
    let f = Fixture::new();
    std::env::set_current_dir(f.path("cal")).unwrap();
    let mut args = f.args(false);
    args.calibration = PathBuf::from("calibration.json");
    let (result, read) = serve(&f, &args, None);
    assert_reached_live_gate(result, &read);
    // The same bare name in a group-writable working directory is refused.
    std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o770)).unwrap();
    let (result, _) = serve(&f, &args, None);
    let e = result.unwrap_err();
    assert!(e.message.contains(TRUST_HINT), "{}", e.message);
    std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn live_calibration_symlink_or_writable_parent_refused() {
    let f = Fixture::new();
    let link = f.path("cal").join("link.json");
    std::os::unix::fs::symlink(f.calibration(), &link).unwrap();
    let mut args = f.args(false);
    args.calibration.clone_from(&link);
    assert_refused_before_client(&f, &args, "symlink");
    // A symlinked directory above the parent is trusted (as D45's ancestors).
    let alias = f.path("alias");
    std::os::unix::fs::symlink(f.path("cal"), &alias).unwrap();
    let mut via_alias = f.args(false);
    via_alias.calibration = alias.join("calibration.json");
    let (result, read) = serve(&f, &via_alias, None);
    assert_reached_live_gate(result, &read);
    // Group or world writable parent without the sticky bit: refused; sticky: accepted.
    for mode in [0o770, 0o707, 0o777] {
        std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(mode)).unwrap();
        assert_refused_before_client(&f, &f.args(false), "directory is group or world");
    }
    std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o1777)).unwrap();
    let (result, read) = serve(&f, &f.args(false), None);
    assert_reached_live_gate(result, &read);
    // A replay serve skips the trust checks: the symlink in a writable parent is read.
    std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o777)).unwrap();
    let mut replayed = f.args(true);
    replayed.calibration = link;
    let (result, read) = serve(&f, &replayed, None);
    assert_reached_open(result);
    assert!(read.iter().all(|k| k != "ARC_LIVE"), "{read:?}");
    std::fs::set_permissions(f.path("cal"), std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn oversized_calibration_and_missing_replay_directory_are_refused() {
    let f = Fixture::new();
    std::fs::write(
        f.calibration(),
        vec![b' '; arc_serve::MAX_CALIBRATION_BYTES + 1],
    )
    .unwrap();
    assert_refused_before_client(&f, &f.args(false), "larger than its cap of 65536");
    // A size error is not a trust refusal: no trust hint (08g review T-m6).
    let (result, _) = serve(&f, &f.args(false), None);
    let e = result.unwrap_err();
    assert!(!e.message.contains(TRUST_HINT), "{}", e.message);
    std::fs::write(f.calibration(), b"{}").unwrap();
    let mut args = f.args(true);
    args.replay = Some(f.path("no-such-replay"));
    let (result, _) = serve(&f, &args, Some(&f.log_dir()));
    let e = result.unwrap_err();
    assert!(e.message.contains("not a directory"), "{}", e.message);
    // A calibration that does not parse is an input-file error: refused before the client,
    // with no log record.
    let (result, read) = serve(&f, &f.args(false), Some(&f.log_dir()));
    let e = result.unwrap_err();
    assert!(e.message.contains("is not valid"), "{}", e.message);
    assert!(read.is_empty(), "{read:?}");
    assert!(f.records().is_empty(), "{:?}", f.records());
}

/// G5's serve side (the binary test covers symlinked and case-variant paths with a real
/// private `HOME`): a proven overlap refuses, nothing created or logged; an unresolvable log
/// path is a log failure and the serve goes on; an unresolvable store refuses.
#[test]
fn serve_store_path_rule() {
    let f = Fixture::new();
    let log = f.log_dir();
    std::fs::create_dir_all(&log).unwrap();
    let containing = f.path("state").join("reasoning-cache");
    for store in [log.clone(), log.join("inner"), containing] {
        let mut args = f.args(true);
        args.store.clone_from(&store);
        let (result, _) = serve(&f, &args, Some(&log));
        let e = result.unwrap_err();
        assert_eq!(e.code, 1);
        assert!(e.message.contains("serve log directory"), "{}", e.message);
        assert!(!log.join("inner").exists());
        assert!(f.records().is_empty(), "{:?}", f.records());
    }
    // A dangling symlink at the log directory: not a refusal (the open is reached), and
    // nothing is logged (there is no log).
    let dangling = f.path("dangling-state");
    std::fs::create_dir(&dangling).unwrap();
    let dangling_log = dangling.join("serve-log");
    std::os::unix::fs::symlink(f.path("nowhere"), &dangling_log).unwrap();
    let (result, _) = serve(&f, &f.args(true), Some(&dangling_log));
    assert_reached_open(result);
    assert!(!f.path("nowhere").exists());
    // A dangling symlink as the store: refused.
    let mut args = f.args(true);
    args.store = f.path("dangling-store");
    std::os::unix::fs::symlink(f.path("nowhere"), &args.store).unwrap();
    let (result, _) = serve(&f, &args, Some(&log));
    let e = result.unwrap_err();
    assert!(e.message.contains("cannot resolve"), "{}", e.message);
    // A store holding the key directory (D58 c): refused after the key, with no record.
    let mut args = f.args(true);
    args.store = f.path("keys");
    let (result, _) = serve(&f, &args, Some(&log));
    let e = result.unwrap_err();
    assert!(e.message.contains("signing key"), "{}", e.message);
    assert!(f.records().is_empty(), "{:?}", f.records());
    // No log directory at all (no state directory): nothing to compare.
    let (result, _) = serve(&f, &f.args(true), None);
    assert_reached_open(result);
}

/// Spec review M3: the calibration is parsed against the loaded embedder's profile; another
/// profile is refused before the client (no variable read, live serve), and logged as one
/// error record without a digest (the key was not read).
#[test]
fn calibration_profile_mismatch_refused_before_client() {
    let f = Fixture::new();
    std::fs::write(f.calibration(), calibration_for(&"0".repeat(64))).unwrap();
    let (result, read) = serve(&f, &f.args(false), Some(&f.log_dir()));
    let e = result.unwrap_err();
    assert_eq!(e.code, 1, "{}", e.message);
    assert!(e.message.contains("embedder profile"), "{}", e.message);
    assert!(e.message.contains(&fake_profile()), "{}", e.message);
    assert!(e.message.contains("nothing was sent"), "{}", e.message);
    assert!(read.is_empty(), "variables read: {read:?}");
    assert!(!f.path("keys").exists(), "the key was read");
    let records = f.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["outcome"], "error");
    assert_eq!(records[0]["reason"], "calibration-profile");
    assert_eq!(records[0]["question_bytes"], QUESTION.len());
    assert!(records[0].get("question_digest").is_none(), "{records:?}");
}

/// G5: an error after the question was read and before the serve is one error record: an
/// unreadable store key (no digest: the key was not read) and a refused open (with the
/// digest). Nothing goes to stdout.
#[test]
fn serve_error_after_question_logs_one_error_record() {
    let f = Fixture::new();
    let (result, _, out) = serve_wired(&f, &f.args(true), Some(&f.log_dir()), Wiring::NoKey);
    let e = result.unwrap_err();
    assert_eq!(e.code, 1);
    assert!(
        e.message.contains("store key: cannot read it"),
        "{}",
        e.message
    );
    assert!(out.is_empty(), "{out}");
    let records = f.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["outcome"], "error");
    assert_eq!(records[0]["reason"], "store-key");
    assert!(records[0].get("question_digest").is_none(), "{records:?}");
    assert!(records[0].get("raw").is_none(), "{records:?}");
    // A refused open (no cache in the store directory): one more record, with the digest.
    std::fs::create_dir(f.path("store")).unwrap();
    let mut args = f.args(true);
    args.log_raw_question = true;
    let (result, _) = serve(&f, &args, Some(&f.log_dir()));
    assert_reached_open(result);
    let records = f.records();
    assert_eq!(records.len(), 2, "{records:?}");
    assert_eq!(records[1]["outcome"], "error");
    assert_eq!(records[1]["reason"], "store");
    let digest = records[1]["question_digest"].as_str().unwrap();
    assert!(!digest.is_empty(), "{records:?}");
    // The error record has no raw part, even with --log-raw-question.
    assert!(records[1].get("raw").is_none(), "{records:?}");
    assert!(!records[1].to_string().contains(QUESTION));
}

/// G2, D53: the first signal drops the serve future (here once the key was read, so the
/// open is the future dropped) and the run ends with 130 and `interrupted (<signal>)`, no
/// answer and no record; a signal during the embedder's setup is honoured as it returns.
#[test]
fn interrupted_serve_exits_130() {
    let f = Fixture::new();
    std::fs::create_dir(f.path("store")).unwrap();
    let (result, _, out) =
        serve_wired(&f, &f.args(true), Some(&f.log_dir()), Wiring::SignalAtServe);
    let e = result.unwrap_err();
    assert_eq!(e.code, INTERRUPTED, "{}", e.message);
    assert_eq!(e.message, "interrupted (SIGINT)");
    assert!(out.is_empty(), "{out}");
    assert!(f.records().is_empty(), "{:?}", f.records());
    let (result, _, _) = serve_wired(
        &f,
        &f.args(true),
        Some(&f.log_dir()),
        Wiring::SignalAtEmbedder,
    );
    let e = result.unwrap_err();
    assert_eq!(e.code, INTERRUPTED, "{}", e.message);
    assert!(
        e.message
            .starts_with("interrupted (SIGTERM) while the embedder"),
        "{}",
        e.message
    );
    assert!(f.records().is_empty(), "{:?}", f.records());
}

/// Codex r4 M3: a first signal that arrives during a setup step that then fails (here the
/// store key) still ends the run with 130, after the step's error record.
#[test]
fn a_signal_during_a_failing_setup_step_exits_130() {
    let f = Fixture::new();
    let (result, _, out) = serve_wired(
        &f,
        &f.args(true),
        Some(&f.log_dir()),
        Wiring::SignalAtFailedKey,
    );
    let e = result.unwrap_err();
    assert_eq!(e.code, INTERRUPTED, "{}", e.message);
    assert!(
        e.message.starts_with("interrupted (SIGINT)"),
        "{}",
        e.message
    );
    assert!(out.is_empty(), "{out}");
    let records = f.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["reason"], "store-key");
}

/// Codex r4 M4: signal handlers that cannot be installed are an error after the question was
/// read and the store-path checks passed: exit 1 and one `signals` error record (no digest).
#[test]
fn signal_setup_failure_logs_one_error_record() {
    let f = Fixture::new();
    let (result, read, out) = serve_wired(&f, &f.args(true), Some(&f.log_dir()), Wiring::NoSignals);
    let e = result.unwrap_err();
    assert_eq!(e.code, 1, "{}", e.message);
    assert!(
        e.message.contains("signal handlers: no handlers (test)"),
        "{}",
        e.message
    );
    assert!(out.is_empty(), "{out}");
    assert!(
        read.is_empty(),
        "nothing read before the embedder: {read:?}"
    );
    let records = f.records();
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0]["outcome"], "error");
    assert_eq!(records[0]["reason"], "signals");
    assert!(records[0].get("question_digest").is_none(), "{records:?}");
}

/// A live serve (`--record-fixtures` or not) whose lookup answers `vars`, with the fake
/// embedder, a key under the fixture, no serve log and no signal. The client is the paid one
/// `vars` configure; nothing is sent, since the fixture has no store (the open stops there,
/// after E1's checks). The result and the variables read.
fn serve_live_with(
    f: &Fixture,
    args: &ServeArgs,
    vars: &[(&str, String)],
) -> (Result<(), RunError>, Vec<String>) {
    let read = RefCell::new(Vec::new());
    let lookup = |k: &str| {
        read.borrow_mut().push(k.to_owned());
        vars.iter()
            .find(|(name, _)| *name == k)
            .map(|(_, v)| v.clone())
    };
    // The sender is kept until the run ends: no signal ever arrives.
    let senders = RefCell::new(Vec::new());
    let signals = || {
        let (tx, rx) = tokio::sync::oneshot::channel();
        senders.borrow_mut().push(tx);
        Ok(rx)
    };
    let key_path = f.path("keys").join("store.key");
    let key = || StoreKey::at(&key_path).map_err(|e| e.to_string());
    let hooks = Hooks {
        serve_log: None,
        key: &key,
        signals: &signals,
        embedder: &loads,
    };
    let mut out = Vec::new();
    let result = run_with(args, &lookup, &hooks, &mut out);
    assert!(out.is_empty(), "{}", String::from_utf8_lossy(&out));
    (result, read.into_inner())
}

/// A paid, recording environment: `ARC_LIVE=1`, a test key, a run cap, `ARC_RECORD=1` and a
/// private fixture directory under `f`.
fn recording_vars(f: &Fixture) -> Vec<(&'static str, String)> {
    let fixtures = f.path("fixtures");
    std::fs::create_dir_all(&fixtures).unwrap();
    std::fs::set_permissions(&fixtures, std::fs::Permissions::from_mode(0o700)).unwrap();
    vec![
        ("ARC_LIVE", "1".to_owned()),
        ("ANTHROPIC_API_KEY", "sk-ant-test-not-a-real-key".to_owned()),
        ("ARC_BUDGET_USD", "5".to_owned()),
        ("ARC_RECORD", "1".to_owned()),
        ("ARC_FIXTURES_DIR", fixtures.to_str().unwrap().to_owned()),
    ]
}

/// M5/10b2 B7: with `--record-fixtures`, each committed variant passes E1 with `ARC_RECORD=1`
/// on a paid client (the open goes on to the store, missing here: nothing is sent); without
/// the flag E1 still refuses the same serve.
#[test]
fn serve_record_fixtures_lifts_e1_for_each_committed_variant() {
    let f = Fixture::new();
    let vars = recording_vars(&f);
    for (name, bytes) in demo::DEMO_QUESTIONS {
        std::fs::write(f.path("question.txt"), bytes).unwrap();
        let mut args = f.args(false);
        args.record_fixtures = true;
        let (result, read) = serve_live_with(&f, &args, &vars);
        let e = result.unwrap_err();
        assert_eq!(e.code, 1, "{name}: {}", e.message);
        assert!(
            e.message.contains("opening the cache in"),
            "{name}: {}",
            e.message
        );
        assert!(
            !e.message.contains("never records"),
            "{name}: {}",
            e.message
        );
        assert!(read.iter().any(|k| k == "ARC_RECORD"), "{name}: {read:?}");
        args.record_fixtures = false;
        let (result, _) = serve_live_with(&f, &args, &vars);
        let e = result.unwrap_err();
        assert_eq!(e.code, 1, "{name}: {}", e.message);
        assert!(
            e.message
                .contains("a serve session never records its exchanges"),
            "{name}: {}",
            e.message
        );
    }
    let recorded: Vec<_> = std::fs::read_dir(f.path("fixtures")).unwrap().collect();
    assert!(recorded.is_empty(), "{recorded:?}");
}

/// M5/10b2 B7: any other question (here also a variant with one more byte) is refused, exit 1,
/// before any variable is read or anything created: no client, nothing sent; the message names
/// the rule and never the question.
#[test]
fn serve_record_fixtures_refuses_other_questions_with_nothing_sent() {
    let f = Fixture::new();
    let vars = recording_vars(&f);
    let mut near = demo::DEMO_QUESTIONS[0].1.to_vec();
    near.push(b'\n');
    for question in [QUESTION.as_bytes(), &near] {
        std::fs::write(f.path("question.txt"), question).unwrap();
        let mut args = f.args(false);
        args.record_fixtures = true;
        let (result, read) = serve_live_with(&f, &args, &vars);
        let e = result.unwrap_err();
        assert_eq!(e.code, 1, "{}", e.message);
        assert!(
            e.message
                .contains("--record-fixtures records only the committed showcase questions"),
            "{}",
            e.message
        );
        assert!(e.message.contains("nothing was sent"), "{}", e.message);
        let shown = String::from_utf8_lossy(question);
        assert!(!e.message.contains(shown.trim()), "{}", e.message);
        assert!(read.is_empty(), "variables read: {read:?}");
        assert!(!args.store.exists());
        assert!(!f.path("keys").exists());
    }
    // Before the calibration is read (Codex r2a 7): a missing one does not mask the rule.
    std::fs::remove_file(f.calibration()).unwrap();
    let mut args = f.args(false);
    args.record_fixtures = true;
    let e = serve_live_with(&f, &args, &vars).0.unwrap_err();
    assert!(
        e.message
            .contains("--record-fixtures records only the committed showcase questions"),
        "{}",
        e.message
    );
    let recorded: Vec<_> = std::fs::read_dir(f.path("fixtures")).unwrap().collect();
    assert!(recorded.is_empty(), "{recorded:?}");
}

/// M5/10b2 B7 (Codex r2a 5): `--record-fixtures` without `ARC_RECORD=1` would serve paid and
/// record nothing, so it is refused (exit 1) before the store, the client or any other
/// variable.
#[test]
fn serve_record_fixtures_needs_arc_record() {
    let f = Fixture::new();
    std::fs::write(f.path("question.txt"), demo::DEMO_QUESTIONS[0].1).unwrap();
    let mut args = f.args(false);
    args.record_fixtures = true;
    for record in [None, Some("0"), Some("")] {
        let mut vars = recording_vars(&f);
        vars.retain(|(name, _)| *name != "ARC_RECORD");
        vars.extend(record.map(|v| ("ARC_RECORD", v.to_owned())));
        let (result, read) = serve_live_with(&f, &args, &vars);
        let e = result.unwrap_err();
        assert_eq!(e.code, 1, "{}", e.message);
        assert!(
            e.message.contains("--record-fixtures needs ARC_RECORD=1"),
            "{}",
            e.message
        );
        assert_eq!(read, ["ARC_RECORD"]);
        assert!(!f.path("keys").exists());
    }
}

/// the serve's record-embeddings directory reaches the embedder setup as
/// `Choice::record`, with the store directory (B7: every vector the serve embeds is recorded).
#[test]
fn serve_record_embeddings_reaches_the_embedder_setup() {
    let f = Fixture::new();
    let vars = recording_vars(&f);
    std::fs::write(f.path("question.txt"), demo::DEMO_QUESTIONS[0].1).unwrap();
    let dir = f.path("emb");
    let check = |rec: bool| {
        let mut args = f.args(false);
        args.record_fixtures = true;
        args.record_embeddings = rec.then(|| dir.clone());
        let seen: RefCell<Option<(Option<PathBuf>, PathBuf)>> = RefCell::new(None);
        let hook = |c: &Choice, store: &Path, _: &dyn Fn(&str) -> Option<String>| {
            seen.replace(Some((c.record.map(Path::to_path_buf), store.to_path_buf())));
            Err::<Selected, String>("stop here".to_owned())
        };
        let lookup = |k: &str| {
            vars.iter()
                .find(|(name, _)| *name == k)
                .map(|(_, v)| v.clone())
        };
        let senders = RefCell::new(Vec::new());
        let signals = || {
            let (tx, rx) = tokio::sync::oneshot::channel();
            senders.borrow_mut().push(tx);
            Ok(rx)
        };
        let key_path = f.path("keys").join("store.key");
        let key = || StoreKey::at(&key_path).map_err(|e| e.to_string());
        let hooks = Hooks {
            serve_log: None,
            key: &key,
            signals: &signals,
            embedder: &hook,
        };
        let mut out = Vec::new();
        let _ = run_with(&args, &lookup, &hooks, &mut out);
        let (record, store) = seen.into_inner().expect("the embedder setup ran");
        assert_eq!(record, rec.then(|| dir.clone()), "rec={rec}");
        assert_eq!(store, args.store);
    };
    check(true);
    check(false);
}
