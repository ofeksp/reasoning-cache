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
//!
//! Optional limits on the whole run (D29, D40): `RLIMIT_CPU`, `RLIMIT_AS` (Linux) and
//! `RLIMIT_FSIZE` per process, set by a `/bin/sh` wrapper, and an RSS watchdog that sums the
//! resident memory of the process group and kills the group above a cap.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::HostError;
use crate::error::cap_name;

/// The compilation target of every cache function (D30).
pub(crate) const GUEST_TARGET: &str = "wasm32-wasip2";

/// The toolchain guests are built with; must equal `rust-toolchain.toml` (a test checks).
pub(crate) const PINNED_TOOLCHAIN: &str = "1.100.0";

/// The only variables a [`build_guest`] inherits; everything else is cleared.
const INHERITED_VARS: [&str; 4] = ["PATH", "HOME", "RUSTUP_HOME", "CARGO_HOME"];

/// `--config` overrides. Command-line config beats every config file, so a `.cargo/config.toml`
/// in a parent directory cannot add a wrapper or a linker. Rustflags are cleared with an empty
/// `CARGO_ENCODED_RUSTFLAGS` instead: cargo merges `--config` arrays with the files' arrays.
/// The wasm linker override (`target.wasm32-wasip2.linker`) follows them.
const CONFIG_OVERRIDES: [&str; 3] = [
    "build.rustc-wrapper=\"\"",
    "build.rustc-workspace-wrapper=\"\"",
    "build.rustflags=[]",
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
    /// `RLIMIT_FSIZE` (bytes) for cargo and every process it starts (D40): a process writing a
    /// file past it is stopped by `SIGXFSZ` and the file stays at the cap. Rounded down to a
    /// whole `/bin/sh` `ulimit -f` block (512 or 1024 bytes, probed once). Linux and macOS.
    /// `None`: no limit.
    pub file_size_bytes: Option<u64>,
    /// RSS watchdog cap (bytes) on the **sum** over the build's process group (D40), measured
    /// every [`Self::rss_poll_interval`] (Linux: `/proc`, macOS: `/bin/ps`); above it the group
    /// is killed and the build fails with [`HostError::BuildMemoryExceeded`]. A process that
    /// lives shorter than one interval, or leaves the group (`setsid`), is not seen. `None`:
    /// no watchdog.
    pub max_rss_bytes: Option<u64>,
    /// How often the RSS watchdog measures (default 200 ms). Zero is refused
    /// ([`HostError::InvalidConfig`]); an interval longer than [`Self::timeout`] is clamped to
    /// it.
    pub rss_poll_interval: Duration,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(300),
            max_log_bytes: 8 * 1024,
            cpu_seconds: None,
            memory_bytes: None,
            file_size_bytes: None,
            max_rss_bytes: None,
            rss_poll_interval: Duration::from_millis(200),
        }
    }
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
    build_guest_with(manifest, package, target_dir, options, |k| {
        std::env::var_os(k)
    })
}

/// [`build_guest`] with the inherited variables read through `lookup` (tests). The built
/// command is checked for control characters before cargo is spawned (D55 f).
pub(crate) fn build_guest_with(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    options: &BuildOptions,
    lookup: impl Fn(&str) -> Option<OsString> + Copy,
) -> Result<PathBuf, HostError> {
    let (manifest, target_dir) = prepare(manifest, package, target_dir)?;
    let cmd = build_command(&manifest, package, &target_dir, lookup);
    crate::function_build::check_command(&cmd)?;
    let redact = redaction_dirs(&manifest, &target_dir, lookup);
    finish(
        &run_group(cmd, options)?,
        package,
        &target_dir,
        redact,
        options,
    )
}

/// Checks `package` and canonicalises `manifest` and `target_dir` (created if missing).
pub(crate) fn prepare(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
) -> Result<(PathBuf, PathBuf), HostError> {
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
    Ok((manifest, target_dir))
}

