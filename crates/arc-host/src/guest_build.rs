//! Building a guest crate into a `wasm32-wasip2` component with cargo (D30).
//!
//! Cargo and rustc run on the host, **outside** the wasm sandbox. This is the bare build
//! primitive: point it only at host-owned crates. LLM-written code reaches it only through
//! the D30 source gate (slice 01b) and M4's builder.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::HostError;
use crate::error::cap_name;

/// The compilation target of every cache function (D30).
pub(crate) const GUEST_TARGET: &str = "wasm32-wasip2";

/// The toolchain guests are built with; must equal `rust-toolchain.toml` (a test checks).
pub(crate) const PINNED_TOOLCHAIN: &str = "1.100.0";

/// The only variables the build inherits; everything else is cleared.
const INHERITED_VARS: [&str; 4] = ["PATH", "HOME", "RUSTUP_HOME", "CARGO_HOME"];

/// `--config` overrides. Command-line config beats every config file, so a `.cargo/config.toml`
/// in a parent directory cannot add a wrapper or a linker. Rustflags are cleared with an empty
/// `CARGO_ENCODED_RUSTFLAGS` instead: cargo merges `--config` arrays with the files' arrays.
const CONFIG_OVERRIDES: [&str; 4] = [
    "build.rustc-wrapper=\"\"",
    "build.rustc-workspace-wrapper=\"\"",
    "build.rustflags=[]",
    "target.wasm32-wasip2.linker=\"wasm-component-ld\"",
];

/// Limits of one guest build (D30).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct BuildOptions {
    /// Wall-clock limit for the whole cargo run; on expiry its process group is killed.
    pub timeout: Duration,
    /// Bytes of cargo output kept (the tail) for [`HostError::GuestBuild`].
    pub max_log_bytes: usize,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(300),
            max_log_bytes: 8 * 1024,
        }
    }
}

/// Builds `package` of the workspace at `manifest` in release mode for `wasm32-wasip2` and
/// returns the path of its component, `<target_dir>/wasm32-wasip2/release/<package>.wasm`
/// (with `-` → `_`). Both paths may be relative; they are resolved against the current
/// directory first, and `target_dir` is created if missing.
///
/// Runs `cargo build --release --locked --offline` in `target_dir` with a cleared environment
/// (only `PATH`, `HOME`, `RUSTUP_HOME`, `CARGO_HOME` are kept), `RUSTUP_TOOLCHAIN` pinned, and
/// wrappers, rustflags and the wasm linker overridden so no config file can change them.
pub fn build_guest(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    options: &BuildOptions,
) -> Result<PathBuf, HostError> {
    let valid_name = !package.is_empty()
        && !package.starts_with('-')
        && package
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !valid_name {
        return Err(HostError::InvalidPackageName(cap_name(package)));
    }
    let io = |path: &Path| {
        let path = path.to_owned();
        move |source| HostError::Io { path, source }
    };
    let manifest = manifest.canonicalize().map_err(io(manifest))?;
    std::fs::create_dir_all(target_dir).map_err(io(target_dir))?;
    let target_dir = target_dir.canonicalize().map_err(io(target_dir))?;

    let mut cmd = build_command(&manifest, package, &target_dir, |k| std::env::var_os(k));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|source| HostError::Io {
        path: PathBuf::from("cargo"),
        source,
    })?;
    let cap = options.max_log_bytes;
    let stdout = child.stdout.take().map(|r| read_tail(r, cap));
    let stderr = child.stderr.take().map(|r| read_tail(r, cap));

    let deadline = Instant::now() + options.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                kill_group(&mut child);
                return Err(HostError::BuildTimeout(options.timeout));
            }
            Err(source) => {
                kill_group(&mut child);
                return Err(HostError::Io {
                    path: PathBuf::from("cargo"),
                    source,
                });
            }
        }
    };
    let join = |h: Option<JoinHandle<Vec<u8>>>| h.and_then(|h| h.join().ok()).unwrap_or_default();
    let (out, err) = (join(stdout), join(stderr));

    if !status.success() {
        let mut log = out;
        log.extend_from_slice(&err);
        let log = String::from_utf8_lossy(&log[log.len().saturating_sub(cap)..]);
        let mut dirs = vec![(target_dir.clone(), "<target>")];
        if let Some(src) = manifest.parent() {
            dirs.push((src.to_owned(), "<src>"));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|h| h.len() > 1) {
            dirs.push((PathBuf::from(home), "~"));
        }
        let log = dirs.iter().fold(log.into_owned(), |log, (dir, label)| {
            log.replace(&*dir.to_string_lossy(), label)
        });
        return Err(HostError::GuestBuild(format!(
            "cargo build -p {package}: {status}\n…{log}"
        )));
    }

    let wasm = target_dir
        .join(GUEST_TARGET)
        .join("release")
        .join(format!("{}.wasm", package.replace('-', "_")));
    if wasm.is_file() {
        Ok(wasm)
    } else {
        Err(HostError::MissingArtifact(wasm))
    }
}

/// The cargo invocation, without I/O setup. `lookup` reads the caller's environment.
pub(crate) fn build_command(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Command {
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release", "--locked", "--offline", "--target"])
        .arg(GUEST_TARGET)
        .arg("-p")
        .arg(package)
        .arg("--manifest-path")
        .arg(manifest);
    for item in CONFIG_OVERRIDES {
        cmd.arg("--config").arg(item);
    }
    cmd.env_clear();
    for key in INHERITED_VARS {
        if let Some(value) = lookup(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("RUSTUP_TOOLCHAIN", PINNED_TOOLCHAIN)
        .env("RUSTC", "rustc")
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env("CARGO_ENCODED_RUSTFLAGS", "")
        .env("CARGO_TARGET_DIR", target_dir)
        .current_dir(target_dir);
    cmd
}

/// Reads `r` to the end on a thread, keeping only the last `cap` bytes.
fn read_tail(mut r: impl Read + Send + 'static, cap: usize) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        while let Ok(n) = r.read(&mut buf) {
            if n == 0 {
                break;
            }
            kept.extend_from_slice(&buf[..n]);
            if kept.len() > cap.saturating_mul(2) {
                kept.drain(..kept.len() - cap);
            }
        }
        let start = kept.len().saturating_sub(cap);
        kept.split_off(start)
    })
}

/// Kills cargo and everything it started (its own process group on Unix).
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    {
        // `kill` the group with the system tool: no `unsafe` libc call needed.
        let _ = Command::new("/bin/kill")
            .args(["-s", "KILL", "--", &format!("-{}", child.id())])
            .env_clear()
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}
