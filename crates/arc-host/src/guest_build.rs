//! Building a guest crate into a `wasm32-wasip2` component with cargo (D30).
//!
//! Cargo and rustc run on the host, **outside** the wasm sandbox. This is the bare build
//! primitive: point it only at host-owned crates. LLM-written code reaches it only through
//! the D30 source gate (slice 01b) and M4's builder.
//!
//! Supported platforms: Unix. The build runs in its own process group, and a timeout kills
//! the whole group (`kill(-pgid, SIGKILL)` via `rustix`). A grandchild that leaves the group
//! (e.g. a `build.rs` calling `setsid()`) escapes that kill; the `build_function` template has
//! no `build.rs` of its own (D30), only those of its locked crates.io dependencies.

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
    /// `RLIMIT_CPU` (seconds) for cargo and every process it starts, each counted on its own
    /// (D29). A compiler that exceeds it is killed by `SIGXCPU`. `None`: no limit.
    pub cpu_seconds: Option<u64>,
    /// `RLIMIT_AS` (bytes) for cargo and every process it starts, each on its own (D29).
    /// **Linux only**: macOS does not enforce an address-space limit, so it is not set there
    /// (D35 residual risk). `None`: no limit.
    pub memory_bytes: Option<u64>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(300),
            max_log_bytes: 8 * 1024,
            cpu_seconds: None,
            memory_bytes: None,
        }
    }
}

/// What a function build adds to a plain guest build (D35).
#[derive(Debug, Default)]
pub(crate) struct CargoExtras {
    /// `CARGO_ENCODED_RUSTFLAGS` (target artifacts only, since `--target` is given); empty if
    /// `None`.
    pub(crate) rustflags: Option<OsString>,
    /// More directories to hide in build logs, with their placeholders.
    pub(crate) redact: Vec<(PathBuf, &'static str)>,
}

/// Builds `package` of the workspace at `manifest` in release mode for `wasm32-wasip2` and
/// returns the path of its component, `<target_dir>/wasm32-wasip2/release/<package>.wasm`
/// (with `-` → `_`). Both paths may be relative; they are resolved against the current
/// directory first, and `target_dir` is created if missing.
///
/// Runs `cargo build --release --locked --offline` from `/` with a cleared environment (only
/// `PATH`, `HOME`, `RUSTUP_HOME`, `CARGO_HOME` are kept) and `RUSTUP_TOOLCHAIN` pinned. Cargo
/// discovers `.cargo/config.toml` files from its working directory, so running from `/` keeps
/// configs above the manifest or `target_dir` out (only `/.cargo` and `$CARGO_HOME` are read);
/// `--config` overrides and env vars additionally pin the wrappers, rustflags, wasm linker,
/// target dir and build dir against those two.
pub fn build_guest(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    options: &BuildOptions,
) -> Result<PathBuf, HostError> {
    build_guest_with(
        manifest,
        package,
        target_dir,
        options,
        |k| std::env::var_os(k),
        &CargoExtras::default(),
    )
}

/// [`build_guest`], reading the inherited variables through `lookup` instead of the process
/// environment (`build_function` passes its host-owned `CARGO_HOME` this way, D35).
pub(crate) fn build_guest_with(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    options: &BuildOptions,
    lookup: impl Fn(&str) -> Option<OsString>,
    extras: &CargoExtras,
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

    let mut cmd = build_command(&manifest, package, &target_dir, &lookup);
    if let Some(flags) = &extras.rustflags {
        cmd.env("CARGO_ENCODED_RUSTFLAGS", flags);
    }
    let mut cmd = with_rlimits(cmd, options);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|source| HostError::Io {
        path: PathBuf::from("cargo"),
        source,
    })?;
    let cap = options.max_log_bytes;
    let raw_cap = cap.saturating_add(REDACT_MARGIN);
    let stdout = child.stdout.take().map(|r| read_tail(r, raw_cap));
    let stderr = child.stderr.take().map(|r| read_tail(r, raw_cap));

    let deadline = Instant::now() + options.timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let group_killed = kill_group(&mut child);
                return Err(HostError::BuildTimeout {
                    after: options.timeout,
                    group_killed,
                });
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
        let mut dirs = redaction_dirs(&manifest, &target_dir, &lookup);
        dirs.extend(extras.redact.iter().cloned());
        let log = redacted_tail(&log, dirs, cap);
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
        .env("CARGO_BUILD_BUILD_DIR", target_dir)
        .current_dir("/");
    cmd
}

