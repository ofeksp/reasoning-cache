//! The container build environment (D60, M5/02): a live build compiles model-written Rust in a
//! fresh container started through `docker` or `podman`, never on the bare host (Q5 option C;
//! D40 a, e, f; D55 f, g).
//!
//! Only the compiler moves: the source gate, digesting and publishing stay on the host
//! ([`build_component`](crate::build_component)). The gated source goes in on stdin as one
//! frame (`ARC-SOURCE <len>\n` + bytes) and stdin stays open for the rest of the run; the reply
//! comes back on stdout (`ARC-REPLY <ok|failed|missing> <oom kills> <len>\n` + the `.wasm`);
//! stderr is the compiler log. No host path, variable or file enters the container (no mount,
//! no `cp`).
//!
//! [`ContainerBuild::check`] runs once per process before anything is paid for: the runtime
//! (A5), a local engine that answers (A6), the image with this binary's inputs label, run by
//! its immutable ID and never pulled (A7), and a probe run that reports the isolation in force
//! (A8). Every runtime call has its own timeout and output cap; the CLI runs with a cleared
//! environment and without the operator's client configuration (B3). Every container (probe
//! or build) is registered in a [`ContainerJobs`] table first, so [`ContainerJobs::stop_all`]
//! stops and removes it (C4); a build's own [`BuildCancel`](crate::BuildCancel) does the same
//! for it alone (D60 d). Every container carries this project's label and its creator's
//! identity, so [`ContainerBuild::sweep_leftovers`] can remove the exited ones an `arc` that was
//! killed left behind (D60 d, M5/02b D2).

mod creator;
mod discovery;
mod report;
mod runner;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};

use crate::HostError;
use crate::function_build::{ARC_GUEST_WORKSPACE, FunctionBuildConfig, TEMPLATE_FILES};
use crate::guest_build::PINNED_TOOLCHAIN;
use discovery::{
    Kind, RUNTIME_DIRS, Runtime, call_result, client_env, find_runtime, image_format, parse_image,
    parse_info, short_call,
};
use runner::{Bounds, Call, End, RealRunner, Runner};

/// The image every container build runs (built by [`SETUP_COMMAND`]; run by its ID, D60).
pub const IMAGE: &str = "localhost/arc-guest-build:d60";
/// The variable that names the runtime by absolute path instead of the fixed directories.
pub const RUNTIME_VAR: &str = "ARC_CONTAINER_RUNTIME";
/// The setup command that builds and labels [`IMAGE`].
pub const SETUP_COMMAND: &str = "scripts/container-image";
/// The image label holding [`inputs_label`].
pub(crate) const INPUTS_LABEL: &str = "org.reasoning-cache.inputs";
/// The label every probe and build container carries (value `build`, D60 d).
pub(crate) const KIND_LABEL: &str = "org.reasoning-cache.container";
/// The label naming a container's creating process, `<pid>@<start time>` (D60 d).
pub(crate) const CREATOR_LABEL: &str = "org.reasoning-cache.creator";
/// At most this many leftovers are removed by one sweep (one bounded `rm` call).
const SWEEP_MAX: usize = 64;
/// The time all creator checks of one sweep may take together (M5/02b D2, Codex M7).
const SWEEP_CHECKS: Duration = Duration::from_secs(5);
/// How long cleanup may take after a run's wall timeout (C2), and the margin of the
/// in-container deadline over it (C3).
pub(crate) const GRACE: Duration = Duration::from_secs(30);
/// The in-container deadline is the timeout plus this (C3), well inside [`GRACE`].
const IN_CONTAINER_MARGIN: Duration = Duration::from_secs(10);

