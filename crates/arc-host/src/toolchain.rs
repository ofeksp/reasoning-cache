//! The pinned toolchain `build_function` runs (D40): resolved from the environment **once per
//! process** ([`Toolchain::resolve`]), then called by absolute path with a fixed `PATH` and no
//! rustup variables. The operator's environment at that first resolution is trusted, as when
//! running cargo by hand; after it, no change to `PATH`, `HOME`, `RUSTUP_HOME` or any rustup
//! variable changes which toolchain or `cc` a build uses. (`FunctionBuildConfig::new` still
//! reads `CARGO_HOME`/`HOME` on each call to pick the registry the `.crate` files are copied
//! from; those are checked against the lockfile, so a change there can fail a build but not
//! change the code built, D35.)
//!
//! Resolution reads only `RUSTUP_HOME` and `HOME`, through a lookup (tests inject one): the
//! sysroot is `<rustup home>/toolchains/<PINNED_TOOLCHAIN>-<host>`, where the rustup home is
//! `$RUSTUP_HOME`, else `$HOME/.rustup`. It never runs a `cargo`, `rustc` or `rustup` found on
//! `PATH`. The system C compiler (build scripts and proc macros of the locked dependencies are
//! linked for the host by `cc`) comes only from fixed system directories ([`CC_DIRS`]), unless
//! the operator gives a `cc` directory ([`Toolchain::from_parts`]). An operator may also give a
//! sysroot ([`Toolchain::from_sysroot`]). Either way the same checks run before any build:
//! everything below the sysroot (which may hold no symlink at all, D55 a), the
//! `cc` directory and `cc` are owned by this user or root and not group or world writable; no path contains `:`, `"`, `\` or a control character; `rustc` and `cargo` report
//! the pinned version; the sysroot has the `wasm32-wasip2` standard library.

use std::ffi::OsString;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::BuildOptions;
use crate::guest_build::{GUEST_TARGET, PINNED_TOOLCHAIN, run_group};

/// How long one version query of the toolchain may take.
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

/// The directories `cc` is taken from, in order, unless the operator gives one.
pub const CC_DIRS: [&str; 2] = ["/usr/bin", "/bin"];

/// The process-wide result of [`Toolchain::resolve`].
pub(crate) static DEFAULT_TOOLCHAIN: OnceLock<Toolchain> = OnceLock::new();

/// Why the pinned toolchain could not be resolved or was refused (D40). `build_function`
/// returns it as [`HostError::Toolchain`](crate::HostError::Toolchain) before anything is built.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum ToolchainError {
    /// Neither `RUSTUP_HOME` nor `HOME` is set: give a sysroot instead.
    #[error("neither RUSTUP_HOME nor HOME is set; give the toolchain's sysroot")]
    NoRustupHome,
    /// The pinned toolchain is not installed there (`rustup toolchain install`). Embeds the
    /// expected sysroot.
    #[error("toolchain {PINNED_TOOLCHAIN} is not installed at {}", .0.display())]
    NotInstalled(PathBuf),
    /// A file or directory of the toolchain, or the given `cc` directory, cannot be read.
    #[error("cannot read {}", path.display())]
    Missing {
        /// The path.
        path: PathBuf,
        /// The I/O error.
        #[source]
        source: Arc<std::io::Error>,
    },
    /// `rustc -vV` or `cargo -V` could not be run, timed out, failed, or reported no host.
    #[error("{} failed: {problem}", path.display())]
    Query {
        /// The tool.
        path: PathBuf,
        /// What went wrong.
        problem: String,
    },
    /// A path contains `:`, `"`, `\`, a control character or is not UTF-8, so it cannot be put
    /// into `PATH` or cargo's `--config` unchanged.
    #[error("unusable toolchain path {}", .0.display())]
    UnusablePath(PathBuf),
    /// No executable `cc` in [`CC_DIRS`].
    #[error("no executable cc in {CC_DIRS:?}; give a cc directory")]
    NoCc,
    /// `rustc` or `cargo` does not report the pinned version. Embeds the tool's path and its
    /// version line (capped).
    #[error("{} does not report version {PINNED_TOOLCHAIN}: {found:?}", path.display())]
    WrongVersion {
        /// The tool.
        path: PathBuf,
        /// What it reported.
        found: String,
    },
    /// The sysroot has no `wasm32-wasip2` standard library. Embeds the sysroot.
    #[error("toolchain {} lacks the wasm32-wasip2 standard library", .0.display())]
    MissingTarget(PathBuf),
    /// A checked toolchain or `cc` path is group or world writable (a rustup install made
    /// under `umask 002`, Ubuntu's default, is). The message names the path and the fix.
    #[error(
        "{} is group or world writable, so the toolchain is refused; remove group and world \
         write access, e.g. `{}` (a toolchain installed under umask 002, Ubuntu's default, is \
         group writable)",
        path.display(),
        chmod_fix(path, sysroot.as_deref())
    )]
    Writable {
        /// The offending path.
        path: PathBuf,
        /// The sysroot, if `path` belongs to it (the fix is then recursive on the sysroot).
        sysroot: Option<PathBuf>,
    },
    /// A checked toolchain or `cc` path is owned by a user other than this one or root.
    #[error(
        "{} is owned by another user; install the toolchain as this user (or root), or `chown` \
         it to this user if you trust its contents",
        .0.display()
    )]
    ForeignOwner(PathBuf),
    /// The sysroot holds a symlink (D55 a): a checked symlink can still be re-pointed through
    /// a directory outside the sysroot after the check, so none is accepted. Embeds the
    /// symlink.
    #[error(
        "{} is a symlink inside the toolchain's sysroot, so the toolchain is refused; replace \
         it with what it points to",
        .0.display()
    )]
    SymlinkInSysroot(PathBuf),
    /// The config builds in the container (D60, `FunctionBuildConfig::for_container`), so no
    /// host toolchain was resolved; a host build with it is refused.
    #[error("no host toolchain: this config builds in the container (D60)")]
    NotUsed,
}

