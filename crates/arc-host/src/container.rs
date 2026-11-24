//! The container build environment (D60, M5/02): a live build compiles model-written Rust in a
//! fresh container started through `docker` or `podman`, never on the bare host (Q5 option C;
//! D40 a, e, f; D55 f, g).
//!
//! Only the compiler moves: the source gate, digesting and publishing stay on the host
//! ([`build_component`](crate::build_component)). The gated source goes in on stdin as one
//! frame (`ARC-SOURCE <len>\n` + bytes) and stdin stays open for the rest of the run; the reply
//! comes back on stdout (`ARC-REPLY <ok|failed> <oom kills> <len>\n` + the `.wasm`); stderr is
//! the compiler log. No host path, variable or file enters the container (no mount, no `cp`).
//!
//! [`ContainerBuild::check`] runs once per process before anything is paid for: the runtime
//! (A5), a local engine that answers (A6), the image with this binary's inputs label, run
//! by its immutable ID and never pulled (A7), and a probe run that reports the isolation in
//! force (A8). Every runtime call has its own timeout and output cap; the CLI runs with a
//! cleared environment and without the operator's client configuration (B3).

mod runner;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::HostError;
use crate::function_build::{ARC_GUEST_WORKSPACE, FunctionBuildConfig, TEMPLATE_FILES};
use crate::guest_build::PINNED_TOOLCHAIN;
use runner::{Bounds, Call, End, RealRunner, Runner};

/// The image every container build runs (built by [`SETUP_COMMAND`]; run by its ID, D60).
pub const IMAGE: &str = "localhost/arc-guest-build:d60";
/// The image label holding [`inputs_label`].
pub const INPUTS_LABEL: &str = "org.reasoning-cache.inputs";
/// The variable that names the runtime by absolute path instead of the fixed directories.
pub const RUNTIME_VAR: &str = "ARC_CONTAINER_RUNTIME";
/// The setup command that builds and labels [`IMAGE`].
pub const SETUP_COMMAND: &str = "scripts/container-image";
/// How long cleanup may take after the build's wall timeout (C2), and the margin of the
/// in-container deadline (C3): a build call returns within `timeout + GRACE`.
pub const GRACE: Duration = Duration::from_secs(30);
/// Directories searched for `docker`, then `podman` (A5), in this order.
pub const RUNTIME_DIRS: [&str; 5] = [
    "/usr/local/bin",
    "/opt/homebrew/bin",
    "/usr/bin",
    "/bin",
    "/opt/local/bin",
];

/// The build context's files besides the template ([`TEMPLATE_FILES`], [`ARC_GUEST_WORKSPACE`]).
const CONTAINERFILE: &str = include_str!("../../../container/Containerfile");
const ENTRY_SH: &str = include_str!("../../../container/entry.sh");
/// Where the entry script is in the image, and PID 1 of every run (C3).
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
/// Bounds of the runtime calls other than the build (Bounds).
const CALL: Bounds = Bounds {
    timeout: Duration::from_secs(15),
    stdout_cap: 64 << 10,
    stderr_cap: 4 << 10,
};
const PROBE: Bounds = Bounds {
    timeout: Duration::from_secs(60),
    stdout_cap: 4 << 10,
    stderr_cap: 4 << 10,
};
/// Longest reply header the host reads before the `.wasm`.
const REPLY_HEADER_MAX: usize = 64;
/// The environment names the probe accepts inside the container (B3): the image's own `ENV`
/// (the base's `PATH`, `RUSTUP_HOME`, `CARGO_HOME`, `RUST_VERSION`) and the engine's
/// `HOSTNAME`, `HOME` and podman's `container`. `arc-host` passes no `--env`.
pub const CONTAINER_ENV: [&str; 7] = [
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
    /// Neither `docker` nor `podman` in [`RUNTIME_DIRS`], and no [`RUNTIME_VAR`].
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
        path: PathBuf,
        /// What is wrong.
        problem: String,
    },
    /// The runtime's file is named neither `docker*` nor `podman*`.
    #[error("container runtime {}: not docker or podman", .0.display())]
    UnknownRuntime(PathBuf),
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
        "container isolation not in force: {0}; the engine ignores a limit (rootless podman \
         needs the memory, pids and cpu cgroup controllers delegated)"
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
    /// The build config cannot run in a container (a disabled or zero limit, B5).
    #[error("container build config: {0}")]
    Config(#[source] HostError),
    /// The private client configuration directory could not be made.
    #[error("container client configuration: {0}")]
    Io(#[source] std::io::Error),
}

/// `docker` or `podman`: the few flags and templates that differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Docker,
    Podman,
}

