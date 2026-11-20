//! E2E smoke test: the `arc` binary runs and prints the role → model table.
//! Test binaries named `e2e*` run in `scripts/gate full` (see docs/ORCHESTRATION.md).

use std::process::Command;

#[test]
fn prints_role_table_with_env_override() {
    let out = Command::new(env!("CARGO_BIN_EXE_arc"))
        .env("ARC_MODEL_TARGET", "test-target-model")
        .output()
        .expect("run arc");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).expect("utf-8");
    assert!(stdout.contains("T (Target): test-target-model"), "{stdout}");
    assert!(stdout.contains("S (Source): claude-opus-5-5"), "{stdout}");
}
