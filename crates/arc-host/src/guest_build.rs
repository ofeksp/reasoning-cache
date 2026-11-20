//! Building a guest crate into a `wasm32-wasip2` component with cargo (D30).
//!
//! Cargo and rustc run on the host, **outside** the wasm sandbox. This is the bare build
//! primitive: it must only be pointed at host-owned crates. LLM-written code reaches it only
//! through the D30 source gate (slice 01b) and M4's builder.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::HostError;

/// The compilation target of every cache function (D30).
pub const GUEST_TARGET: &str = "wasm32-wasip2";

/// Captured build output kept in [`HostError::GuestBuild`].
const MAX_LOG_BYTES: usize = 8 * 1024;

/// Environment variables from an outer build or test run that would change the guest build.
const SCRUBBED_VARS: [&str; 6] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTC",
    "CARGO",
];

/// Builds `package` of the workspace at `manifest` in release mode for [`GUEST_TARGET`] and
/// returns the path of its component, `<target_dir>/wasm32-wasip2/release/<package>.wasm`
/// (with `-` → `_`).
///
/// Runs `cargo build --release --locked --offline` with `CARGO_TARGET_DIR=<target_dir>`, after
/// removing `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `RUSTC_WRAPPER` (and `RUSTC`,
/// `RUSTC_WORKSPACE_WRAPPER`, `CARGO`) and every inherited `CARGO_*` variable except
/// `CARGO_HOME`. A failed build returns [`HostError::GuestBuild`] with the truncated output.
pub fn build_guest(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
) -> Result<PathBuf, HostError> {
    let valid_name = !package.is_empty()
        && !package.starts_with('-')
        && package
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !valid_name {
        return Err(HostError::GuestBuild(format!(
            "invalid package name {package:?}"
        )));
    }

    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release", "--locked", "--offline", "--target"])
        .arg(GUEST_TARGET)
        .arg("-p")
        .arg(package)
        .arg("--manifest-path")
        .arg(manifest);
    for (key, _) in std::env::vars_os() {
        let Some(key) = key.to_str() else { continue };
        if (key.starts_with("CARGO_") && key != "CARGO_HOME") || SCRUBBED_VARS.contains(&key) {
            cmd.env_remove(key);
        }
    }
    // Set after the scrub, which removes any inherited `CARGO_TARGET_DIR`.
    cmd.env("CARGO_TARGET_DIR", target_dir);
    if let Some(dir) = manifest.parent().filter(|d| !d.as_os_str().is_empty()) {
        // rustup resolves the toolchain from the working directory (`rust-toolchain.toml`).
        cmd.current_dir(dir);
    }

    let out = cmd
        .output()
        .map_err(|e| HostError::GuestBuild(format!("cannot run cargo: {e}")))?;
    if !out.status.success() {
        let mut log = String::from_utf8_lossy(&out.stderr).into_owned();
        log.push_str(&String::from_utf8_lossy(&out.stdout));
        if log.len() > MAX_LOG_BYTES {
            let cut = (0..=MAX_LOG_BYTES)
                .rev()
                .find(|&i| log.is_char_boundary(i))
                .unwrap_or(0);
            log.truncate(cut);
            log.push_str("\n[truncated]");
        }
        return Err(HostError::GuestBuild(format!(
            "cargo build -p {package} failed ({}):\n{log}",
            out.status
        )));
    }

    let wasm = target_dir
        .join(GUEST_TARGET)
        .join("release")
        .join(format!("{}.wasm", package.replace('-', "_")));
    if wasm.is_file() {
        Ok(wasm)
    } else {
        Err(HostError::Io(format!(
            "missing build output {}",
            wasm.display()
        )))
    }
}