impl ToolchainError {
    /// A [`Self::Writable`] for a path of `sysroot` names the sysroot in its fix.
    fn of_sysroot(self, sysroot: &Path) -> Self {
        match self {
            Self::Writable { path, .. } => Self::Writable {
                path,
                sysroot: Some(sysroot.to_owned()),
            },
            other => other,
        }
    }
}

/// The command that removes group and world write access: recursive on the sysroot if the
/// path belongs to it, else on the path alone.
/// The path is single-quoted for a POSIX shell (a `'` inside becomes `'\''`).
pub(crate) fn chmod_fix(path: &Path, sysroot: Option<&Path>) -> String {
    let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', r"'\''"));
    match sysroot {
        Some(root) => format!("chmod -R g-w,o-w {}", quote(root)),
        None => format!("chmod g-w,o-w {}", quote(path)),
    }
}

/// A checked, pinned toolchain (D40). Build it with [`Toolchain::resolve`],
/// [`Toolchain::from_sysroot`] or [`Toolchain::from_parts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    sysroot: PathBuf,
    cargo: PathBuf,
    rustc: PathBuf,
    cc_dir: PathBuf,
    wasm_linker: PathBuf,
    build_path: OsString,
}

impl Toolchain {
    /// The pinned toolchain resolved from the process environment, **once per process**: the
    /// first successful resolution is kept and returned by every later call, whatever the
    /// environment then holds (a failure is not kept, so a later install can still succeed).
    pub fn resolve() -> Result<Self, ToolchainError> {
        Self::resolve_in(&DEFAULT_TOOLCHAIN, |k| std::env::var_os(k))
    }

    /// [`Self::resolve`] with its cache and environment given.
    pub(crate) fn resolve_in(
        cell: &OnceLock<Toolchain>,
        lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, ToolchainError> {
        once(cell, || Self::resolve_with(lookup))
    }

    /// Checks the toolchain at `sysroot` (given by the operator), with `cc` from [`CC_DIRS`].
    pub fn from_sysroot(sysroot: &Path) -> Result<Self, ToolchainError> {
        let dirs = CC_DIRS.map(Path::new);
        Self::from_parts(sysroot, cc_dir_in(&dirs)?)
    }

    /// An uncached resolution reading `RUSTUP_HOME` and `HOME` through `lookup`.
    pub(crate) fn resolve_with(
        lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, ToolchainError> {
        let var = |k: &str| lookup(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let rustup_home = var("RUSTUP_HOME")
            .or_else(|| var("HOME").map(|h| h.join(".rustup")))
            .ok_or(ToolchainError::NoRustupHome)?;
        let toolchains = rustup_home.join("toolchains");
        let expected = toolchains.join(format!("{PINNED_TOOLCHAIN}-{}", host_triple()));
        if expected.is_dir() {
            return Self::from_sysroot(&expected);
        }
        // A host triple other than this build's guess (e.g. a musl host binary on a gnu
        // toolchain): accept the only pinned toolchain; `rustc -vV` then reports its host.
        let prefix = format!("{PINNED_TOOLCHAIN}-");
        let mut found = std::fs::read_dir(&toolchains)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(&prefix))
            });
        match (found.next(), found.next()) {
            (Some(only), None) => Self::from_sysroot(&only),
            _ => Err(ToolchainError::NotInstalled(expected)),
        }
    }

