//! The pinned toolchain `build_function` runs (D40): resolved **once**, when its
//! [`FunctionBuildConfig`](crate::FunctionBuildConfig) is created, then called by absolute path
//! with a fixed `PATH` and no rustup variables, so nothing in the environment at build time can
//! redirect the build to another `cargo`, `rustc`, linker or toolchain.
//!
//! Resolution reads the operator's environment through a lookup (tests inject one) and nothing
//! else does: the sysroot is `<rustup home>/toolchains/<PINNED_TOOLCHAIN>-<host>`, where the
//! rustup home is `$RUSTUP_HOME`, else `$HOME/.rustup`; it never runs a `cargo`, `rustc` or
//! `rustup` found on `PATH`. The system C compiler's directory (build scripts and proc macros
//! of the locked dependencies are linked for the host by `cc`) is the first `PATH` entry that
//! holds a `cc`. An operator may instead give a sysroot ([`Toolchain::from_sysroot`]). Either
//! way the same checks run before any build: the toolchain's `bin`, the `cc` directory and the
//! wasm linker's directory, and the `cargo`, `rustc` and `wasm-component-ld` files, are not
//! group or world writable; `rustc` and `cargo` report the pinned version; the sysroot has the
//! `wasm32-wasip2` standard library.

use std::ffi::OsString;
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::guest_build::{GUEST_TARGET, PINNED_TOOLCHAIN};

/// How long one version query of the toolchain may take at config time.
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Why the pinned toolchain could not be resolved or was refused (D40). `build_function`
/// returns it as [`HostError::Toolchain`](crate::HostError::Toolchain) before anything is built.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum ToolchainError {
    /// The toolchain, one of its files or the system `cc` was not found, could not be run, or
    /// its path cannot be passed to cargo. Embeds a description with host paths.
    #[error("pinned toolchain {PINNED_TOOLCHAIN}: {0}")]
    NotFound(String),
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
    /// A toolchain directory or file, or the `cc` directory, is group or world writable.
    /// Embeds the path.
    #[error("{} is group or world writable", .0.display())]
    Writable(PathBuf),
}

/// A checked, pinned toolchain (D40). Build it with [`Toolchain::resolve`] or
/// [`Toolchain::from_sysroot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toolchain {
    sysroot: PathBuf,
    cargo: PathBuf,
    rustc: PathBuf,
    cc_dir: PathBuf,
    wasm_linker: PathBuf,
}

impl Toolchain {
    /// Resolves the pinned toolchain from the process environment (`RUSTUP_HOME`, `HOME`,
    /// `PATH` for `cc`) and checks it.
    pub fn resolve() -> Result<Self, ToolchainError> {
        Self::resolve_with(|k| std::env::var_os(k))
    }

    /// Checks the toolchain at `sysroot` (given by the operator) and takes `cc` from the
    /// process `PATH`.
    pub fn from_sysroot(sysroot: &Path) -> Result<Self, ToolchainError> {
        Self::from_sysroot_with(sysroot, |k| std::env::var_os(k))
    }