/// The exit status and raw output (stdout then stderr, the last
/// `max_log_bytes + REDACT_MARGIN` bytes of each) of a [`run_group`].
#[derive(Debug)]
pub(crate) struct GroupRun {
    pub(crate) status: ExitStatus,
    pub(crate) log: Vec<u8>,
}

/// Longest sleep of the [`run_group`] loop.
const TICK: Duration = Duration::from_millis(20);
/// Longest one RSS measurement may hold the [`run_group`] loop (macOS `ps`; Linux reads
/// `/proc`).
pub(crate) const RSS_MEASURE_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether a failed RSS measurement is skipped (it only took too long) rather than ending the
/// build fail closed (any other failure, as before M5/02b).
pub(crate) fn skip_measurement(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::TimedOut
}

/// Runs `cmd` as the leader of a new process group under `options`' rlimits, timeout and RSS
/// watchdog; the timeout and the watchdog kill the whole group.
pub(crate) fn run_group(cmd: Command, options: &BuildOptions) -> Result<GroupRun, HostError> {
    run_group_with(cmd, options, None)
}

/// [`run_group`], and `cancel` once set (polled every tick, D60 d, M5/02b B2) kills the whole
/// group too: the run then ends with [`HostError::BuildCancelled`].
pub(crate) fn run_group_with(
    cmd: Command,
    options: &BuildOptions,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<GroupRun, HostError> {
    let invalid = |field, problem| HostError::InvalidConfig { field, problem };
    if options.max_rss_bytes.is_some() && options.rss_poll_interval.is_zero() {
        return Err(invalid(
            "BuildOptions::rss_poll_interval",
            "must be above zero",
        ));
    }
    // An interval longer than the timeout would never poll before it; poll at the timeout.
    let interval = options.rss_poll_interval.min(options.timeout);
    let deadline = Instant::now()
        .checked_add(options.timeout)
        .ok_or_else(|| invalid("BuildOptions::timeout", "too large"))?;
    let mut cmd = with_rlimits(cmd, options);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let program = PathBuf::from(cmd.get_program());
    let mut child = cmd.spawn().map_err(|source| HostError::Io {
        path: program.clone(),
        source,
    })?;
    let raw_cap = options.max_log_bytes.saturating_add(REDACT_MARGIN);
    let stdout = child.stdout.take().map(|r| read_tail(r, raw_cap));
    let stderr = child.stderr.take().map(|r| read_tail(r, raw_cap));

    let tick = interval.clamp(Duration::from_millis(1), TICK);
    let mut next_rss = Instant::now();
    // cargo leads its own group, so its pid is the group id.
    let pid = rustix::process::Pid::from_child(&child);
    // Killed by the compile watchdog before it ends the process (D60 c); unregistered only
    // after the group is killed or has exited, and before cargo is reaped.
    let group = crate::watchdog::BUILD_GROUPS.register(pid);
    loop {
        // Exited, but not reaped yet (`NOWAIT`): until it is, its pid (the group id) cannot be
        // reused, so the group kill below cannot hit another group.
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        match waitid(WaitId::Pid(pid), opts) {
            Ok(Some(_)) => break,
            Ok(None) if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) => {
                kill_group(&mut child, group);
                return Err(HostError::BuildCancelled);
            }
            Ok(None) if Instant::now() >= deadline => {
                let group_killed = kill_group(&mut child, group);
                return Err(HostError::BuildTimeout {
                    after: options.timeout,
                    group_killed,
                });
            }
            Ok(None) => {}
            Err(errno) => {
                kill_group(&mut child, group);
                return Err(HostError::Io {
                    path: program,
                    source: errno.into(),
                });
            }
        }
        if let Some(max) = options.max_rss_bytes
            && Instant::now() >= next_rss
        {
            next_rss = Instant::now().checked_add(interval).unwrap_or(deadline);
            let leader = pid.as_raw_nonzero().get();
            match crate::rss::group_rss_bounded(leader, RSS_MEASURE_TIMEOUT) {
                Ok(rss) if rss > max => {
                    let group_killed = kill_group(&mut child, group);
                    return Err(HostError::BuildMemoryExceeded {
                        rss,
                        max,
                        group_killed,
                    });
                }
                Ok(_) => {}
                // A measurement too slow (macOS `ps` on a loaded machine) is skipped, never a
                // kill: the build goes on, and the cancel, timeout and next measurement are
                // reached within `RSS_MEASURE_TIMEOUT` (M5/02b B2, Codex M4).
                Err(e) if skip_measurement(&e) => {}
                Err(source) => {
                    // Fail closed: a build the watchdog cannot measure does not go on.
                    kill_group(&mut child, group);
                    return Err(HostError::Io {
                        path: PathBuf::from(crate::rss::SOURCE),
                        source,
                    });
                }
            }
        }
        std::thread::sleep(tick);
    }
    // A group member that outlived cargo (and may hold its pipes open) goes too; cargo is still
    // an unreaped zombie here, so the group id is still ours (ESRCH if no member is left).
    let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    drop(group);
    let status = child.wait().map_err(|source| HostError::Io {
        path: program,
        source,
    })?;
    let join = |h: Option<JoinHandle<Vec<u8>>>| h.and_then(|h| h.join().ok()).unwrap_or_default();
    let mut log = join(stdout);
    log.extend_from_slice(&join(stderr));
    Ok(GroupRun { status, log })
}