    /// Checks `sysroot` with `cc_dir` (given by the operator) as the C compiler's directory.
    ///
    /// `cc_dir` is the build's whole `PATH` besides the toolchain's `bin` (D40), so it must
    /// also provide whatever the compiler driver looks up there: gcc finds `ld` through `PATH`
    /// unless its own libexec directory has one. A missing linker fails the build with the
    /// linker's error; the `PATH` is never widened.
    pub fn from_parts(sysroot: &Path, cc_dir: &Path) -> Result<Self, ToolchainError> {
        let sysroot = canonical(sysroot)?;
        let cc_dir = canonical(cc_dir)?;
        let bin = sysroot.join("bin");
        for path in [&sysroot, &cc_dir] {
            if !plain(path) {
                return Err(ToolchainError::UnusablePath(path.clone()));
            }
        }
        let build_path = std::env::join_paths([&bin, &cc_dir])
            .map_err(|_| ToolchainError::UnusablePath(sysroot.clone()))?;
        let (cargo, rustc) = (bin.join("cargo"), bin.join("rustc"));
        let lib = sysroot.join("lib");
        let of_sysroot = |e: ToolchainError| e.of_sysroot(&sysroot);
        trusted_tree(&sysroot).map_err(of_sysroot)?;
        for path in [&cargo, &rustc] {
            trusted(path).map_err(of_sysroot)?;
        }
        for path in [&cc_dir, &cc_dir.join("cc")] {
            trusted(path)?;
        }

        let rustc_info = query(&rustc, "-vV")?;
        let release = rustc_info.lines().find_map(|l| l.strip_prefix("release: "));
        if release != Some(PINNED_TOOLCHAIN) {
            return Err(wrong_version(&rustc, &rustc_info));
        }
        let cargo_version = query(&cargo, "-V")?;
        if cargo_version.split_whitespace().nth(1) != Some(PINNED_TOOLCHAIN) {
            return Err(wrong_version(&cargo, &cargo_version));
        }
        let host = rustc_info
            .lines()
            .find_map(|l| l.strip_prefix("host: "))
            .ok_or_else(|| ToolchainError::Query {
                path: rustc.clone(),
                problem: "reports no host".to_owned(),
            })?;
        let wasm_lib = lib.join("rustlib").join(GUEST_TARGET).join("lib");
        let has_std = std::fs::read_dir(&wasm_lib).is_ok_and(|entries| {
            entries.flatten().any(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                name.starts_with("libstd-") && name.ends_with(".rlib")
            })
        });
        if !has_std {
            return Err(ToolchainError::MissingTarget(sysroot));
        }
        let wasm_linker = lib.join("rustlib").join(host).join("bin/wasm-component-ld");
        trusted(&wasm_linker).map_err(of_sysroot)?;
        Ok(Self {
            sysroot,
            cargo,
            rustc,
            cc_dir,
            wasm_linker,
            build_path,
        })
    }

    /// The canonical sysroot.
    pub fn sysroot(&self) -> &Path {
        &self.sysroot
    }

    /// The absolute `cargo` the build starts.
    pub fn cargo(&self) -> &Path {
        &self.cargo
    }

    /// The absolute `rustc` the build uses (`RUSTC`).
    pub fn rustc(&self) -> &Path {
        &self.rustc
    }

    /// The canonical directory of `cc`, the second and last `PATH` entry.
    pub fn cc_dir(&self) -> &Path {
        &self.cc_dir
    }

    /// The absolute `wasm-component-ld` of the sysroot.
    pub(crate) fn wasm_linker(&self) -> &Path {
        &self.wasm_linker
    }

    /// The build's whole `PATH`: the toolchain's `bin`, then the `cc` directory.
    pub(crate) fn build_path(&self) -> &OsString {
        &self.build_path
    }
}

/// The first directory of `dirs` holding an executable `cc`.
pub(crate) fn cc_dir_in<'a>(dirs: &[&'a Path]) -> Result<&'a Path, ToolchainError> {
    dirs.iter()
        .copied()
        .find(|d| {
            std::fs::metadata(d.join("cc")).is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
        })
        .ok_or(ToolchainError::NoCc)
}