/// The resolved runtime: its canonical path, run by that path only (A5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Runtime {
    pub(crate) path: PathBuf,
    pub(crate) kind: Kind,
}

/// A checked container environment (A5 to A8): clone it into every
/// [`FunctionBuildConfig`] that should build in it; clones share the job table, so
/// [`Self::stop_all`] reaches every build started through any of them.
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
    jobs: Mutex<Jobs>,
    /// Holds the private, empty client configuration while builds may run.
    _client_config: tempfile::TempDir,
}

#[derive(Debug, Default)]
struct Jobs {
    stopped: bool,
    active: BTreeMap<String, Arc<AtomicBool>>,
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
    /// The limits of `config`, or `InvalidConfig` for a `None` or zero one (B5).
    pub(crate) fn of(config: &FunctionBuildConfig) -> Result<Self, HostError> {
        let b = &config.build;
        let need = |field, v: Option<u64>| match v {
            Some(v) if v > 0 => Ok(v),
            _ => Err(HostError::InvalidConfig {
                field,
                problem: "must be set and above zero for a container build",
            }),
        };
        let rss = need("BuildOptions::max_rss_bytes", b.max_rss_bytes)?;
        let scratch = need(
            "FunctionBuildConfig::max_target_bytes",
            Some(config.max_target_bytes),
        )?;
        if b.timeout.is_zero() {
            return Err(HostError::InvalidConfig {
                field: "BuildOptions::timeout",
                problem: "must be above zero",
            });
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
            max_log: usize::try_from(need(
                "BuildOptions::max_log_bytes",
                Some(b.max_log_bytes as u64),
            )?)
            .unwrap_or(usize::MAX),
        })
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

/// Finds the runtime (A5): `override_` (the value of [`RUNTIME_VAR`]) if set, else `docker`
/// then `podman` in `dirs`; symlinks followed to the real file, whose ancestors are checked.
pub(crate) fn find_runtime(
    override_: Option<&str>,
    dirs: &[&Path],
) -> Result<Runtime, ContainerError> {
    let given = match override_ {
        Some(v) if v.starts_with('/') => PathBuf::from(v),
        Some(v) => return Err(ContainerError::BadRuntimeVar(v.to_owned())),
        None => ["docker", "podman"]
            .iter()
            .flat_map(|name| dirs.iter().map(move |d| d.join(name)))
            .find(|p| p.is_file())
            .ok_or(ContainerError::NoRuntime)?,
    };
    let unsafe_at = |path: &Path, problem: String| ContainerError::UnsafeRuntime {
        path: path.to_owned(),
        problem,
    };
    let path = given
        .canonicalize()
        .map_err(|e| unsafe_at(&given, format!("cannot be resolved ({e})")))?;
    let euid = rustix::process::geteuid().as_raw();
    let mut at = Some(path.as_path());
    while let Some(p) = at {
        use std::os::unix::fs::MetadataExt as _;
        let meta =
            (p.symlink_metadata()).map_err(|e| unsafe_at(p, format!("cannot be checked ({e})")))?;
        if let Some(problem) = owner_problem(meta.uid(), meta.mode(), euid) {
            return Err(unsafe_at(p, problem.to_owned()));
        }
        at = p.parent();
    }
    if !path.is_file() {
        return Err(unsafe_at(&path, "is not a regular file".to_owned()));
    }
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let kind = if name.starts_with("docker") {
        Kind::Docker
    } else if name.starts_with("podman") {
        Kind::Podman
    } else {
        return Err(ContainerError::UnknownRuntime(path));
    };
    Ok(Runtime { path, kind })
}

/// Why a runtime file or ancestor with `uid` and `mode` could be swapped by another user (A5):
/// owned by neither this user nor root, or world writable (sticky or not). Group-writable is
/// accepted (D60 residual).
pub(crate) fn owner_problem(uid: u32, mode: u32, euid: u32) -> Option<&'static str> {
    if uid != euid && uid != 0 {
        Some("is owned by another user")
    } else if mode & 0o002 != 0 {
        Some("is world writable")
    } else {
        None
    }
}