/// Script that applies the resource limits and then runs the command. The limits and the
/// command are positional parameters, never interpolated into the script.
///
/// The CPU limit is a soft limit `$1` under a hard limit `$2`, [`CPU_HARD_MARGIN_SECS`]
/// higher: at the soft limit the kernel sends `SIGXCPU`, which ends the compiler on Linux and
/// macOS alike (with soft == hard, Linux sends `SIGKILL` instead). `$3` is `RLIMIT_AS` in KiB.
const RLIMIT_SCRIPT: &str = if cfg!(target_os = "linux") {
    "ulimit -S -t \"$1\" && ulimit -H -t \"$2\" && ulimit -v \"$3\" && shift 3 && exec \"$@\""
} else {
    // macOS does not enforce RLIMIT_AS (D35): only the CPU limit is set there.
    "ulimit -S -t \"$1\" && ulimit -H -t \"$2\" && shift 3 && exec \"$@\""
};

/// Seconds between the soft and the hard CPU limit.
const CPU_HARD_MARGIN_SECS: u64 = 5;

/// `cmd` run through `/bin/sh` with `RLIMIT_CPU` and (Linux) `RLIMIT_AS` from `options`, so
/// cargo and every compiler it starts inherit them. Without limits, `cmd` is returned as is.
pub(crate) fn with_rlimits(cmd: Command, options: &BuildOptions) -> Command {
    if options.cpu_seconds.is_none() && options.memory_bytes.is_none() {
        return cmd;
    }
    let cpu = options.cpu_seconds.map(|s| s.max(1));
    let (cpu_soft, cpu_hard) = cpu.map_or_else(
        || ("unlimited".to_owned(), "unlimited".to_owned()),
        |s| {
            let hard = s.saturating_add(CPU_HARD_MARGIN_SECS);
            (s.to_string(), hard.to_string())
        },
    );
    let memory = options
        .memory_bytes
        .map_or_else(|| "unlimited".to_owned(), |b| (b / 1024).max(1).to_string());
    let mut sh = Command::new("/bin/sh");
    sh.arg("-c")
        .arg(RLIMIT_SCRIPT)
        .arg("sh")
        .arg(cpu_soft)
        .arg(cpu_hard)
        .arg(memory)
        .arg(cmd.get_program())
        .args(cmd.get_args())
        .env_clear();
    for (key, value) in cmd.get_envs() {
        if let Some(value) = value {
            sh.env(key, value);
        }
    }
    if let Some(dir) = cmd.get_current_dir() {
        sh.current_dir(dir);
    }
    sh
}

/// Extra raw bytes kept before redaction, so a path cut at the start of the kept tail is
/// dropped by the final truncation instead of surviving half-redacted.
const REDACT_MARGIN: usize = 4096;

/// Directories to hide in build logs, with their placeholders: the target dir, the source dir,
/// and `$CARGO_HOME`, `$RUSTUP_HOME`, `$HOME` as `lookup` reports them.
pub(crate) fn redaction_dirs(
    manifest: &Path,
    target_dir: &Path,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Vec<(PathBuf, &'static str)> {
    let mut dirs: Vec<(PathBuf, &'static str)> = vec![(target_dir.to_owned(), "<target>")];
    if let Some(src) = manifest.parent() {
        dirs.push((src.to_owned(), "<src>"));
    }
    for (var, label) in [
        ("CARGO_HOME", "<cargo-home>"),
        ("RUSTUP_HOME", "<rustup-home>"),
        ("HOME", "~"),
    ] {
        if let Some(dir) = lookup(var).filter(|d| d.len() > 1) {
            dirs.push((PathBuf::from(dir), label));
        }
    }
    dirs
}

/// The last `cap` bytes (on a char boundary) of `log` after replacing every directory in
/// `dirs` with its placeholder. Redaction comes first, so truncation cannot leave a partial,
/// unredacted path.
pub(crate) fn redacted_tail(log: &[u8], mut dirs: Vec<(PathBuf, &str)>, cap: usize) -> String {
    let mut log = String::from_utf8_lossy(log).into_owned();
    // Longest first, so `$HOME` does not pre-empt a directory below it.
    dirs.sort_by_key(|(d, _)| std::cmp::Reverse(d.as_os_str().len()));
    for (dir, label) in &dirs {
        log = log.replace(&*dir.to_string_lossy(), label);
    }
    let mut start = log.len().saturating_sub(cap);
    while !log.is_char_boundary(start) {
        start += 1;
    }
    log.split_off(start)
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

/// Kills cargo and everything it started. Returns whether the process group was killed; if
/// not, only cargo itself is killed and its children may live on.
fn kill_group(child: &mut Child) -> bool {
    // cargo leads its own group (`process_group(0)`), so its pid is the group id.
    let group_killed = rustix::process::kill_process_group(
        rustix::process::Pid::from_child(child),
        rustix::process::Signal::KILL,
    )
    .is_ok();
    let _ = child.kill();
    let _ = child.wait();
    group_killed
}