const CONTAINERFILE: &str = include_str!("../../../container/Containerfile");
const ENTRY_SH: &str = include_str!("../../../container/entry.sh");
/// Where the entry script is in the image; PID 1 of every run is [`TIMEOUT_BIN`] (C3).
const ENTRY: &str = "/opt/arc/entry.sh";
const TIMEOUT_BIN: &str = "/usr/bin/timeout";
/// The build user (`nobody:nogroup`), never root (B4).
const USER: &str = "65534:65534";
/// Fixed tmpfs sizes (B5): `/tmp` and `/dev/shm`; the scratch tmpfs is `max_target_bytes`.
const TMP_BYTES: u64 = 256 << 20;
const SHM_BYTES: u64 = 64 << 20;
/// Process limit and CPU cap of a build container (B5).
const PIDS: u64 = 512;
const MAX_CPUS: u64 = 4;
/// Bounds of the runtime calls other than a run (Bounds).
const CALL: Bounds = Bounds {
    timeout: Duration::from_secs(15),
    stdout_cap: 64 << 10,
    stderr_cap: 4 << 10,
};
const PROBE: Bounds = Bounds {
    timeout: Duration::from_secs(60),
    stdout_cap: 16 << 10,
    stderr_cap: 4 << 10,
};
/// Longest reply header the host reads before the `.wasm`.
const REPLY_HEADER_MAX: usize = 64;
/// The environment names the probe accepts inside the container (B3): the image's own `ENV`
/// (the base's `PATH`, `RUSTUP_HOME`, `CARGO_HOME`, `RUST_VERSION`) and the engine's
/// `HOSTNAME`, `HOME` and podman's `container`. `arc-host` passes no `--env`.
const CONTAINER_ENV: [&str; 7] = [
    "PATH",
    "HOME",
    "HOSTNAME",
    "container",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "RUST_VERSION",
];

/// Why the container environment cannot be used; each message names the fix (A4).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ContainerError {
    /// Neither `docker` nor `podman` in the fixed directories, and no [`RUNTIME_VAR`].
    #[error(
        "no container runtime found in {RUNTIME_DIRS:?}: install docker or podman (macOS: colima \
         with the docker CLI, or Docker Desktop), or set {RUNTIME_VAR} to its absolute path"
    )]
    NoRuntime,
    /// [`RUNTIME_VAR`] is empty or relative.
    #[error("{RUNTIME_VAR} must be an absolute path to docker or podman, not {0:?}")]
    BadRuntimeVar(String),
    /// The runtime, or a directory above it, could be swapped by another user.
    #[error(
        "container runtime {}: {problem}; it must be owned by you or root and not world \
         writable, like every directory above it",
        .path.display()
    )]
    UnsafeRuntime {
        /// The offending file or directory.
        path: std::path::PathBuf,
        /// What is wrong.
        problem: String,
    },
    /// Neither the name found or given nor the real file's starts with `docker` or `podman`.
    #[error("container runtime {}: not docker or podman", .0.display())]
    UnknownRuntime(std::path::PathBuf),
    /// The engine is not local (A6).
    #[error(
        "container engine {0} is not local: remote engines (tcp://, ssh://, podman remote \
         connections) are refused; use a local engine (Linux: docker or podman; macOS: colima)"
    )]
    RemoteEngine(String),
    /// A runtime call failed or did not answer in time.
    #[error(
        "container engine: {0}; start a local engine (macOS: `colima start --memory 8`; Linux: \
         the docker service or podman)"
    )]
    Engine(String),
    /// [`IMAGE`] is missing.
    #[error("container build image {IMAGE} is missing: run `{SETUP_COMMAND}` to build it")]
    ImageMissing,
    /// [`IMAGE`]'s inputs label is not this binary's.
    #[error(
        "container build image {IMAGE} is stale (inputs {found:?}, this arc needs {expected}): \
         run `{SETUP_COMMAND}` to rebuild it"
    )]
    ImageStale {
        /// The label found.
        found: String,
        /// [`inputs_label`].
        expected: String,
    },
    /// The probe run shows an isolation property not in force (A8).
    #[error(
        "container isolation not in force: {0}; the engine ignores a limit or adds a mount \
         (rootless podman needs the memory, pids and cpu cgroup controllers delegated)"
    )]
    Isolation(String),
    /// The engine has less memory than one build container may use (A8).
    #[error(
        "the container engine has {have} bytes of memory, a build container may use {need}: give \
         it more (colima: `colima start --memory {gib}`)",
        gib = need.div_ceil(1 << 30) + 1
    )]
    EngineMemory {
        /// What the engine reports.
        have: u64,
        /// The container memory limit.
        need: u64,
    },
    /// The probe container could not be confirmed removed (C2).
    #[error(
        "removing the probe container {job} was not confirmed (it may still be running); the \
         probe itself: {cause}"
    )]
    Unconfirmed {
        /// The probe's job identity.
        job: String,
        /// How the probe run itself ended.
        cause: String,
    },
    /// [`ContainerJobs::stop_all`] ran (an interrupt): no container starts any more.
    #[error("interrupted: no container is started any more")]
    Interrupted,
    /// The build config cannot run in a container (a disabled or zero limit, B5).
    #[error("container build config: {0}")]
    Config(#[source] HostError),
    /// The private client configuration directory or a job identity could not be made.
    #[error("container client configuration: {0}")]
    Io(#[source] std::io::Error),
}

/// The containers (probes and builds) of a process (C1, C4): each runs under a fresh job
/// identity registered here first, so [`Self::stop_all`] reaches every one, including the
/// probe of a [`ContainerBuild::check`] still running. Clones share the table.
#[derive(Debug, Clone, Default)]
pub struct ContainerJobs {
    inner: Arc<(Mutex<Jobs>, Condvar)>,
}

#[derive(Debug, Default)]
struct Jobs {
    stopped: bool,
    active: BTreeMap<String, Arc<AtomicBool>>,
    /// Jobs whose removal was not confirmed since the last [`ContainerJobs::stop_all`].
    unconfirmed: Vec<String>,
}

/// A registered job: deregistered (and waiters woken) when dropped.
struct Job<'a> {
    jobs: &'a ContainerJobs,
    name: String,
    cancel: Arc<AtomicBool>,
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        self.jobs.lock().active.remove(&self.name);
        self.jobs.inner.1.notify_all();
    }
}