/// One bounded runtime call other than a run (A6, A7): its trimmed stdout on exit 0, else an
/// engine refusal naming the call.
fn short_call(
    runner: &dyn Runner,
    runtime: &Runtime,
    env: &[(OsString, OsString)],
    args: &[&str],
) -> Result<String, ContainerError> {
    let call = Call {
        program: runtime.path.clone(),
        args: args.iter().map(OsString::from).collect(),
        env: env.to_vec(),
    };
    let why = match runner.run(&call, None, CALL, &AtomicBool::new(false)) {
        End::Exited {
            code: Some(0),
            stdout,
            ..
        } => return Ok(String::from_utf8_lossy(&stdout).trim().to_owned()),
        End::Exited { stderr, .. } => tail(&stderr),
        End::TimedOut => format!("no answer within {:?}", CALL.timeout),
        End::Overflow => "output over its cap".to_owned(),
        End::Cancelled | End::Io(_) => "could not be run".to_owned(),
    };
    let what = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    Err(ContainerError::Engine(format!("`{what}` failed: {why}")))
}

/// The runtime CLI's whole environment (B3). Docker: `PATH`, the endpoint the operator's client
/// resolves (one `context inspect` with the operator's client variables), which must be a local
/// Unix socket (A6), and the private empty `DOCKER_CONFIG` `dir`. Podman: `PATH`, its home and
/// XDG variables and an empty `CONTAINERS_CONF` in `dir`.
fn client_env(
    runner: &dyn Runner,
    runtime: &Runtime,
    lookup: &dyn Fn(&str) -> Option<String>,
    dir: &Path,
) -> Result<Vec<(OsString, OsString)>, ContainerError> {
    let path = lookup("PATH").unwrap_or_else(|| "/usr/bin:/bin".to_owned());
    let mut env: Vec<(OsString, OsString)> = vec![("PATH".into(), path.into())];
    let with = |env: &mut Vec<(OsString, OsString)>, vars: &[&str]| {
        for var in vars {
            env.extend(lookup(var).map(|v| (OsString::from(var), OsString::from(v))));
        }
    };
    match runtime.kind {
        Kind::Docker => {
            let mut operator = env.clone();
            let vars = ["HOME", "DOCKER_CONFIG", "DOCKER_CONTEXT", "DOCKER_HOST"];
            with(&mut operator, &vars);
            with(&mut operator, &["XDG_RUNTIME_DIR"]);
            let format = "{{.Endpoints.docker.Host}}";
            let host = short_call(
                runner,
                runtime,
                &operator,
                &["context", "inspect", "--format", format],
            )?;
            if !host.starts_with("unix:///") || host.chars().any(char::is_control) {
                return Err(ContainerError::RemoteEngine(host));
            }
            env.push(("DOCKER_HOST".into(), host.into()));
            env.push(("DOCKER_CONFIG".into(), dir.into()));
        }
        Kind::Podman => {
            let conf = dir.join("containers.conf");
            std::fs::write(&conf, "").map_err(ContainerError::Io)?;
            with(
                &mut env,
                &[
                    "HOME",
                    "XDG_RUNTIME_DIR",
                    "XDG_CONFIG_HOME",
                    "XDG_DATA_HOME",
                ],
            );
            env.push(("CONTAINERS_CONF".into(), conf.into()));
        }
    }
    Ok(env)
}

