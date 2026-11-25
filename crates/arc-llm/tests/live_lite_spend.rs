//! `arc-live-lite-spend` (D64), the read-out `scripts/live-lite` builds and runs: it reads the
//! ledger under `HOME` (the wrapper pins it and clears `XDG_*`), prints the live-lite month spend
//! as digits, exits 6 on a ledger the guard refuses and 64 on any argument. Never the network.

// The ledger's safety checks and this file's helpers are Unix-only.
#![cfg(unix)]
// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::fs;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The ledger `default_ledger_path` gives under `home` with `XDG_*` unset.
fn ledger_under(home: &Path) -> PathBuf {
    let state = if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else {
        home.join(".local").join("state")
    };
    state.join("reasoning-cache").join("ledger.jsonl")
}

fn write_ledger(path: &Path, text: &str) {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path.parent().unwrap())
        .unwrap();
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
}

fn reserve(id: &str, run: &str, ts: &str, estimate: u64) -> String {
    format!(
        "{{\"v\":1,\"ts\":\"{ts}\",\"kind\":\"reserve\",\"reservation_id\":\"{id}\",\
         \"run_id\":\"{run}\",\"role\":\"S\",\"model\":\"claude-haiku-5-5\",\
         \"estimate_micro_usd\":{estimate}}}\n"
    )
}

fn settle(id: &str, run: &str, cost: u64) -> String {
    format!(
        "{{\"v\":1,\"ts\":\"2099-12-01T00:00:00Z\",\"kind\":\"settle\",\"reservation_id\":\"{id}\",\
         \"run_id\":\"{run}\",\"role\":\"S\",\"model\":\"claude-haiku-5-5\",\
         \"cost_micro_usd\":{cost},\"by_model\":{{\"claude-haiku-5-5\":{cost}}}}}\n"
    )
}

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_arc-live-lite-spend"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap()
}

fn home() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).unwrap();
    d
}

/// No ledger: 0, nothing created. A ledger: only marked runs of this month (a far-future date
/// counts, as for the guard; a far-past one does not), settled at cost, open at estimate.
#[test]
fn prints_the_live_lite_month_spend() {
    let h = home();
    let out = run(h.path(), &[]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "0\n");
    assert!(!ledger_under(h.path()).parent().unwrap().exists());

    let future = "2099-12-01T00:00:00Z";
    let text = [
        reserve("r1", "live-lite-20990101T000000Z-1", future, 100),
        settle("r1", "live-lite-20990101T000000Z-1", 40),
        reserve("r2", "live-lite-20990101T000000Z-1", future, 7),
        reserve("r3", "20990101T000000Z-2", future, 1_000_000),
        reserve(
            "r4",
            "live-lite-20200101T000000Z-3",
            "2020-01-15T00:00:00Z",
            50_000_000,
        ),
    ]
    .concat();
    write_ledger(&ledger_under(h.path()), &text);
    let out = run(h.path(), &[]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "47\n");
}

/// A ledger the guard refuses: exit 6, one line on stderr, nothing on stdout.
#[test]
fn refused_ledger_exits_6() {
    let h = home();
    let path = ledger_under(h.path());
    write_ledger(&path, "not json\n");
    let out = run(h.path(), &[]);
    assert_eq!(out.status.code(), Some(6), "{out:?}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains("corrupt budget ledger"), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    write_ledger(
        &path,
        &reserve("r1", "live-lite-x", "2099-12-01T00:00:00Z", 1),
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(run(h.path(), &[]).status.code(), Some(6));
}

/// Any argument is a usage error.
#[test]
fn arguments_are_a_usage_error() {
    let h = home();
    for args in [&["--help"][..], &["x"], &[""]] {
        let out = run(h.path(), args);
        assert_eq!(out.status.code(), Some(64), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    }
}