impl ContainerJobs {
    fn lock(&self) -> MutexGuard<'_, Jobs> {
        self.inner.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers a fresh job identity (`arc-build-` and 32 hex digits from the OS), refused
    /// once [`Self::stop_all`] ran.
    fn start(&self) -> Result<Job<'_>, ContainerError> {
        self.start_with(Arc::new(AtomicBool::new(false)))
    }

    /// [`Self::start`] with `cancel` as the job's cancel flag: a build's own
    /// [`BuildCancel`](crate::BuildCancel) (D60 d), set also by [`Self::stop_all`].
    fn start_with(&self, cancel: Arc<AtomicBool>) -> Result<Job<'_>, ContainerError> {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| ContainerError::Io(std::io::Error::other(e)))?;
        let name = format!("arc-build-{}", hex::encode(bytes));
        let mut jobs = self.lock();
        if jobs.stopped {
            return Err(ContainerError::Interrupted);
        }
        jobs.active.insert(name.clone(), Arc::clone(&cancel));
        drop(jobs);
        Ok(Job {
            jobs: self,
            name,
            cancel,
        })
    }

    fn unconfirmed(&self, job: &str) {
        self.lock().unconfirmed.push(job.to_owned());
    }

    /// The jobs whose removal was not confirmed since the last call (or [`Self::stop_all`]),
    /// whoever received their error: a build abandoned at the deadline reports its job only
    /// here (M5/02b B2, Codex M2).
    pub fn take_unconfirmed(&self) -> Vec<String> {
        std::mem::take(&mut self.lock().unconfirmed)
    }

    /// Stops every running container of this process and refuses new ones (C4): cancels each
    /// job (its runtime CLI is killed within one poll), then waits up to [`GRACE`] and a
    /// little for each to remove its container. Returns the jobs whose removal was not
    /// confirmed, or that had not finished in that time.
    pub fn stop_all(&self) -> Vec<String> {
        let mut jobs = self.lock();
        jobs.stopped = true;
        for cancel in jobs.active.values() {
            cancel.store(true, Ordering::Relaxed);
        }
        let now = Instant::now();
        let until = now
            .checked_add(GRACE + Duration::from_secs(5))
            .unwrap_or(now);
        while !jobs.active.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            jobs = (self.inner.1.wait_timeout(jobs, left))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let mut out = std::mem::take(&mut jobs.unconfirmed);
        out.extend(jobs.active.keys().cloned());
        out
    }
}