/// `<memory bytes> <cpus> <remote>` from `info` (A6, A8).
fn parse_info(info: &str) -> Result<(u64, u64), ContainerError> {
    match info.split_whitespace().collect::<Vec<_>>()[..] {
        [_, _, "true"] => Err(ContainerError::RemoteEngine(
            "a podman remote connection".to_owned(),
        )),
        [m, c, "false"] => match (m.parse::<u64>(), c.parse::<u64>()) {
            (Ok(m), Ok(c)) if c > 0 => Ok((m, c)),
            _ => Err(ContainerError::Engine(format!(
                "unexpected `info` output {info:?}"
            ))),
        },
        _ => Err(ContainerError::Engine(format!(
            "unexpected `info` output {info:?}"
        ))),
    }
}

/// The image ID from `<id> <inputs label>`, if the label is this binary's (A7).
fn parse_image(image: &str) -> Result<String, ContainerError> {
    let (id, found) = image.split_once(' ').unwrap_or((image, ""));
    let hex = id.strip_prefix("sha256:").unwrap_or(id);
    if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ContainerError::Engine(format!(
            "unexpected image ID {id:?}"
        )));
    }
    let expected = inputs_label();
    if found != expected {
        return Err(ContainerError::ImageStale {
            found: found.to_owned(),
            expected,
        });
    }
    Ok(id.to_owned())
}

impl ContainerBuild {
    /// Checks the container environment for builds with `config`'s limits (A5 to A8), reading
    /// [`RUNTIME_VAR`] and the client's variables through `lookup`. Runs the runtime CLI: a
    /// few bounded calls and one short probe container.
    pub fn check(
        lookup: &dyn Fn(&str) -> Option<String>,
        config: &FunctionBuildConfig,
    ) -> Result<Self, ContainerError> {
        let dirs: Vec<&Path> = RUNTIME_DIRS.iter().map(Path::new).collect();
        let runtime = find_runtime(lookup(RUNTIME_VAR).as_deref(), &dirs)?;
        Self::check_with(Box::new(RealRunner), runtime, lookup, config)
    }