/// The value in `cell`, else `resolve()`'s, kept in `cell` if it succeeded.
pub(crate) fn once<E>(
    cell: &OnceLock<Toolchain>,
    resolve: impl FnOnce() -> Result<Toolchain, E>,
) -> Result<Toolchain, E> {
    if let Some(tc) = cell.get() {
        return Ok(tc.clone());
    }
    let tc = resolve()?;
    Ok(cell.get_or_init(|| tc).clone())
}

/// The rustup host triple of this build of `arc-host` (the toolchain directory's suffix).
fn host_triple() -> String {
    let arch = std::env::consts::ARCH;
    match std::env::consts::OS {
        "macos" => format!("{arch}-apple-darwin"),
        "linux" if cfg!(target_env = "musl") => format!("{arch}-unknown-linux-musl"),
        "linux" => format!("{arch}-unknown-linux-gnu"),
        os => format!("{arch}-unknown-{os}"),
    }
}

/// Whether `path` is UTF-8 without `:`, `"`, `\` or control characters.
fn plain(path: &Path) -> bool {
    path.to_str().is_some_and(|s| {
        !s.chars()
            .any(|c| matches!(c, ':' | '"' | '\\') || c.is_control())
    })
}

fn wrong_version(path: &Path, output: &str) -> ToolchainError {
    ToolchainError::WrongVersion {
        path: path.to_owned(),
        found: crate::error::cap_name(output.lines().next().unwrap_or_default()),
    }
}

fn missing(path: &Path) -> impl FnOnce(std::io::Error) -> ToolchainError + use<> {
    let path = path.to_owned();
    move |e| ToolchainError::Missing {
        path,
        source: Arc::new(e),
    }
}

fn canonical(path: &Path) -> Result<PathBuf, ToolchainError> {
    path.canonicalize().map_err(missing(path))
}

/// Whether a file with owner `uid` and `mode` may be trusted by user `euid`: owned by `euid`
/// or root, and none of the `writable` mode bits set (`0o022`: group or world writable; the
/// container runtime check uses `0o002`, D60).
pub(crate) fn owner_mode_problem(
    uid: u32,
    mode: u32,
    euid: u32,
    writable: u32,
) -> Option<&'static str> {
    if uid != euid && uid != 0 {
        Some("owner")
    } else if mode & writable != 0 {
        Some("writable")
    } else {
        None
    }
}

/// Fails if `path` (followed if a symlink) is missing or not [`owner_mode_problem`]-free for
/// this process's effective user.
fn trusted(path: &Path) -> Result<(), ToolchainError> {
    trusted_as(path, rustix::process::geteuid().as_raw())
}

/// [`trusted`] for user `euid`.
pub(crate) fn trusted_as(path: &Path, euid: u32) -> Result<(), ToolchainError> {
    let meta = std::fs::metadata(path).map_err(missing(path))?;
    match owner_mode_problem(meta.uid(), meta.mode(), euid, 0o022) {
        None => Ok(()),
        Some("owner") => Err(ToolchainError::ForeignOwner(path.to_owned())),
        Some(_) => Err(ToolchainError::Writable {
            path: path.to_owned(),
            sysroot: None,
        }),
    }
}

/// [`trusted`] for `dir` and everything below it, which may hold no symlink (D55 a): a
/// symlink is refused, not followed, so the walk is bounded by the tree and cannot loop.
fn trusted_tree(dir: &Path) -> Result<(), ToolchainError> {
    trusted(dir)?;
    for entry in std::fs::read_dir(dir).map_err(missing(dir))? {
        let entry = entry.map_err(missing(dir))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(missing(&path))?;
        if kind.is_symlink() {
            return Err(ToolchainError::SymlinkInSysroot(path));
        }
        if kind.is_dir() {
            trusted_tree(&path)?;
        } else {
            trusted(&path)?;
        }
    }
    Ok(())
}

/// `program arg`'s output (stdout, then stderr), run from `/` with an empty environment in a
/// process group of its own, within [`QUERY_TIMEOUT`].
fn query(program: &Path, arg: &str) -> Result<String, ToolchainError> {
    let failed = |problem: String| ToolchainError::Query {
        path: program.to_owned(),
        problem,
    };
    let mut cmd = Command::new(program);
    cmd.arg(arg).env_clear().current_dir("/");
    let options = BuildOptions {
        timeout: QUERY_TIMEOUT,
        max_log_bytes: 64 << 10,
        ..BuildOptions::default()
    };
    let run = run_group(cmd, &options).map_err(|e| failed(e.to_string()))?;
    if !run.status.success() {
        return Err(failed(run.status.to_string()));
    }
    Ok(String::from_utf8_lossy(&run.log).into_owned())
}