/// The limits of one container build, every one mandatory (B5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) timeout: Duration,
    cpu_seconds: u64,
    address_space: u64,
    file_size: u64,
    /// The container memory limit: `max_rss_bytes` plus every tmpfs (they count against it).
    pub(crate) memory: u64,
    scratch: u64,
    pub(crate) max_wasm: u64,
    max_log: usize,
}

impl Limits {
    /// The limits of `config`, or `InvalidConfig` for a `None` or zero one (B5) or a timeout
    /// too large to schedule.
    pub(crate) fn of(config: &FunctionBuildConfig) -> Result<Self, HostError> {
        let b = &config.build;
        let invalid = |field, problem| HostError::InvalidConfig { field, problem };
        let need = |field, v: Option<u64>| match v {
            Some(v) if v > 0 => Ok(v),
            _ => Err(invalid(
                field,
                "must be set and above zero for a container build",
            )),
        };
        let rss = need("BuildOptions::max_rss_bytes", b.max_rss_bytes)?;
        let scratch = need(
            "FunctionBuildConfig::max_target_bytes",
            Some(config.max_target_bytes),
        )?;
        if b.timeout.is_zero() {
            return Err(invalid("BuildOptions::timeout", "must be above zero"));
        }
        let longest = (b.timeout.checked_add(GRACE + IN_CONTAINER_MARGIN))
            .and_then(|d| Instant::now().checked_add(d));
        if longest.is_none() {
            return Err(invalid("BuildOptions::timeout", "too large"));
        }
        if b.max_log_bytes == 0 {
            return Err(invalid("BuildOptions::max_log_bytes", "must be above zero"));
        }
        Ok(Self {
            timeout: b.timeout,
            cpu_seconds: need("BuildOptions::cpu_seconds", b.cpu_seconds)?,
            address_space: need("BuildOptions::memory_bytes", b.memory_bytes)?,
            file_size: need("BuildOptions::file_size_bytes", b.file_size_bytes)?,
            memory: rss
                .saturating_add(scratch)
                .saturating_add(TMP_BYTES + SHM_BYTES),
            scratch,
            max_wasm: need(
                "FunctionBuildConfig::max_wasm_bytes",
                Some(config.max_wasm_bytes),
            )?,
            max_log: b.max_log_bytes,
        })
    }

    /// `RLIMIT_AS` in KiB, as the entry script sets it (`ulimit -v`): the engines' `--ulimit`
    /// has no `as`.
    pub(crate) fn as_kib(&self) -> u64 {
        (self.address_space / 1024).max(1)
    }
}

/// Every file of the image's build context with its bytes, in context order (D2).
pub(crate) fn context_files() -> Vec<(&'static str, &'static str)> {
    let mut files = vec![("Containerfile", CONTAINERFILE), ("entry.sh", ENTRY_SH)];
    files.extend(TEMPLATE_FILES);
    files.push(ARC_GUEST_WORKSPACE);
    files
}

/// The inputs label this binary expects on [`IMAGE`] (D2): the SHA-256 of the pinned toolchain
/// and every context file (path and bytes, length-prefixed), as [`write_context`] writes them.
pub fn inputs_label() -> String {
    let mut h = Sha256::new();
    h.update(b"arc-container-inputs-v1\0");
    h.update(PINNED_TOOLCHAIN.as_bytes());
    for (path, bytes) in context_files() {
        for part in [path.as_bytes(), bytes.as_bytes()] {
            h.update((part.len() as u64).to_be_bytes());
            h.update(part);
        }
    }
    format!("sha256:{}", hex::encode(h.finalize()))
}