    /// [`Self::check`] after runtime discovery, on `runner`.
    pub(crate) fn check_with(
        runner: Box<dyn Runner>,
        runtime: Runtime,
        lookup: &dyn Fn(&str) -> Option<String>,
        config: &FunctionBuildConfig,
    ) -> Result<Self, ContainerError> {
        let limits = Limits::of(config).map_err(ContainerError::Config)?;
        let client_config = tempfile::Builder::new()
            .prefix("arc-container-client-")
            .tempdir()
            .map_err(ContainerError::Io)?;
        let env = client_env(&*runner, &runtime, lookup, client_config.path())?;
        let call = |args: &[&str]| short_call(&*runner, &runtime, &env, args);
        let info_format = match runtime.kind {
            Kind::Docker => "{{.MemTotal}} {{.NCPU}} false",
            Kind::Podman => "{{.Host.MemTotal}} {{.Host.CPUs}} {{.Host.ServiceIsRemote}}",
        };
        let (mem, cpus) = parse_info(&call(&["info", "--format", info_format])?)?;
        let label_format = format!("{{{{.Id}}}} {{{{index .Config.Labels \"{INPUTS_LABEL}\"}}}}");
        let image = call(&["image", "inspect", "--format", &label_format, IMAGE])
            .map_err(|_| ContainerError::ImageMissing)?;
        let image_id = parse_image(&image)?;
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
                jobs: Mutex::default(),
                _client_config: client_config,
            }),
        };
        build.probe(&limits)?;
        Ok(build)
    }

    /// The runtime's canonical path.
    pub fn runtime(&self) -> &Path {
        &self.inner.runtime.path
    }

    /// The immutable image ID every build runs (A7).
    pub fn image_id(&self) -> &str {
        &self.inner.image_id
    }

    /// Kills and removes the container of every build running now and refuses to start new
    /// ones (C4). Returns the job identities whose removal could not be confirmed.
    pub fn stop_all(&self) -> Vec<String> {
        let active: Vec<(String, Arc<AtomicBool>)> = {
            let mut jobs = self.jobs();
            jobs.stopped = true;
            jobs.active
                .iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut unconfirmed = Vec::new();
        for (job, cancel) in active {
            cancel.store(true, Ordering::Relaxed);
            if !self.remove(&job) {
                unconfirmed.push(job);
            }
        }
        unconfirmed
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, Jobs> {
        self.inner
            .jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The probe run (A8): the build's own flags, `entry.sh probe`, a fixed line format.
    fn probe(&self, limits: &Limits) -> Result<(), ContainerError> {
        let job = new_job_id().map_err(ContainerError::Io)?;
        let call = self.run_call(&job, limits, &["probe"]);
        let out = match self
            .inner
            .runner
            .run(&call, Some(&[]), PROBE, &AtomicBool::new(false))
        {
            End::Exited {
                code: Some(0),
                stdout,
                ..
            } => String::from_utf8_lossy(&stdout).into_owned(),
            End::Exited { code, stderr, .. } => {
                return Err(ContainerError::Engine(format!(
                    "probe run exited {code:?}: {}",
                    tail(&stderr)
                )));
            }
            other => {
                self.remove(&job);
                return Err(ContainerError::Engine(format!(
                    "probe run: {}",
                    end_name(&other)
                )));
            }
        };
        check_probe(&out, limits, self.inner.cpus).map_err(ContainerError::Isolation)
    }

    /// The runtime call that starts a container as job `job` running `entry.sh <command>`
    /// under the in-container deadline (B2, B4, B5, C1, C3).
    pub(crate) fn run_call(&self, job: &str, l: &Limits, command: &[&str]) -> Call {
        let deadline = l.timeout.saturating_add(GRACE / 3).as_secs().max(1);
        let tmpfs = |dir: &str, opts: &str, size: u64| {
            format!("--tmpfs={dir}:rw,nosuid,nodev,{opts}size={size}")
        };
        let mut args: Vec<String> = vec![
            "run".into(),
            "--rm".into(),
            "--interactive".into(),
            "--pull=never".into(),
            format!("--name={job}"),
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
            format!("--ulimit=as={0}:{0}", l.address_space),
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
        Call {
            program: self.inner.runtime.path.clone(),
            args: args.into_iter().map(OsString::from).collect(),
            env: self.inner.env.clone(),
        }
    }

    /// Kills and removes job `job` by its identity (C1); whether that is confirmed.
    fn remove(&self, job: &str) -> bool {
        let call = Call {
            program: self.inner.runtime.path.clone(),
            args: ["rm", "--force", job].iter().map(OsString::from).collect(),
            env: self.inner.env.clone(),
        };
        let bounds = Bounds {
            timeout: GRACE,
            ..CALL
        };
        match self
            .inner
            .runner
            .run(&call, None, bounds, &AtomicBool::new(false))
        {
            End::Exited { code: Some(0), .. } => true,
            End::Exited { stderr, .. } => String::from_utf8_lossy(&stderr)
                .to_ascii_lowercase()
                .contains("no such container"),
            _ => false,
        }
    }

    /// Compiles `source` (already gated) in a fresh container and returns the `.wasm` (B, C).
    pub(crate) fn build(
        &self,
        source: &str,
        max_source: usize,
        config: &FunctionBuildConfig,
    ) -> Result<Vec<u8>, HostError> {
        let limits = Limits::of(config)?;
        let job = new_job_id().map_err(|source| HostError::Io {
            path: "/dev/urandom".into(),
            source,
        })?;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut jobs = self.jobs();
            if jobs.stopped {
                return Err(HostError::ContainerEngine(
                    "the build was interrupted; no new container is started".to_owned(),
                ));
            }
            jobs.active.insert(job.clone(), Arc::clone(&cancel));
        }
        let max_source = max_source.to_string();
        let call = self.run_call(&job, &limits, &["build", &max_source]);
        let mut frame = format!("ARC-SOURCE {}\n", source.len()).into_bytes();
        frame.extend_from_slice(source.as_bytes());
        let bounds = Bounds {
            timeout: limits.timeout,
            stdout_cap: REPLY_HEADER_MAX
                .saturating_add(usize::try_from(limits.max_wasm).unwrap_or(usize::MAX))
                .saturating_add(1),
            stderr_cap: limits.max_log,
        };
        let end = self.inner.runner.run(&call, Some(&frame), bounds, &cancel);
        let after = |cause| {
            if self.remove(&job) {
                Ok(())
            } else {
                Err(HostError::ContainerRemovalUnconfirmed {
                    job: job.clone(),
                    cause,
                })
            }
        };
        let result = match end {
            End::Exited {
                code,
                stdout,
                stderr,
            } => read_reply(code, &stdout, &stderr, &limits),
            End::TimedOut => after("timed out").and(Err(HostError::BuildTimeout {
                after: limits.timeout,
                group_killed: true,
            })),
            End::Overflow => {
                after("output over its cap").and(Err(HostError::BuildOutputTooLarge {
                    what: "component",
                    size: bounds.stdout_cap as u64,
                    max: limits.max_wasm,
                }))
            }
            End::Cancelled => after("interrupted").and(Err(HostError::ContainerEngine(
                "the build was interrupted".to_owned(),
            ))),
            End::Io(source) => after("the runtime failed").and(Err(HostError::Io {
                path: self.inner.runtime.path.clone(),
                source,
            })),
        };
        self.jobs().active.remove(&job);
        result
    }
}

/// A fresh job identity (C1): `arc-build-` and 32 hex digits from the OS.
fn new_job_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(format!("arc-build-{}", hex::encode(bytes)))
}

fn end_name(end: &End) -> &'static str {
    match end {
        End::Exited { .. } => "exited",
        End::TimedOut => "no answer in time",
        End::Overflow => "output over its cap",
        End::Cancelled => "cancelled",
        End::Io(_) => "could not be run",
    }
}