    /// [`Self::resolve`] reading the environment through `lookup`.
    pub(crate) fn resolve_with(
        lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, ToolchainError> {
        let var = |k: &str| lookup(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let rustup_home = var("RUSTUP_HOME")
            .or_else(|| var("HOME").map(|h| h.join(".rustup")))
            .ok_or_else(|| not_found("neither RUSTUP_HOME nor HOME is set; give a sysroot"))?;
        let sysroot = rustup_home
            .join("toolchains")
            .join(format!("{PINNED_TOOLCHAIN}-{}", host_triple()));
        if !sysroot.is_dir() {
            return Err(not_found(format!(
                "not installed at {} (rustup toolchain install {PINNED_TOOLCHAIN})",
                sysroot.display()
            )));
        }
        Self::from_sysroot_with(&sysroot, lookup)
    }

    /// [`Self::from_sysroot`] reading `PATH` through `lookup`.
    pub(crate) fn from_sysroot_with(
        sysroot: &Path,
        lookup: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, ToolchainError> {
        let path = lookup("PATH").unwrap_or_default();
        let cc_dir = std::env::split_paths(&path)
            .filter(|d| d.is_absolute())
            .find(|d| d.join("cc").is_file())
            .ok_or_else(|| not_found("no `cc` on PATH"))?;
        Self::from_parts(sysroot, &cc_dir)
    }

    /// Checks `sysroot` with `cc_dir` as the C compiler's directory.
    pub(crate) fn from_parts(sysroot: &Path, cc_dir: &Path) -> Result<Self, ToolchainError> {
        let sysroot = canonical(sysroot)?;
        if sysroot
            .to_str()
            .is_none_or(|s| s.chars().any(|c| c == '"' || c == '\\' || c.is_control()))
        {
            return Err(not_found(format!(
                "sysroot path {} is not plain UTF-8",
                sysroot.display()
            )));
        }
        let cc_dir = canonical(cc_dir)?;
        let bin = sysroot.join("bin");
        let (cargo, rustc) = (bin.join("cargo"), bin.join("rustc"));
        for path in [&bin, &cc_dir, &cargo, &rustc] {
            not_writable(path)?;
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
            .ok_or_else(|| not_found("rustc -vV reports no host"))?;
        let wasm_lib = sysroot.join("lib/rustlib").join(GUEST_TARGET).join("lib");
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
        let tools = sysroot.join("lib/rustlib").join(host).join("bin");
        let wasm_linker = tools.join("wasm-component-ld");
        not_writable(&tools)?;
        not_writable(&wasm_linker)?;
        Ok(Self {
            sysroot,
            cargo,
            rustc,
            cc_dir,
            wasm_linker,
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

    /// The canonical directory of the system `cc`, the second and last `PATH` entry.
    pub fn cc_dir(&self) -> &Path {
        &self.cc_dir
    }

    /// The absolute `wasm-component-ld` of the sysroot.
    pub(crate) fn wasm_linker(&self) -> &Path {
        &self.wasm_linker
    }

    /// The build's whole `PATH`: the toolchain's `bin`, then the `cc` directory.
    pub(crate) fn build_path(&self) -> OsString {
        let mut path = self.sysroot.join("bin").into_os_string();
        path.push(":");
        path.push(&self.cc_dir);
        path
    }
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

fn not_found(what: impl Into<String>) -> ToolchainError {
    ToolchainError::NotFound(what.into())
}

fn wrong_version(path: &Path, output: &str) -> ToolchainError {
    ToolchainError::WrongVersion {
        path: path.to_owned(),
        found: crate::error::cap_name(output.lines().next().unwrap_or_default()),
    }
}

fn canonical(path: &Path) -> Result<PathBuf, ToolchainError> {
    path.canonicalize()
        .map_err(|e| not_found(format!("{}: {e}", path.display())))
}

/// Fails if `path` is missing or group or world writable.
fn not_writable(path: &Path) -> Result<(), ToolchainError> {
    let meta =
        std::fs::metadata(path).map_err(|e| not_found(format!("{}: {e}", path.display())))?;
    if meta.mode() & 0o022 == 0 {
        Ok(())
    } else {
        Err(ToolchainError::Writable(path.to_owned()))
    }
}

/// `program arg`'s standard output, run from `/` with an empty environment, within
/// [`QUERY_TIMEOUT`].
fn query(program: &Path, arg: &str) -> Result<String, ToolchainError> {
    let failed = |e: &dyn std::fmt::Display| not_found(format!("{} {arg}: {e}", program.display()));
    let mut child = Command::new(program)
        .arg(arg)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| failed(&e))?;
    let deadline = Instant::now() + QUERY_TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(|e| failed(&e))? {
            Some(status) => break status,
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed(&"timed out"));
            }
        }
    };
    let mut out = String::new();
    if let Some(stdout) = child.stdout.as_mut() {
        stdout
            .take(64 * 1024)
            .read_to_string(&mut out)
            .map_err(|e| failed(&e))?;
    }
    if !status.success() {
        return Err(failed(&status));
    }
    Ok(out)
}
