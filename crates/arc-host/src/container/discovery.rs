//! Finding and talking to the runtime before any container runs (D60; M5/02 A5, A6, A7, B3).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::runner::{Call, End, Runner};
use super::{CALL, ContainerError, INPUTS_LABEL, inputs_label, tail};
use crate::toolchain::owner_mode_problem;

/// Directories searched for `docker`, then `podman` (A5), in this order; the runtime CLI's
/// `PATH` is its own directory and those of these that pass the same check (B3).
pub(crate) const RUNTIME_DIRS: [&str; 5] = [
    "/usr/local/bin",
    "/opt/homebrew/bin",
    "/usr/bin",
    "/bin",
    "/opt/local/bin",
];

/// `docker` or `podman`: the few flags and templates that differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Docker,
    Podman,
}

/// The resolved runtime: its canonical path, run by that path only (A5), and the fixed `PATH`
/// its CLI gets (B3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Runtime {
    pub(crate) path: PathBuf,
    pub(crate) kind: Kind,
    pub(crate) cli_path: OsString,
}

/// Checks `path` (canonical) and each ancestor down to `trust_root` (in production `/`; tests
/// stop at a directory they own, so where the test binary lives does not matter): each must be
/// owned by this user or root and not world writable, sticky or not (A5; group-writable is
/// accepted, D60 residual).
fn check_ancestors(path: &Path, trust_root: &Path) -> Result<(), ContainerError> {
    use std::os::unix::fs::MetadataExt as _;
    let euid = rustix::process::geteuid().as_raw();
    let mut at = Some(path);
    while let Some(p) = at.filter(|p| p.starts_with(trust_root)) {
        let meta = (p.symlink_metadata()).map_err(|e| ContainerError::UnsafeRuntime {
            path: p.to_owned(),
            problem: format!("cannot be checked ({e})"),
        })?;
        if let Some(problem) = owner_mode_problem(meta.uid(), meta.mode(), euid, 0o002) {
            let problem = match problem {
                "owner" => "is owned by another user",
                _ => "is world writable",
            };
            return Err(ContainerError::UnsafeRuntime {
                path: p.to_owned(),
                problem: problem.to_owned(),
            });
        }
        at = p.parent();
    }
    Ok(())
}

/// The kind named by a file name: `docker…` or `podman…`.
fn kind_of(path: &Path) -> Option<Kind> {
    let name = path.file_name()?.to_str()?;
    if name.starts_with("docker") {
        Some(Kind::Docker)
    } else if name.starts_with("podman") {
        Some(Kind::Podman)
    } else {
        None
    }
}

/// Finds the runtime (A5): `override_` (the value of [`super::RUNTIME_VAR`]) if set, else
/// `docker` then `podman` in `dirs`; symlinks followed to the real file, which and whose
/// ancestors (down to `trust_root`) are checked. The kind comes from the name found or given,
/// else from the real file's (a link may name another file). The CLI's `PATH` is the runtime's
/// own directory and those of `fixed` ([`RUNTIME_DIRS`] in production) that pass the same
/// check.
pub(crate) fn find_runtime(
    override_: Option<&str>,
    dirs: &[&Path],
    fixed: &[&Path],
    trust_root: &Path,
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
    let path = given
        .canonicalize()
        .map_err(|e| ContainerError::UnsafeRuntime {
            path: given.clone(),
            problem: format!("cannot be resolved ({e})"),
        })?;
    check_ancestors(&path, trust_root)?;
    if !path.is_file() {
        return Err(ContainerError::UnsafeRuntime {
            path,
            problem: "is not a regular file".to_owned(),
        });
    }
    let kind = kind_of(&given)
        .or_else(|| kind_of(&path))
        .ok_or_else(|| ContainerError::UnknownRuntime(path.clone()))?;
    let own = path.parent().map(Path::to_path_buf);
    let fixed = fixed.iter().filter_map(|d| d.canonicalize().ok());
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in own.into_iter().chain(fixed) {
        if !dirs.contains(&dir) && check_ancestors(&dir, trust_root).is_ok() {
            dirs.push(dir);
        }
    }
    let cli_path = std::env::join_paths(&dirs).map_err(|_| ContainerError::UnsafeRuntime {
        path: path.clone(),
        problem: "its directory cannot be put into PATH".to_owned(),
    })?;
    Ok(Runtime {
        path,
        kind,
        cli_path,
    })
}

/// Why a bounded runtime call failed.
#[derive(Debug)]
pub(crate) struct CallFailure {
    /// What the call was (`info`, `image inspect`, …).
    pub(crate) what: String,
    /// The escaped stderr tail or what went wrong.
    pub(crate) why: String,
    /// Whether the CLI exited non-zero (as opposed to no answer, no start).
    pub(crate) exited: bool,
    /// Whether the call was cancelled ([`super::ContainerJobs::stop_all`]).
    pub(crate) cancelled: bool,
}

impl From<CallFailure> for ContainerError {
    fn from(f: CallFailure) -> Self {
        Self::Engine(format!("`{}` failed: {}", f.what, f.why))
    }
}

