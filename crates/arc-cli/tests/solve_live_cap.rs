//! B8 (M5/10b2): the per-call cap on the live path, through the binary, with a
//! private HOME and a loopback base URL (no external network): a question whose S worst case is
//! over $0.50 is refused before any call ("nothing was sent").
#![allow(clippy::unwrap_used, clippy::panic)]

use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Stdio};

#[test]
fn live_cap_refuses_before_any_call() {
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    // 32 KiB of text: S's worst case is over $0.50 (solve's unit test shows it).
    std::fs::write(dir.path().join("q"), "q".repeat(32 * 1024)).unwrap();
    let out = dir.path().join("t.txt");
    let res = Command::new(env!("CARGO_BIN_EXE_arc"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &home)
        .env("XDG_STATE_HOME", home.join("state"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("ARC_LIVE", "1")
        .env("ANTHROPIC_API_KEY", "sk-ant-test-not-a-real-key")
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9")
        .env("ARC_BUDGET_USD", "5")
        .arg("solve")
        .arg("--question")
        .arg(dir.path().join("q"))
        .arg("--out")
        .arg(&out)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&res.stderr);
    assert_eq!(res.status.code(), Some(1), "{err}");
    assert!(err.contains("nothing was sent"), "{err}");
    // E6's refusal against B8's $0.50, not the question reader's (Codex r3 1).
    assert!(err.contains("S may cost up to"), "{err}");
    assert!(err.contains("over the per-serve cap of $0.5"), "{err}");
    assert!(!err.contains("--question"), "{err}");
    assert!(!out.exists());
}