/// The component cargo built, or [`HostError::GuestBuild`] with the redacted log tail.
pub(crate) fn finish(
    run: &GroupRun,
    package: &str,
    target_dir: &Path,
    redact: Vec<(PathBuf, &'static str)>,
    options: &BuildOptions,
) -> Result<PathBuf, HostError> {
    if !run.status.success() {
        let log = redacted_tail(&run.log, redact, options.max_log_bytes);
        return Err(HostError::GuestBuild(format!(
            "cargo build -p {package}: {}\n…{log}",
            run.status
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

/// The cargo invocation of [`build_guest`], without I/O setup. `lookup` reads the caller's
/// environment.
pub(crate) fn build_command(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Command {
    let linker = "\"wasm-component-ld\"";
    let mut cmd = cargo_command("cargo".as_ref(), manifest, package, target_dir, linker);
    for key in INHERITED_VARS {
        if let Some(value) = lookup(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("RUSTUP_TOOLCHAIN", PINNED_TOOLCHAIN)
        .env("RUSTC", "rustc");
    cmd
}

/// `program build …` from `/` with a cleared environment holding only the overrides that guest
/// and function builds share. `linker` is the wasm linker as a TOML string.
pub(crate) fn cargo_command(
    program: &OsStr,
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    linker: &str,
) -> Command {
    let mut cmd = Command::new(program);
    cmd.args(["build", "--release", "--locked", "--offline", "--target"])
        .arg(GUEST_TARGET)
        .arg("-p")
        .arg(package)
        .arg("--manifest-path")
        .arg(manifest);
    for item in CONFIG_OVERRIDES {
        cmd.arg("--config").arg(item);
    }
    cmd.arg("--config")
        .arg(format!("target.{GUEST_TARGET}.linker={linker}"));
    cmd.env_clear()
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env("CARGO_ENCODED_RUSTFLAGS", "")
        .env("CARGO_TARGET_DIR", target_dir)
        .env("CARGO_BUILD_BUILD_DIR", target_dir)
        .current_dir("/");
    cmd
}

/// Script prefix setting `RLIMIT_FSIZE` to `$1` `ulimit -f` blocks, then dropping `$1`.
const FSIZE_SCRIPT: &str = "ulimit -f \"$1\" && shift && ";

/// Script that applies the CPU and memory limits and then runs the command. The limits and
/// the command are positional parameters, never interpolated into the script.
///
/// The CPU limit is a soft limit `$1` under a hard limit `$2`, [`CPU_HARD_MARGIN_SECS`]
/// higher: at the soft limit the kernel sends `SIGXCPU`, which ends the compiler on Linux and
/// macOS alike (with soft == hard, Linux sends `SIGKILL` instead). `$3` is `RLIMIT_AS` in KiB.
const RLIMIT_SCRIPT: &str = if cfg!(target_os = "linux") {
    "ulimit -S -t \"$1\" && ulimit -H -t \"$2\" && ulimit -v \"$3\" && shift 3 && "
} else {
    // macOS does not enforce RLIMIT_AS (D35): only the CPU limit is set there.
    "ulimit -S -t \"$1\" && ulimit -H -t \"$2\" && shift 3 && "
};

/// Seconds between the soft and the hard CPU limit.
const CPU_HARD_MARGIN_SECS: u64 = 5;

/// `cmd` run through `/bin/sh` with `RLIMIT_FSIZE`, `RLIMIT_CPU` and (Linux) `RLIMIT_AS` from
/// `options`, so cargo and every compiler it starts inherit them. Without limits, `cmd` is
/// returned as is.
pub(crate) fn with_rlimits(cmd: Command, options: &BuildOptions) -> Command {
    let cpu_or_memory = options.cpu_seconds.is_some() || options.memory_bytes.is_some();
    if !cpu_or_memory && options.file_size_bytes.is_none() {
        return cmd;
    }
    let mut script = String::new();
    let mut limits = Vec::new();
    if let Some(bytes) = options.file_size_bytes {
        script.push_str(FSIZE_SCRIPT);
        limits.push((bytes / ulimit_f_block()).to_string());
    }
    if cpu_or_memory {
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
        script.push_str(RLIMIT_SCRIPT);
        limits.extend([cpu_soft, cpu_hard, memory]);
    }
    script.push_str("exec \"$@\"");
    let mut sh = Command::new("/bin/sh");
    sh.arg("-c")
        .arg(script)
        .arg("sh")
        .args(limits)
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

/// Bytes per `ulimit -f` block of `/bin/sh`: POSIX says 512 (dash), but macOS's `/bin/sh`
/// (bash 3.2) counts 1024. Probed once by writing past a one-block limit; if the probe fails,
/// 1024 is assumed, which can only make the limit stricter (half the bytes), never looser.
pub(crate) fn ulimit_f_block() -> u64 {
    static BLOCK: OnceLock<u64> = OnceLock::new();
    *BLOCK.get_or_init(|| probe_ulimit_f_block().unwrap_or(1024))
}

fn probe_ulimit_f_block() -> Option<u64> {
    let dir = tempfile::tempdir().ok()?;
    let file = dir.path().join("probe");
    Command::new("/bin/sh")
        .args(["-c", "ulimit -f 1 && printf '%4096s' '' > \"$1\"", "sh"])
        .arg(&file)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    match std::fs::metadata(&file).ok()?.len() {
        n @ (512 | 1024) => Some(n),
        _ => None,
    }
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
pub(crate) fn read_tail(r: impl Read + Send + 'static, cap: usize) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || drain_tail(r, cap, &mut 0))
}

/// Reads `r` to the end keeping only the last `cap` bytes; never holds more than `2 * cap`
/// plus one read (the largest held is recorded in `peak`).
pub(crate) fn drain_tail(mut r: impl Read, cap: usize, peak: &mut usize) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    while let Ok(n) = r.read(&mut buf) {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&buf[..n]);
        *peak = (*peak).max(kept.len());
        if kept.len() > cap.saturating_mul(2) {
            kept.drain(..kept.len() - cap);
        }
    }
    let start = kept.len().saturating_sub(cap);
    kept.split_off(start)
}

/// Kills cargo and everything it started. Returns whether the process group was killed; if
/// not, only cargo itself is killed and its children may live on. `group` (its watchdog
/// registration) is dropped after the kill and before cargo is reaped (D60 c).
fn kill_group(child: &mut Child, group: crate::watchdog::BuildGroup<'_>) -> bool {
    // cargo leads its own group (`process_group(0)`), so its pid is the group id.
    let group_killed = rustix::process::kill_process_group(
        rustix::process::Pid::from_child(child),
        rustix::process::Signal::KILL,
    )
    .is_ok();
    let _ = child.kill();
    drop(group);
    let _ = child.wait();
    group_killed
}