/// Writes the image's build context (exactly [`context_files`]) into `dir`, which must not
/// exist (created `0700`), and returns [`inputs_label`] (D1, D2).
pub fn write_context(dir: &Path) -> Result<String, HostError> {
    use std::os::unix::fs::DirBuilderExt as _;
    let io = |path: &Path| {
        let path = path.to_owned();
        move |source| HostError::Io { path, source }
    };
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .map_err(io(dir))?;
    for (rel, contents) in context_files() {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io(parent))?;
        }
        std::fs::write(&path, contents).map_err(io(&path))?;
    }
    Ok(inputs_label())
}

/// The last bytes of runtime stderr, control characters escaped.
fn tail(stderr: &[u8]) -> String {
    report::escape_log(&String::from_utf8_lossy(
        &stderr[stderr.len().saturating_sub(512)..],
    ))
}

/// A checked container environment (A5 to A8) and the limits it was checked for: clone it into
/// every [`FunctionBuildConfig`] that should build in it ([`FunctionBuildConfig::with_container`]).
#[derive(Debug, Clone)]
pub struct ContainerBuild {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    runner: Box<dyn Runner>,
    runtime: Runtime,
    /// The runtime CLI's whole environment (B3).
    env: Vec<(OsString, OsString)>,
    /// The image ID read at the check (A7).
    image_id: String,
    cpus: u64,
    /// The limits the probe verified; every build must use exactly these.
    limits: Limits,
    jobs: ContainerJobs,
    /// Holds the private client configuration while builds may run.
    _client_config: tempfile::TempDir,
}

impl ContainerBuild {
    /// Checks the container environment for builds with `config`'s limits (A5 to A8), reading
    /// [`RUNTIME_VAR`] and the client's variables through `lookup`. Runs the runtime CLI: a
    /// few bounded calls and one short probe container, registered in `jobs` (so a
    /// [`ContainerJobs::stop_all`] during the check removes it).
    pub fn check(
        lookup: &dyn Fn(&str) -> Option<String>,
        config: &FunctionBuildConfig,
        jobs: &ContainerJobs,
    ) -> Result<Self, ContainerError> {
        let dirs: Vec<&Path> = RUNTIME_DIRS.iter().map(Path::new).collect();
        let root = Path::new("/");
        let runtime = find_runtime(lookup(RUNTIME_VAR).as_deref(), &dirs, &dirs, root)?;
        Self::check_with(Box::new(RealRunner), runtime, lookup, config, jobs)
    }

    /// [`Self::check`] after runtime discovery, on `runner`.
    pub(crate) fn check_with(
        runner: Box<dyn Runner>,
        runtime: Runtime,
        lookup: &dyn Fn(&str) -> Option<String>,
        config: &FunctionBuildConfig,
        jobs: &ContainerJobs,
    ) -> Result<Self, ContainerError> {
        let limits = Limits::of(config).map_err(ContainerError::Config)?;
        let client_config = tempfile::Builder::new()
            .prefix("arc-container-client-")
            .tempdir()
            .map_err(ContainerError::Io)?;
        let env = client_env(&*runner, &runtime, lookup, client_config.path())?;
        let call = |args: &[&str]| short_call(&*runner, &runtime.path, &env, args);
        let info_format = match runtime.kind {
            Kind::Docker => "{{.MemTotal}} {{.NCPU}} false",
            Kind::Podman => "{{.Host.MemTotal}} {{.Host.CPUs}} {{.Host.ServiceIsRemote}}",
        };
        let (mem, cpus) = parse_info(&call(&["info", "--format", info_format])?)?;
        let image_id = parse_image(call(&[
            "image",
            "inspect",
            "--format",
            &image_format(),
            IMAGE,
        ]))?;
        if mem < limits.memory {
            return Err(ContainerError::EngineMemory {
                have: mem,
                need: limits.memory,
            });
        }
        let build = Self {
            inner: Arc::new(Inner {
                runner,
                runtime,
                env,
                image_id,
                cpus: cpus.min(MAX_CPUS),
                limits,
                jobs: jobs.clone(),
                _client_config: client_config,
            }),
        };
        build.probe()?;
        Ok(build)
    }