/// The one mapping of how a runtime call other than a build ended: its stdout on exit 0, else
/// why it failed (the escaped stderr tail of a non-zero exit, or what went wrong).
pub(crate) fn call_result(end: End, what: &str, timeout: Duration) -> Result<Vec<u8>, CallFailure> {
    let fail = |why: String, exited, cancelled| CallFailure {
        what: what.to_owned(),
        why,
        exited,
        cancelled,
    };
    Err(match end {
        End::Exited {
            code: Some(0),
            stdout,
            ..
        } => return Ok(stdout),
        End::Exited { code, stderr, .. } => {
            fail(format!("exit {code:?}: {}", tail(&stderr)), true, false)
        }
        End::TimedOut => fail(format!("no answer within {timeout:?}"), false, false),
        End::OutputHeld => fail(
            "its output stayed open after it exited".to_owned(),
            false,
            false,
        ),
        End::Overflow { .. } => fail("output over its cap".to_owned(), false, false),
        End::Cancelled => fail("interrupted".to_owned(), false, true),
        End::Io(e) => fail(format!("could not be run ({e})"), false, false),
    })
}

/// One bounded runtime call other than a run: its trimmed stdout on exit 0.
pub(crate) fn short_call(
    runner: &dyn Runner,
    program: &Path,
    env: &[(OsString, OsString)],
    args: &[&str],
) -> Result<String, CallFailure> {
    let call = Call {
        program: program.to_owned(),
        args: args.iter().map(OsString::from).collect(),
        env: env.to_vec(),
    };
    let what = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    let stdout = call_result(
        runner.run(&call, None, CALL, &AtomicBool::new(false)),
        &what,
        CALL.timeout,
    )?;
    Ok(String::from_utf8_lossy(&stdout).trim().to_owned())
}

/// The runtime CLI's whole environment (B3): the fixed `PATH`, then for docker the endpoint
/// the operator's client resolves (one `context inspect` with the operator's client
/// variables), which must be a local Unix socket (A6), and the private empty `DOCKER_CONFIG`
/// `dir`; for podman (refused when `CONTAINER_HOST` or `CONTAINER_CONNECTION` picks an engine)
/// its home and XDG variables and a private `CONTAINERS_CONF` in `dir` that also empties the
/// default mounts (`mounts.conf`).
pub(crate) fn client_env(
    runner: &dyn Runner,
    runtime: &Runtime,
    lookup: &dyn Fn(&str) -> Option<String>,
    dir: &Path,
) -> Result<Vec<(OsString, OsString)>, ContainerError> {
    let mut env: Vec<(OsString, OsString)> = vec![("PATH".into(), runtime.cli_path.clone())];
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
            let args = [
                "context",
                "inspect",
                "--format",
                "{{.Endpoints.docker.Host}}",
            ];
            let host = short_call(runner, &runtime.path, &operator, &args)?;
            if !host.starts_with("unix:///") || host.chars().any(char::is_control) {
                return Err(ContainerError::RemoteEngine(host));
            }
            env.push(("DOCKER_HOST".into(), host.into()));
            env.push(("DOCKER_CONFIG".into(), dir.into()));
        }
        Kind::Podman => {
            for var in ["CONTAINER_HOST", "CONTAINER_CONNECTION"] {
                if lookup(var).is_some() {
                    return Err(ContainerError::RemoteEngine(format!(
                        "chosen by {var} (unset it to use the local podman)"
                    )));
                }
            }
            let mounts = dir.join("mounts.conf");
            let conf = dir.join("containers.conf");
            let mounts_text = mounts
                .to_str()
                .filter(|m| !m.chars().any(|c| c == '"' || c == '\\' || c.is_control()));
            let Some(mounts_text) = mounts_text else {
                return Err(ContainerError::Io(std::io::Error::other(
                    "the private configuration directory cannot be named in containers.conf",
                )));
            };
            std::fs::write(&mounts, "").map_err(ContainerError::Io)?;
            let text = format!("[containers]\ndefault_mounts_file = \"{mounts_text}\"\n");
            std::fs::write(&conf, text).map_err(ContainerError::Io)?;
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
pub(crate) fn parse_info(info: &str) -> Result<(u64, u64), ContainerError> {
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

/// The `image inspect --format` template: the ID and the inputs label.
pub(crate) fn image_format() -> String {
    format!("{{{{.Id}}}} {{{{index .Config.Labels \"{INPUTS_LABEL}\"}}}}")
}

/// [`super::IMAGE`]'s ID from `image inspect` (A7): missing only when the engine says so (any
/// other failure is the engine's), stale unless its label is this binary's.
pub(crate) fn parse_image(
    inspected: Result<String, CallFailure>,
) -> Result<String, ContainerError> {
    let image = match inspected {
        Ok(image) => image,
        Err(f) => {
            let why = f.why.to_ascii_lowercase();
            let missing = ["no such image", "image not known", "no such object"];
            return Err(if f.exited && missing.iter().any(|m| why.contains(m)) {
                ContainerError::ImageMissing
            } else {
                f.into()
            });
        }
    };
    let (id, found) = image.split_once(' ').unwrap_or((&image, ""));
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