/// The last bytes of runtime stderr, control characters escaped.
fn tail(stderr: &[u8]) -> String {
    escape_log(&String::from_utf8_lossy(
        &stderr[stderr.len().saturating_sub(512)..],
    ))
}

/// `log` with every control character except newline and tab escaped (B9).
pub(crate) fn escape_log(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    for c in log.chars() {
        if c.is_control() && c != '\n' && c != '\t' {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// The build's outcome from its reply (B6, B7, B8). Untrusted, like model output.
pub(crate) fn read_reply(
    code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
    limits: &Limits,
) -> Result<Vec<u8>, HostError> {
    let engine = |what: &str| {
        HostError::ContainerEngine(format!(
            "{what} (exit status {code:?}); the engine could not run the build: {}",
            tail(stderr)
        ))
    };
    let Some(newline) = stdout
        .iter()
        .take(REPLY_HEADER_MAX)
        .position(|&b| b == b'\n')
    else {
        return Err(engine(if stdout.is_empty() {
            "no reply"
        } else {
            "malformed reply"
        }));
    };
    let header = std::str::from_utf8(&stdout[..newline]).map_err(|_| engine("malformed reply"))?;
    let body = &stdout[newline + 1..];
    let [status, oom, len] = match header.strip_prefix("ARC-REPLY ") {
        Some(rest) => match rest.split(' ').collect::<Vec<_>>()[..] {
            [s, o, l] => [s, o, l],
            _ => return Err(engine("malformed reply")),
        },
        None => return Err(engine("malformed reply")),
    };
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let (Some(oom), Some(len)) = (number(oom), number(len)) else {
        return Err(engine("malformed reply"));
    };
    if oom > 0 {
        return Err(HostError::BuildMemoryExceeded {
            rss: limits.memory,
            max: limits.memory,
            group_killed: true,
        });
    }
    if status == "ok" && len > limits.max_wasm {
        return Err(HostError::BuildOutputTooLarge {
            what: "component",
            size: len,
            max: limits.max_wasm,
        });
    }
    if body.len() as u64 != len {
        return Err(engine(if (body.len() as u64) < len {
            "truncated reply"
        } else {
            "trailing bytes after the reply"
        }));
    }
    match (status, code) {
        ("failed", Some(0)) if len == 0 => {
            let log = String::from_utf8_lossy(stderr);
            let mut start = log.len().saturating_sub(limits.max_log);
            while !log.is_char_boundary(start) {
                start += 1;
            }
            Err(HostError::GuestBuild(format!(
                "cargo build -p cache-fn (container): failed\n…{}",
                escape_log(&log[start..])
            )))
        }
        ("ok", Some(0)) if body.starts_with(b"\0asm") => Ok(body.to_vec()),
        ("ok", Some(0)) => Err(HostError::MissingArtifact(PathBuf::from(
            "<container>/cache_fn.wasm",
        ))),
        _ => Err(engine("unexpected reply")),
    }
}

/// Checks the probe's report (A8): unparseable, unknown or missing lines are a refusal.
pub(crate) fn check_probe(out: &str, l: &Limits, cpus: u64) -> Result<(), String> {
    let mut facts: BTreeMap<&str, &str> = BTreeMap::new();
    let mut ended = false;
    for line in out.lines() {
        if ended {
            return Err("probe output after its end".to_owned());
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        match key {
            "end" if value.is_empty() => ended = true,
            "env" => {
                if !CONTAINER_ENV.contains(&value) {
                    return Err(format!(
                        "the container environment holds {value:?}, outside the fixed list"
                    ));
                }
            }
            "uid" | "net" | "rootfs" | "memory.max" | "memory.swap.max" | "pids.max"
            | "cpu.max" | "swaptotal" => {
                if facts.insert(key, value).is_some() {
                    return Err(format!("probe repeats {key}"));
                }
            }
            _ => return Err(format!("unexpected probe line {:?}", escape_log(line))),
        }
    }
    if !ended {
        return Err("the probe output is incomplete".to_owned());
    }
    let get = |k: &str| {
        facts
            .get(k)
            .copied()
            .ok_or_else(|| format!("the probe did not report {k}"))
    };
    let num = |k: &str| {
        get(k).and_then(|v| {
            v.parse::<u64>()
                .map_err(|_| format!("{k} is {v:?}, not a limit"))
        })
    };
    if num("uid")? == 0 {
        return Err("the build runs as root".to_owned());
    }
    if get("net")? != "lo" {
        return Err(format!(
            "network interfaces {:?}, not only loopback",
            get("net")?
        ));
    }
    if get("rootfs")? != "ro" {
        return Err("the root filesystem is writable".to_owned());
    }
    if !(1..=l.memory).contains(&num("memory.max")?) {
        return Err(format!(
            "memory limit {} not {}",
            num("memory.max")?,
            l.memory
        ));
    }
    if get("memory.swap.max")? != "0" && get("swaptotal")? != "0" {
        return Err("swap beyond the memory limit is possible".to_owned());
    }
    if !(1..=PIDS).contains(&num("pids.max")?) {
        return Err(format!("process limit {} not {PIDS}", num("pids.max")?));
    }
    let cpu = get("cpu.max")?;
    let quota = cpu
        .split_once(' ')
        .and_then(|(q, p)| Some((q.parse::<u64>().ok()?, p.parse::<u64>().ok()?)));
    match quota {
        Some((q, p)) if q > 0 && p > 0 && q <= cpus.saturating_mul(p) => Ok(()),
        _ => Err(format!("CPU quota {cpu:?} not at most {cpus} CPUs")),
    }
}