    /// The runtime's canonical path.
    #[cfg(test)]
    pub(crate) fn runtime(&self) -> &Path {
        &self.inner.runtime.path
    }

    /// The immutable image ID every build runs (A7).
    pub fn image_id(&self) -> &str {
        &self.inner.image_id
    }

    /// [`ContainerJobs::stop_all`] on this environment's job table (C4).
    pub fn stop_all(&self) -> Vec<String> {
        self.inner.jobs.stop_all()
    }

    /// [`ContainerJobs::take_unconfirmed`] on this environment's job table.
    pub fn take_unconfirmed(&self) -> Vec<String> {
        self.inner.jobs.take_unconfirmed()
    }

    /// Removes the exited probe and build containers that an `arc` which no longer runs left
    /// behind (D60 d, M5/02b D2; `--rm` is off for the OOM read, so a killed `arc` leaves its
    /// container stopped). One bounded `ps` call lists the exited containers carrying
    /// [`KIND_LABEL`]; those whose [`CREATOR_LABEL`] is from this process's domain (pid
    /// namespace and host boot, [`creator`]) and names a process that is gone, or a pid reused
    /// by a process with another start time, are removed by one bounded `rm` (at most
    /// [`SWEEP_MAX`], and without `--force`, so a container that is running by then stays).
    /// Never a running container, one whose creator is alive, one from another domain (or with
    /// this domain unknown), or one without both labels. The creator checks share one budget,
    /// [`SWEEP_CHECKS`], each distinct label checked once; what is not checked in time stays.
    /// Returns the IDs removed. An engine error is the caller's to report as a warning: the
    /// sweep is the one cleanup besides the kills by job identity (narrowing 02a C1, D60 d).
    pub fn sweep_leftovers(&self) -> Result<Vec<String>, ContainerError> {
        self.sweep_with(&creator::alive, SWEEP_CHECKS)
    }

    /// [`Self::sweep_leftovers`] with `alive` telling whether a creator label's process runs,
    /// and `budget` for all of those checks.
    pub(crate) fn sweep_with(
        &self,
        alive: &dyn Fn(&str) -> bool,
        budget: Duration,
    ) -> Result<Vec<String>, ContainerError> {
        let format = match self.inner.runtime.kind {
            Kind::Docker => format!("{{{{.ID}}}} {{{{.Label \"{CREATOR_LABEL}\"}}}}"),
            Kind::Podman => format!("{{{{.ID}}}} {{{{index .Labels \"{CREATOR_LABEL}\"}}}}"),
        };
        let kind = format!("label={KIND_LABEL}=build");
        let call = |args: &[&str]| {
            short_call(
                &*self.inner.runner,
                &self.inner.runtime.path,
                &self.inner.env,
                args,
            )
        };
        let listed = call(&[
            "ps",
            "--all",
            "--no-trunc",
            "--filter",
            &kind,
            "--filter",
            "status=exited",
            "--format",
            &format,
        ])?;
        let start = Instant::now();
        let mut checked: BTreeMap<&str, bool> = BTreeMap::new();
        let mut dead: Vec<String> = Vec::new();
        for line in listed.lines() {
            let Some((id, label)) = line.trim().split_once(' ') else {
                continue;
            };
            let id_ok =
                !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_hexdigit());
            if !id_ok || !creator::same_domain(label) {
                continue;
            }
            let is_alive = match checked.get(label) {
                Some(known) => *known,
                None if start.elapsed() >= budget => continue,
                None => *checked.entry(label).or_insert_with(|| alive(label)),
            };
            if !is_alive {
                dead.push(id.to_owned());
                if dead.len() == SWEEP_MAX {
                    break;
                }
            }
        }
        if !dead.is_empty() {
            let mut args = vec!["rm"];
            args.extend(dead.iter().map(String::as_str));
            call(&args)?;
        }
        Ok(dead)
    }

    /// The probe run (A8): the build's own flags, `entry.sh probe`, a fixed line format. The
    /// container is removed afterwards whatever the outcome.
    fn probe(&self) -> Result<(), ContainerError> {
        let limits = &self.inner.limits;
        let job = self.inner.jobs.start()?;
        let as_kib = limits.as_kib().to_string();
        let call = self.run_call(&job.name, limits, &["probe", &as_kib]);
        let end = self.inner.runner.run(&call, Some(&[]), PROBE, &job.cancel);
        let removed = self.remove(&job.name);
        let report = call_result(end, "probe run", PROBE.timeout);
        if !removed {
            self.inner.jobs.unconfirmed(&job.name);
            let cause = report
                .as_ref()
                .map_or_else(|f| f.why.clone(), |_| "finished".to_owned());
            return Err(ContainerError::Unconfirmed {
                job: job.name.clone(),
                cause,
            });
        }
        let report = match report {
            Ok(stdout) => String::from_utf8_lossy(&stdout).into_owned(),
            Err(f) if f.cancelled => return Err(ContainerError::Interrupted),
            Err(f) => return Err(f.into()),
        };
        report::check_probe(&report, limits, self.inner.cpus).map_err(ContainerError::Isolation)
    }

    /// The runtime call that starts a container as job `job` running `entry.sh <command>`
    /// under the in-container deadline (B2, B4, B5, C1, C3). The container is not removed on
    /// exit, so its OOM state can be read (B8); [`Self::remove`] removes it.
    pub(crate) fn run_call(&self, job: &str, l: &Limits, command: &[&str]) -> Call {
        let deadline = l
            .timeout
            .saturating_add(IN_CONTAINER_MARGIN)
            .as_secs()
            .max(1);
        let tmpfs = |dir: &str, opts: &str, size: u64| {
            format!("--tmpfs={dir}:rw,nosuid,nodev,{opts}size={size}")
        };
        let mut args: Vec<String> = vec![
            "run".into(),
            "--interactive".into(),
            "--pull=never".into(),
            format!("--name={job}"),
            format!("--label={KIND_LABEL}=build"),
            format!("--label={CREATOR_LABEL}={}", creator::this_process()),
            "--network=none".into(),
            "--read-only".into(),
            "--cap-drop=ALL".into(),
            "--security-opt=no-new-privileges".into(),
            format!("--user={USER}"),
            format!("--pids-limit={PIDS}"),
            format!("--memory={}", l.memory),
            format!("--memory-swap={}", l.memory),
            format!("--cpus={}", self.inner.cpus),
            format!(
                "--ulimit=cpu={}:{}",
                l.cpu_seconds,
                l.cpu_seconds.saturating_add(5)
            ),
            format!("--ulimit=fsize={0}:{0}", l.file_size),
            "--ulimit=core=0:0".into(),
            tmpfs("/scratch", "exec,", l.scratch),
            tmpfs("/tmp", "", TMP_BYTES),
            format!("--shm-size={SHM_BYTES}"),
            "--log-driver=none".into(),
            "--no-healthcheck".into(),
            "--sig-proxy=false".into(),
            format!("--entrypoint={TIMEOUT_BIN}"),
        ];
        if self.inner.runtime.kind == Kind::Podman {
            args.push("--http-proxy=false".into());
        }
        args.push(self.inner.image_id.clone());
        args.extend([
            "-s".into(),
            "KILL".into(),
            format!("{deadline}s"),
            ENTRY.into(),
        ]);
        args.extend(command.iter().map(|c| (*c).to_owned()));
        self.call(args)
    }

    fn call(&self, args: Vec<String>) -> Call {
        Call {
            program: self.inner.runtime.path.clone(),
            args: args.into_iter().map(OsString::from).collect(),
            env: self.inner.env.clone(),
        }
    }

    /// Kills and removes job `job` by its identity (C1); whether that is confirmed (exit 0, or
    /// the engine says the container is already gone).
    fn remove(&self, job: &str) -> bool {
        let call = self.call(vec!["rm".into(), "--force".into(), job.into()]);
        let bounds = Bounds {
            timeout: GRACE,
            ..CALL
        };
        let end = self
            .inner
            .runner
            .run(&call, None, bounds, &AtomicBool::new(false));
        match call_result(end, "rm", GRACE) {
            Ok(_) => true,
            Err(f) => f.exited && f.why.to_ascii_lowercase().contains("no such container"),
        }
    }

    /// Whether the engine saw an OOM kill in job `job`'s container (B8): its
    /// `.State.OOMKilled`, read before the container is removed. `None`: unknown.
    fn engine_oom(&self, job: &str) -> Option<bool> {
        let args = [
            "container",
            "inspect",
            "--format",
            "{{.State.OOMKilled}}",
            job,
        ];
        let state = short_call(
            &*self.inner.runner,
            &self.inner.runtime.path,
            &self.inner.env,
            &args,
        );
        match state.ok()?.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    /// Compiles `source` (already gated) in a fresh container and returns the `.wasm` (B, C).
    /// `config`'s limits must be the ones [`Self::check`] verified.
    pub(crate) fn build(
        &self,
        source: &str,
        max_source: usize,
        config: &FunctionBuildConfig,
    ) -> Result<Vec<u8>, HostError> {
        let limits = Limits::of(config)?;
        if limits != self.inner.limits {
            return Err(HostError::InvalidConfig {
                field: "FunctionBuildConfig",
                problem: "the limits differ from those ContainerBuild::check verified",
            });
        }
        let cancel = Arc::clone(config.cancel.flag());
        let job = (self.inner.jobs.start_with(cancel))
            .map_err(|e| HostError::ContainerEngine(e.to_string()))?;
        let (max_source, as_kib) = (max_source.to_string(), limits.as_kib().to_string());
        let call = self.run_call(&job.name, &limits, &["build", &max_source, &as_kib]);
        let mut frame = format!("ARC-SOURCE {}\n", source.len()).into_bytes();
        frame.extend_from_slice(source.as_bytes());
        let max_wasm = usize::try_from(limits.max_wasm).unwrap_or(usize::MAX);
        let bounds = Bounds {
            timeout: limits.timeout,
            stdout_cap: REPLY_HEADER_MAX.saturating_add(max_wasm).saturating_add(1),
            stderr_cap: limits.max_log.saturating_add(4096),
        };
        let end = self
            .inner
            .runner
            .run(&call, Some(&frame), bounds, &job.cancel);
        let engine = |what: &str| Err(HostError::ContainerEngine(what.to_owned()));
        let (result, cause) = match end {
            End::Exited {
                code,
                stdout,
                stderr,
            } => {
                let oom = || self.engine_oom(&job.name);
                (
                    report::classify(code, &stdout, &stderr, &limits, oom),
                    "finished",
                )
            }
            End::TimedOut => {
                let after = limits.timeout;
                (
                    Err(HostError::BuildTimeout {
                        after,
                        group_killed: true,
                    }),
                    "timed out",
                )
            }
            End::OutputHeld => (
                engine("the runtime exited, but something held its output open"),
                "output held open",
            ),
            End::Overflow { stdout } => (
                Err(report::overflow(&stdout, &limits)),
                "output over its cap",
            ),
            End::Cancelled => (Err(HostError::BuildCancelled), "cancelled"),
            End::Io(source) => {
                let path = self.inner.runtime.path.clone();
                (Err(HostError::Io { path, source }), "the runtime failed")
            }
        };
        if !self.remove(&job.name) {
            self.inner.jobs.unconfirmed(&job.name);
            return Err(HostError::ContainerRemovalUnconfirmed {
                job: job.name.clone(),
                cause,
            });
        }
        result
    }
}
