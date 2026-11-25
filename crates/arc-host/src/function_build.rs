//! `build_function`: one LLM-written source file → a `wasm32-wasip2` component (D30, D35).
//!
//! Compiling runs `cargo` and `rustc` on the **host**, outside the wasm sandbox (D28), so the
//! build path is hardened in four layers:
//!
//! 1. **Source gate** ([`SourceGate`], D30). A rejected file never reaches the filesystem or
//!    cargo.
//! 2. **Host-owned crate template** (D30). The template (`guests/template`), the guest SDK
//!    (`guests/arc-guest`) and `wit/` are embedded in this crate at compile time and written
//!    into a fresh build directory; the source becomes `src/generated.rs`. The template has a
//!    committed `Cargo.lock`, `build = false` and fixed dependencies, and cargo runs with
//!    `--offline --locked`, so the file cannot add crates, a build script or a proc macro.
//! 3. **Cargo isolation** (D35). Cargo reads configuration from its working directory upwards
//!    and from `$CARGO_HOME`. It runs from `/` ([`build_guest`](crate::build_guest)), and the
//!    build refuses to start if `/.cargo/config{,.toml}` exists. `CARGO_HOME` is a host-owned
//!    directory (`<work_dir>/cargo-home-v2`), recreated for every build (one without the
//!    host's ownership marker is refused, never deleted, D55 i), that holds only the
//!    template's locked `.crate` files and their index entries, copied from the user's cargo
//!    home **after the host checked each `.crate` against the `Cargo.lock` SHA-256** (cargo
//!    itself does not re-check cached `.crate` files). No `config.toml`, credentials, `git/`,
//!    `bin/` or extracted `registry/src` is ever copied, so no user or ancestor cargo config
//!    (`[env]`, `[source]`, `paths`, `build.*`, `[target.*]` linkers, `links` overrides)
//!    reaches the build. A host-written `guests/Cargo.toml` workspace stub stops cargo's
//!    workspace search for `arc-guest` inside the build directory, so no ancestor
//!    `Cargo.toml` is read either.
//! 4. **Resource limits** (D29, D35, D40). `RLIMIT_CPU` and `RLIMIT_FSIZE` per compiler
//!    process (and `RLIMIT_AS` on Linux), an RSS watchdog on the build's process group, the
//!    wall-clock timeout, a size cap on the `.wasm` (4 MiB, checked before it is read) and on the
//!    target directory (checked after the build).
//! 5. **Pinned toolchain** (D40). The config resolves and checks the pinned toolchain once
//!    ([`Toolchain`]); cargo is started by absolute path with `RUSTC` the same sysroot's
//!    `rustc`, the wasm linker the sysroot's `wasm-component-ld`, `PATH` exactly the
//!    toolchain's `bin` and the `cc` directory, and no `HOME` or rustup variable.
//! 6. **Target per source** (D40, `target_per_source`, default on). Each build gets a fresh
//!    `<target_dir>/fn-<sha256 of source>`, removed after the build; leftovers of an interrupted
//!    build are removed by the next one.
//!
//! The work and target directories must be owned by this user and not group or world
//! writable. Builds sharing a work directory are serialised by a lock on it, and builds sharing
//! a target directory by a lock on that, held until the `.wasm` has been read. Host paths are
//! remapped (`--remap-path-prefix <work_dir>=/build`) so they do not reach the module, and are
//! redacted from build logs.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Write as _;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use arc_embed::{OverCap, read_capped};
use sha2::{Digest as _, Sha256};

use crate::ComponentDigest;
use crate::container::ContainerBuild;
use crate::error::RegistryProblem;
use crate::guest_build::{cargo_command, finish, prepare, redaction_dirs, run_group_with};
use crate::source_gate::SourceGate;
use crate::toolchain::{Toolchain, ToolchainError};
use crate::{BuildOptions, HostError};

/// The build directory's files besides `src/generated.rs`, relative to it, embedded at compile
/// time (D30): the template, the guest SDK and the WIT contract.
pub(crate) const TEMPLATE_FILES: [(&str, &str); 6] = [
    (
        "guests/template/Cargo.toml",
        include_str!("../../../guests/template/Cargo.toml"),
    ),
    (
        "guests/template/Cargo.lock",
        include_str!("../../../guests/template/Cargo.lock"),
    ),
    (
        "guests/template/src/lib.rs",
        include_str!("../../../guests/template/src/lib.rs"),
    ),
    (
        "guests/arc-guest/Cargo.toml",
        include_str!("../../../guests/arc-guest/Cargo.toml"),
    ),
    (
        "guests/arc-guest/src/lib.rs",
        include_str!("../../../guests/arc-guest/src/lib.rs"),
    ),
    (
        "wit/arc-cache.wit",
        include_str!("../../../wit/arc-cache.wit"),
    ),
];

/// Host-written workspace root for `arc-guest` in the build directory. `arc-guest` is a path
/// dependency outside the template's workspace, so cargo searches upwards from it for a
/// workspace root; this stub ends that search inside the build directory (D35).
pub(crate) const ARC_GUEST_WORKSPACE: (&str, &str) = (
    "guests/Cargo.toml",
    "# Written by arc-host (D35): ends cargo's workspace search for arc-guest here.\n\
     [workspace]\nresolver = \"3\"\nmembers = [\"arc-guest\"]\nexclude = [\"template\"]\n",
);

/// Where the generated file goes, relative to the build directory.
pub(crate) const GENERATED_RS: &str = "guests/template/src/generated.rs";
/// The template's manifest, relative to the build directory.
pub(crate) const TEMPLATE_MANIFEST: &str = "guests/template/Cargo.toml";
/// The template's lockfile, relative to the build directory.
const TEMPLATE_LOCK: &str = TEMPLATE_FILES[1].1;
/// The template's package.
pub(crate) const TEMPLATE_PACKAGE: &str = "cache-fn";
/// Lock file serialising builds that share a target directory.
pub(crate) const TARGET_LOCK: &str = ".arc-function-build.lock";
/// Name prefix of the per-source target directories (`fn-<sha256 of source>`).
const PER_SOURCE_PREFIX: &str = "fn-";
/// The host-owned `CARGO_HOME` under the work directory (D55 i, J3): a name no arc-host before
/// the ownership marker used, so an old marker-less `<work_dir>/cargo-home` is left alone.
pub(crate) const CARGO_HOME_DIR: &str = "cargo-home-v2";
/// The ownership marker the host writes first into the [`CARGO_HOME_DIR`] it creates; only one
/// holding it as a regular file of this user is ever emptied (D55 i, J1).
pub(crate) const CARGO_HOME_MARKER: &str = ".arc-host-cargo-home";
/// How often a build waiting for the work or target lock checks its cancel flag (B3).
const LOCK_POLL: Duration = Duration::from_millis(20);
/// How many fresh temp names [`write_at`] tries before giving up on `EEXIST`.
const TEMP_ATTEMPTS: u32 = 64;
/// The counter in the component temp names (`.<name>.<pid>.<n>.tmp`).
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Directory name cargo gives the crates.io sparse index under `registry/{cache,index}`. It is
/// a stable hash of the index URL; if a future cargo changed it, the offline build would fail
/// with "no matching package", never build something else.
pub(crate) const CRATES_IO_DIR: &str = "index.crates.io-1949cf8c6b5b557f";
const CRATES_IO_SOURCE: &str = "registry+https://github.com/rust-lang/crates.io-index";
/// Largest `.crate` copied from the registry source (D55): crates.io's upload limit is 10 MiB;
/// the template's largest is 320 KiB (`wit-component`).
pub(crate) const MAX_CRATE_BYTES: u64 = 16 << 20;
/// Largest sparse-index entry copied from the registry source (D55); the template's largest is
/// 647 KiB (`syn`, one JSON line per published version).
pub(crate) const MAX_INDEX_ENTRY_BYTES: u64 = 16 << 20;
/// The sparse index's `config.json`, written by the host (cargo needs it even offline).
const CRATES_IO_CONFIG: &str =
    "{\n  \"dl\": \"https://static.crates.io/crates\",\n  \"api\": \"https://crates.io\"\n}\n";

/// Where and how [`build_function_with_config`] builds (D29, D35).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FunctionBuildConfig {
    /// Host-owned work directory: the lock file, the per-build `CARGO_HOME` and the fresh build
    /// directories. Created `0700` if missing; must be owned by this user and not group or
    /// world writable.
    pub work_dir: PathBuf,
    /// Cargo's target (and build) directory, checked like `work_dir`, or with
    /// [`Self::target_per_source`] the root of the per-source ones. It may be shared between
    /// configs: builds using it are serialised by a lock in it.
    pub target_dir: PathBuf,
    /// Give every build a fresh target directory `<target_dir>/fn-<sha256 of source>` (checked
    /// like `target_dir`), removed after the build on every path; `fn-*` leftovers of an
    /// interrupted build are removed by the next build (D40). So no build sees another
    /// source's outputs (build-script binaries, proc macros, rlibs), at the price of a cold
    /// build every time. Off: `target_dir` itself is shared and stays warm.
    pub target_per_source: bool,
    /// The cargo home the template's `.crate` files and index entries are **copied** from
    /// (after checking each `.crate` against `Cargo.lock`). Nothing else is read from it.
    pub registry_source: PathBuf,
    /// Timeout, log, CPU and memory limits of the cargo run.
    pub build: BuildOptions,
    /// Maximum size of the built `.wasm`, checked before it is read, so before anything
    /// compiles it (default 4 MiB, D29/D55 e: 30x the GSM8K entry; stored components and guest
    /// fixtures keep `HostConfig::max_component_bytes`, 16 MiB).
    pub max_wasm_bytes: u64,
    /// Maximum total size of `target_dir` after a build (default 2 GiB). Past it the build
    /// fails and the target directory is emptied.
    pub max_target_bytes: u64,
    /// The directory cargo runs from and whose `.cargo/` must not hold a config (`/`).
    pub(crate) cargo_config_root: PathBuf,
    /// The pinned toolchain, resolved when the config was created (D40).
    pub(crate) toolchain: Result<Toolchain, ToolchainError>,
    /// Set: every build compiles in this container environment instead of the host cargo
    /// (D60); the toolchain, work and target directories and registry are then unused.
    pub(crate) container: Option<ContainerBuild>,
    /// Stops every build with this config once cancelled (D60 d, M5/02b B2, B3).
    pub(crate) cancel: BuildCancel,
}

/// A cancel flag for builds (D60 d, M5/02b B2, B3). Clones share it. Once [`Self::cancel`] ran,
/// a build with a config holding it ([`FunctionBuildConfig::with_cancel`]) stops waiting for
/// the work or target lock, kills its cargo process group or its container (by job identity)
/// within one poll, and returns [`HostError::BuildCancelled`]; one not yet started is refused.
/// A [`Self::child`] is cancelled with its parent (and on its own), never the other way.
#[derive(Debug, Clone, Default)]
pub struct BuildCancel(Arc<CancelNode>);

#[derive(Debug, Default)]
struct CancelNode {
    flag: Arc<AtomicBool>,
    children: std::sync::Mutex<Vec<std::sync::Weak<CancelNode>>>,
}

impl BuildCancel {
    /// Cancels every build holding this flag or a child of it; it cannot be reset.
    pub fn cancel(&self) {
        self.0.flag.store(true, Ordering::Relaxed);
        let children = std::mem::take(&mut *lock_unpoisoned(&self.0.children));
        for child in children.iter().filter_map(std::sync::Weak::upgrade) {
            Self(child).cancel();
        }
    }

    /// Whether this flag (or an ancestor) was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.0.flag.load(Ordering::Relaxed)
    }

    /// A new flag cancelled when this one is (already cancelled if this one is), and on its
    /// own without touching this one: one build's flag under its caller's (M5/02b, Codex M5).
    #[must_use]
    pub fn child(&self) -> Self {
        let child = Self::default();
        let mut children = lock_unpoisoned(&self.0.children);
        children.retain(|c| c.strong_count() > 0);
        children.push(Arc::downgrade(&child.0));
        drop(children);
        // After registering, so a concurrent `cancel` is never missed.
        if self.is_cancelled() {
            child.cancel();
        }
        child
    }

    /// The flag the runners poll (set by [`Self::cancel`] on this node or an ancestor).
    pub(crate) fn flag(&self) -> &Arc<AtomicBool> {
        &self.0.flag
    }
}

fn lock_unpoisoned<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl FunctionBuildConfig {
    /// The limits of [`Self::new`] for a build in the container (D60), without resolving a
    /// host toolchain (M5/02 A9): [`Self::toolchain`] is [`ToolchainError::NotUsed`]. Give it
    /// the checked environment with [`Self::with_container`]; until then a build is refused.
    pub fn for_container(cache_dir: &Path) -> Self {
        Self::with_resolved(cache_dir, Err(ToolchainError::NotUsed))
    }

    /// This config building in `container` (D60).
    #[must_use]
    pub fn with_container(mut self, container: ContainerBuild) -> Self {
        self.container = Some(container);
        self
    }

    /// The container environment the builds run in, if any (D60).
    pub fn container(&self) -> Option<&ContainerBuild> {
        self.container.as_ref()
    }

    /// This config with its builds stopped by `cancel` (D60 d, M5/02b B2): give each build
    /// that a dropped future must stop its own flag.
    #[must_use]
    pub fn with_cancel(mut self, cancel: BuildCancel) -> Self {
        self.cancel = cancel;
        self
    }

    /// Whether this config's builds are cancelled (they are refused before they start).
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// This config for one build that its caller can cancel on its own (a dropped future):
    /// its flag is a [`BuildCancel::child`] of this config's, so cancelling this config still
    /// stops it (M5/02b B2, Codex M5). Returns the config and the build's flag.
    #[must_use]
    pub fn for_one_build(&self) -> (Self, BuildCancel) {
        let cancel = self.cancel.child();
        (self.clone().with_cancel(cancel.clone()), cancel)
    }

    /// The default for `cache_dir`: work directory `<cache_dir>/.build`, target root
    /// `<cache_dir>/.build/target` with a target per source, registry copied from
    /// `$CARGO_HOME` (else `$HOME/.cargo`), timeout 300 s, `RLIMIT_CPU` 240 s,
    /// `RLIMIT_FSIZE` 512 MiB and (Linux) `RLIMIT_AS` 8 GiB per compiler process, RSS watchdog
    /// 4 GiB polled every 200 ms (D40), and the pinned toolchain from [`Toolchain::resolve`]
    /// (resolved from the process environment once per process). A failed resolution is kept
    /// and returned by every build with this config as [`HostError::Toolchain`].
    pub fn new(cache_dir: &Path) -> Self {
        Self::with_resolved(cache_dir, Toolchain::resolve())
    }

    /// [`Self::new`] with a toolchain the operator gives ([`Toolchain::from_sysroot`],
    /// [`Toolchain::from_parts`]); the environment is not consulted for it.
    pub fn with_toolchain(cache_dir: &Path, toolchain: Toolchain) -> Self {
        Self::with_resolved(cache_dir, Ok(toolchain))
    }

    /// The pinned toolchain the builds run, or why it was refused.
    pub fn toolchain(&self) -> Result<&Toolchain, &ToolchainError> {
        self.toolchain.as_ref()
    }

    fn with_resolved(cache_dir: &Path, toolchain: Result<Toolchain, ToolchainError>) -> Self {
        let work_dir = cache_dir.join(".build");
        let registry_source = std::env::var_os("CARGO_HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cargo")))
            .unwrap_or_default();
        Self {
            target_dir: work_dir.join("target"),
            target_per_source: true,
            work_dir,
            registry_source,
            build: BuildOptions {
                timeout: Duration::from_secs(300),
                cpu_seconds: Some(240),
                memory_bytes: Some(8 << 30),
                file_size_bytes: Some(512 << 20),
                max_rss_bytes: Some(4 << 30),
                rss_poll_interval: Duration::from_millis(200),
                ..BuildOptions::default()
            },
            max_wasm_bytes: 4 << 20,
            max_target_bytes: 2 << 30,
            cargo_config_root: PathBuf::from("/"),
            toolchain,
            container: None,
            cancel: BuildCancel::default(),
        }
    }
}

/// One cargo run requested by [`build_function_with`].
#[derive(Debug)]
pub(crate) struct BuildJob<'a> {
    /// The template manifest inside the fresh build directory.
    pub(crate) manifest: &'a Path,
    /// The package to build (`cache-fn`).
    pub(crate) package: &'a str,
    /// Cargo's target directory (checked, locked; per source or shared).
    pub(crate) target_dir: &'a Path,
    /// The pinned toolchain.
    pub(crate) toolchain: &'a Toolchain,
    /// The host-owned `CARGO_HOME` prepared for this build.
    pub(crate) cargo_home: &'a Path,
    /// The work directory (remapped in the module, redacted in logs).
    pub(crate) work_dir: &'a Path,
    /// The cache directory (redacted in logs).
    pub(crate) cache_dir: &'a Path,
    /// Timeout, log and resource limits.
    pub(crate) options: &'a BuildOptions,
    /// Set: the build stops (its process group killed) and returns `BuildCancelled`.
    pub(crate) cancel: &'a AtomicBool,
}

/// Runs the compiler for [`build_function_with`]. [`CargoBuilder`] is the real one; tests
/// inject counting or inspecting builders. Crate-private: nothing outside the crate can
/// replace the isolated cargo run.
pub(crate) trait Builder {
    /// Builds `job` and returns the path of the `.wasm` component.
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError>;
}

/// The real [`Builder`]: a locked, offline cargo run from `/` (as
/// [`build_guest`](crate::build_guest)) with [`function_command`]'s fixed environment, host
/// paths remapped and redacted, and the job's resource limits.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CargoBuilder;

impl Builder for CargoBuilder {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let (manifest, target_dir) = prepare(job.manifest, job.package, job.target_dir)?;
        let mut remap = OsString::from("--remap-path-prefix=");
        remap.push(job.work_dir);
        remap.push("=/build");
        let cmd = function_command(
            &manifest,
            job.package,
            &target_dir,
            job.toolchain,
            job.cargo_home,
            &remap,
        );
        // The exact values cargo gets, after the last canonicalisation (D55 f).
        check_command(&cmd)?;
        let mut redact = redaction_dirs(&manifest, &target_dir, |_| None);
        redact.extend(function_redactions(
            job.work_dir,
            job.cache_dir,
            job.toolchain.sysroot(),
        ));
        let run = run_group_with(cmd, job.options, Some(job.cancel))?;
        finish(&run, job.package, &target_dir, redact, job.options)
    }
}

/// Refuses, before `cmd` is spawned, an ASCII control character (U+0000 to U+001F, U+007F) in
/// any value it hands cargo: the program, every argument and every environment value, read
/// back from the built command, so nothing added to it later escapes the check. U+001F would
/// split `CARGO_ENCODED_RUSTFLAGS` into extra compiler arguments (D55 f, PR #98 review L4).
/// The first offending value is named, environment first (in key order), then the program and
/// the arguments. `PATH` needs no `:` check here: it is built by `join_paths`, which refuses an
/// entry holding `:` (and `Toolchain` refuses such paths before that).
pub(crate) fn check_command(cmd: &std::process::Command) -> Result<(), HostError> {
    let bad = |v: &OsStr| v.as_encoded_bytes().iter().any(u8::is_ascii_control);
    let refuse = |which| Err(HostError::UnsafeBuildPath { which });
    let mut envs: Vec<(&OsStr, &OsStr)> =
        cmd.get_envs().filter_map(|(k, v)| Some((k, v?))).collect();
    envs.sort_unstable();
    for (key, value) in envs {
        if bad(key) || bad(value) {
            return refuse(env_role(key));
        }
    }
    if bad(cmd.get_program()) {
        return refuse("cargo");
    }
    let mut flag: Option<&OsStr> = None;
    for arg in cmd.get_args() {
        if bad(arg) {
            return refuse(match flag.and_then(OsStr::to_str) {
                Some("--manifest-path") => "manifest",
                Some("--config") => "cargo --config value (wasm linker)",
                _ => "argument",
            });
        }
        flag = Some(arg);
    }
    Ok(())
}

/// What the cargo environment variable `key` holds, for [`check_command`]'s error.
fn env_role(key: &OsStr) -> &'static str {
    match key.to_str() {
        Some("CARGO_ENCODED_RUSTFLAGS") => "work directory",
        Some("CARGO_TARGET_DIR" | "CARGO_BUILD_BUILD_DIR") => "target directory",
        Some("CARGO_HOME") => "CARGO_HOME",
        Some("RUSTC") => "rustc",
        Some("PATH") => "PATH",
        _ => "environment",
    }
}

/// The cargo command of a function build (D35, D40): `toolchain`'s absolute `cargo`, `RUSTC`
/// its `rustc`, its `wasm-component-ld` as the wasm linker, and an environment holding only
/// `PATH` (the toolchain's `bin`, then the `cc` directory), the host-owned `CARGO_HOME`,
/// `rustflags` and the overrides shared with `build_guest`. No `HOME`, no rustup variable.
pub(crate) fn function_command(
    manifest: &Path,
    package: &str,
    target_dir: &Path,
    toolchain: &Toolchain,
    cargo_home: &Path,
    rustflags: &OsStr,
) -> std::process::Command {
    // `Toolchain` refuses sysroots whose path would need TOML escaping.
    let linker = format!("\"{}\"", toolchain.wasm_linker().display());
    let mut cmd = cargo_command(
        toolchain.cargo().as_os_str(),
        manifest,
        package,
        target_dir,
        &linker,
    );
    cmd.env("PATH", toolchain.build_path())
        .env("CARGO_HOME", cargo_home)
        .env("RUSTC", toolchain.rustc())
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags);
    cmd
}

/// Directories a function build hides in its logs besides the target and source directories:
/// the work and cache directories (D35) and the toolchain sysroot, which sits under the
/// operator's home (D40).
pub(crate) fn function_redactions(
    work_dir: &Path,
    cache_dir: &Path,
    sysroot: &Path,
) -> Vec<(PathBuf, &'static str)> {
    vec![
        (work_dir.to_owned(), "<work>"),
        (cache_dir.to_owned(), "<cache>"),
        (sysroot.to_owned(), "<toolchain>"),
    ]
}

/// Gates, builds and stores one generated cache function (D30, D35) with the default
/// [`FunctionBuildConfig::new`]`(cache_dir)`. Returns `<cache_dir>/<sha256 of source>.wasm`.
///
/// Synchronous and possibly long (queueing on the work-directory lock plus a cargo run): call
/// it from async code with `spawn_blocking`.
pub fn build_function(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
) -> Result<PathBuf, HostError> {
    build_function_with_config(
        source,
        gate,
        cache_dir,
        &FunctionBuildConfig::new(cache_dir),
    )
}

/// [`build_function`] with an explicit configuration: [`build_component`], then
/// [`publish_component`] (which never replaces an existing entry, D60 d). Guest builds are not
/// always byte-reproducible, so building a source whose component is already in `cache_dir`
/// fails with [`HostError::ComponentConflict`] when the new bytes differ (after the compile);
/// use [`build_component`] and publish only what you accepted.
pub fn build_function_with_config(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
    config: &FunctionBuildConfig,
) -> Result<PathBuf, HostError> {
    let built = build_component(source, gate, cache_dir, config)?;
    publish_component(cache_dir, source, &built.bytes)?;
    Ok(built.path)
}

/// The file name [`build_component`] gives `source`'s component in the cache directory (D35):
/// `<64 lower-case hex digits of sha256(source)>.wasm`. A hash of the source, not of the
/// compiled bytes ([`ComponentDigest`]).
pub fn component_file_name(source: &str) -> String {
    format!("{}.wasm", hex::encode(Sha256::digest(source)))
}

/// Whether `name` is a [`component_file_name`]: exactly 64 lower-case hex digits and `.wasm`.
pub fn is_component_file_name(name: &str) -> bool {
    name.strip_suffix(".wasm")
        .is_some_and(|h| is_lower_hex_digest(h.as_bytes()))
}

/// Exactly 64 lower-case hex digits: a SHA-256 as [`hex::encode`] writes it.
fn is_lower_hex_digest(hex: &[u8]) -> bool {
    hex.len() == 64 && hex.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A component [`build_component`] built (D45 e, D60 d): where [`publish_component`] would
/// write it, the SHA-256 of its bytes, and those bytes, so a caller compiles what was digested
/// instead of re-reading a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltComponent {
    /// `<cache_dir>/<sha256 of source>.wasm` (D35): its name in the cache directory once
    /// published. [`build_component`] does not write it (D60 d).
    pub path: PathBuf,
    /// The SHA-256 of [`Self::bytes`].
    pub digest: ComponentDigest,
    /// The component bytes read from cargo's output under the target lock (or the container's
    /// reply), held in memory only.
    pub bytes: Vec<u8>,
}

/// Gates and builds one generated cache function (D30, D35, D60), returning its bytes, digest
/// and future path. Nothing is written into `cache_dir` (D60 d, M5/02b A2): publishing is a
/// separate step, [`publish_component`], that the caller takes once it accepted the component.
/// `config`'s [`BuildCancel`] stops it ([`HostError::BuildCancelled`]).
pub fn build_component(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
    config: &FunctionBuildConfig,
) -> Result<BuiltComponent, HostError> {
    build_component_with(source, gate, cache_dir, config, &CargoBuilder)
}

/// [`build_component_with`] then [`publish_component`], returning the path (tests).
#[cfg(test)]
pub(crate) fn build_function_with(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
    config: &FunctionBuildConfig,
    builder: &dyn Builder,
) -> Result<PathBuf, HostError> {
    let built = build_component_with(source, gate, cache_dir, config, builder)?;
    publish_component(cache_dir, source, &built.bytes)?;
    Ok(built.path)
}

/// [`build_component`] with an injected builder (tests).
///
/// Steps: (1) the source gate; a rejection returns [`HostError::SourceRejected`] before
/// anything is written. (2) Refuse if the build is cancelled, `/.cargo/config{,.toml}` exists
/// or the toolchain was refused. (3) Check the cache directory (created `0700` if missing;
/// refused if a symlink, not a directory, not owned by this user or group/world writable,
/// D45 e), the work and target directories; lock the work directory (waiting while not
/// cancelled) and recreate its `cargo-home` from checksum-verified `.crate` files. (4) Write
/// the template and `src/generated.rs` into a fresh temporary directory inside the work
/// directory. (5) Lock the target directory (likewise); with `target_per_source`, remove
/// `fn-*` leftovers and create this source's. Run `builder`; check the target directory's
/// size, open the `.wasm` once and read it through that handle up to `max_wasm_bytes` (and
/// remove the per-source directory, on every path). (6) Digest those bytes. Nothing goes into
/// the cache directory (D60 d).
pub(crate) fn build_component_with(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
    config: &FunctionBuildConfig,
    builder: &dyn Builder,
) -> Result<BuiltComponent, HostError> {
    gate.check(source).map_err(HostError::SourceRejected)?;
    if config.cancel.is_cancelled() {
        return Err(HostError::BuildCancelled);
    }
    if let Some(container) = &config.container {
        // D60: only the compiler moves; the cache directory is checked before the run.
        open_private_dir(cache_dir)?;
        let bytes = container.build(source, gate.max_source_bytes(), config)?;
        return Ok(built(cache_dir, source, bytes));
    }
    if let Some(found) = ambient_cargo_config(&config.cargo_config_root) {
        return Err(HostError::AmbientCargoConfig(found));
    }
    let toolchain = config.toolchain.as_ref().map_err(Clone::clone)?;
    let cancel = config.cancel.flag();
    let digest = hex::encode(Sha256::digest(source));
    let (_, cache_canonical) = open_private_dir(cache_dir)?;
    let work_dir = private_dir(&config.work_dir)?;
    let _work_lock = lock(&work_dir.join(".lock"), cancel)?;

    let cargo_home = work_dir.join(CARGO_HOME_DIR);
    prepare_cargo_home(&config.registry_source, &cargo_home)?;
    let build_dir = tempfile::Builder::new()
        .prefix("src-")
        .tempdir_in(&work_dir)
        .map_err(io_at(&work_dir))?;
    write_build_dir(build_dir.path(), source)?;

    let target_root = private_dir(&config.target_dir)?;
    let bytes = {
        let _target_lock = lock(&target_root.join(TARGET_LOCK), cancel)?;
        let per_source = if config.target_per_source {
            remove_leftovers(&target_root)?;
            let own = target_root.join(format!("{PER_SOURCE_PREFIX}{digest}"));
            Some(create_per_source(own)?)
        } else {
            None
        };
        let target_dir = per_source.as_ref().map_or(&target_root, |d| &d.0);
        let built = builder.build(&BuildJob {
            manifest: &build_dir.path().join(TEMPLATE_MANIFEST),
            package: TEMPLATE_PACKAGE,
            target_dir,
            toolchain,
            cargo_home: &cargo_home,
            work_dir: &work_dir,
            cache_dir: &cache_canonical,
            options: &config.build,
            cancel,
        });
        let wasm = match built {
            Ok(wasm) => wasm,
            Err(e) => {
                // A failed build still empties an oversize shared target (D55); the builder's
                // error wins over the size refusal and over an error of the check itself.
                if per_source.is_none() {
                    let _ = check_target_size(target_dir, config.max_target_bytes);
                }
                return Err(e);
            }
        };
        check_target_size(target_dir, config.max_target_bytes)?;
        let bytes = read_wasm(&wasm, config.max_wasm_bytes)?;
        if let Some(dir) = per_source {
            dir.remove()?;
        }
        bytes
    };
    Ok(built(cache_dir, source, bytes))
}

/// `bytes` as `source`'s [`BuiltComponent`] in `cache_dir`, with their digest.
fn built(cache_dir: &Path, source: &str, bytes: Vec<u8>) -> BuiltComponent {
    BuiltComponent {
        path: cache_dir.join(component_file_name(source)),
        digest: ComponentDigest(Sha256::digest(&bytes).into()),
        bytes,
    }
}

/// What [`publish_component`] found under the component's name (D60 d).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Published {
    /// Nothing was there; the component is now.
    Created,
    /// A regular file with exactly these bytes was already there; it was left untouched.
    Existing,
}

/// Publishes `source`'s component `bytes` as `<cache_dir>/<sha256 of source>.wasm` (D35),
/// `0600`, through a checked handle on `cache_dir` (created `0700` if missing; refused like at
/// [`build_component`]), and **never replaces** an entry under that name (D60 d, M5/02b A1): a
/// regular file with identical bytes is [`Published::Existing`] and left untouched; a file
/// with other bytes, or any other entry (symlink, directory, FIFO), is
/// [`HostError::ComponentConflict`] and left untouched. The bytes go to a temp file beside it
/// first and are hard-linked under the name, so the name never shows partial bytes. The same
/// whichever builder (host or container) produced the bytes.
pub fn publish_component(
    cache_dir: &Path,
    source: &str,
    bytes: &[u8],
) -> Result<Published, HostError> {
    let (handle, _) = open_private_dir(cache_dir)?;
    let name = component_file_name(source);
    write_at(&handle, cache_dir, &name, bytes, &NEXT_TEMP)
}

/// What is under `source`'s component name in `cache_dir`, if anything (D60 d, M5/02b A3):
/// `<cache_dir>/<sha256 of source>.wasm` opened without following a symlink or blocking on a
/// FIFO and read through that handle, at most `max` bytes, with its digest. Missing: `None`.
/// A symlink, a non-regular entry or one over `max` is [`HostError::ComponentConflict`].
/// **The bytes are not tied to `source`**: anyone who can write the directory can put any
/// component under that name. Trust them only if they hold a digest you recorded when you
/// published them yourself (as arc-build's reuse does).
pub fn existing_component(
    cache_dir: &Path,
    source: &str,
    max: u64,
) -> Result<Option<BuiltComponent>, HostError> {
    let (handle, _) = open_private_dir(cache_dir)?;
    let name = component_file_name(source);
    let path = cache_dir.join(&name);
    let bytes = match read_entry(&handle, &name, max).map_err(io_at(&path))? {
        Entry::Missing => return Ok(None),
        Entry::File(bytes) => bytes,
        Entry::NotRegular => return Err(conflict(path, NOT_REGULAR)),
        Entry::TooLarge => return Err(conflict(path, "is over the component size cap")),
    };
    Ok(Some(built(cache_dir, source, bytes)))
}

/// The problem of a non-regular entry under a component's name.
const NOT_REGULAR: &str = "is not a regular file (a symlink, directory or other entry)";

fn conflict(path: PathBuf, problem: &'static str) -> HostError {
    HostError::ComponentConflict { path, problem }
}

/// An entry of the cache directory under a component's name, as [`read_entry`] found it.
enum Entry {
    Missing,
    File(Vec<u8>),
    NotRegular,
    TooLarge,
}

/// Reads `<dir>/<name>` through `dir`, never following a symlink or blocking on a FIFO: a
/// regular file's bytes (at most `max`, on the handle's metadata and by a bounded read).
fn read_entry(dir: &OwnedFd, name: &str, max: u64) -> std::io::Result<Entry> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::openat(dir, name, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(Errno::NOENT) => return Ok(Entry::Missing),
        // A symlink: `ELOOP` (some BSD file systems say `EMLINK`); a Unix socket: `ENXIO`
        // (Linux) or `EOPNOTSUPP` (macOS) (M5/02b A1, Codex M8).
        Err(Errno::LOOP | Errno::MLINK | Errno::NXIO | Errno::OPNOTSUPP) => {
            return Ok(Entry::NotRegular);
        }
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Ok(Entry::NotRegular);
    }
    Ok(match read_capped(file, max, Some(meta.len()))? {
        Ok(bytes) => Entry::File(bytes),
        Err(OverCap { .. }) => Entry::TooLarge,
    })
}

/// Opens cargo's `.wasm` once, without following a symlink or blocking on a FIFO, and reads it
/// through that handle: not a regular file is `MissingArtifact`; refused over `max` bytes (on
/// the handle's metadata, then by a bounded read).
fn read_wasm(wasm: &Path, max: u64) -> Result<Vec<u8>, HostError> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::open(wasm, flags, Mode::empty()).map_err(|e| io_at(wasm)(e.into()))?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(io_at(wasm))?;
    if !meta.is_file() {
        return Err(HostError::MissingArtifact(wasm.to_owned()));
    }
    read_capped(file, max, Some(meta.len()))
        .map_err(io_at(wasm))?
        .map_err(|OverCap { size }| HostError::BuildOutputTooLarge {
            what: "component",
            size,
            max,
        })
}

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> HostError + use<> {
    let path = path.to_owned();
    move |source| HostError::Io { path, source }
}

/// Opens `path` (created `0600`; never through a symlink and never blocking, so a FIFO there
/// cannot hold the build before it polls `cancel`; it must be a regular file) and takes an
/// exclusive `flock` on it, released when the file is dropped. While another holder has it,
/// the wait polls `cancel` every [`LOCK_POLL`] and ends with [`HostError::BuildCancelled`] once
/// it is set (D60 d, M5/02b B3, triage C6, Codex M3).
pub(crate) fn lock(path: &Path, cancel: &AtomicBool) -> Result<File, HostError> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    let not_regular = || HostError::UnsafeWorkDir {
        path: path.to_owned(),
        problem: "the lock file is not a regular file (a symlink, FIFO or other entry); \
                  remove it",
    };
    let flags =
        OFlags::WRONLY | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::open(path, flags, Mode::from_raw_mode(0o600)) {
        Ok(fd) => File::from(fd),
        // A symlink (`ELOOP`), or a FIFO without a reader (`ENXIO`).
        Err(Errno::LOOP | Errno::NXIO | Errno::MLINK) => return Err(not_regular()),
        Err(e) => return Err(io_at(path)(e.into())),
    };
    if !file.metadata().map_err(io_at(path))?.is_file() {
        return Err(not_regular());
    }
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(fs::TryLockError::WouldBlock) => {}
            Err(fs::TryLockError::Error(e)) => return Err(io_at(path)(e)),
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(HostError::BuildCancelled);
        }
        std::thread::sleep(LOCK_POLL);
    }
}

/// A per-source target directory, removed when dropped (every failure path) or by
/// [`RemoveOnDrop::remove`] (success, which reports the error).
struct RemoveOnDrop(PathBuf);

impl RemoveOnDrop {
    fn remove(self) -> Result<(), HostError> {
        let dir = std::mem::take(&mut std::mem::ManuallyDrop::new(self).0);
        fs::remove_dir_all(&dir).map_err(io_at(&dir))
    }
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Writes `bytes` under `<dir>/<name>` through the directory handle `dir` (`dir_path` names it
/// in errors) without ever replacing an entry there (D55 g, D60 d): a temp file
/// `.<name>.<pid>.<n>.tmp` is created exclusively beside it (never through a symlink; an
/// existing entry under that name is left alone and the next `n` from `next` tried, up to
/// [`TEMP_ATTEMPTS`]), set to exactly `0600` on the open descriptor whatever the umask, written,
/// then hard-linked as `name` (`linkat`, which fails rather than replace) and unlinked. If
/// `name` exists, it is compared, never changed: identical bytes in a regular file is
/// [`Published::Existing`], anything else [`HostError::ComponentConflict`]. The temp file is
/// removed on every path; an I/O error names the temp file, or `name` for the link.
pub(crate) fn write_at(
    dir: &OwnedFd,
    dir_path: &Path,
    name: &str,
    bytes: &[u8],
    next: &AtomicU64,
) -> Result<Published, HostError> {
    use rustix::fs::{AtFlags, Mode, OFlags};
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let private = Mode::from_raw_mode(0o600);
    let mut attempt = 1;
    let (file, tmp) = loop {
        let n = next.fetch_add(1, Ordering::Relaxed);
        let tmp = format!(".{name}.{}.{n}.tmp", std::process::id());
        match rustix::fs::openat(dir, tmp.as_str(), flags, private) {
            Ok(fd) => break (File::from(fd), tmp),
            Err(rustix::io::Errno::EXIST) if attempt < TEMP_ATTEMPTS => attempt += 1,
            Err(e) => return Err(io_at(&dir_path.join(&tmp))(e.into())),
        }
    };
    let written = rustix::fs::fchmod(&file, private)
        .map_err(std::io::Error::from)
        .and_then(|()| (&file).write_all(bytes))
        .map_err(io_at(&dir_path.join(&tmp)))
        .and_then(
            |()| match rustix::fs::linkat(dir, tmp.as_str(), dir, name, AtFlags::empty()) {
                Ok(()) => Ok(Published::Created),
                Err(rustix::io::Errno::EXIST) => compare_existing(dir, dir_path, name, bytes),
                Err(e) => Err(io_at(&dir_path.join(name))(e.into())),
            },
        );
    let _ = rustix::fs::unlinkat(dir, tmp.as_str(), AtFlags::empty());
    written
}

/// What is already under `name` in `dir` compared with `bytes` (D60 d): at most one byte more
/// than `bytes` is read; nothing is changed.
fn compare_existing(
    dir: &OwnedFd,
    dir_path: &Path,
    name: &str,
    bytes: &[u8],
) -> Result<Published, HostError> {
    let path = dir_path.join(name);
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    match read_entry(dir, name, len).map_err(io_at(&path))? {
        Entry::File(found) if found == bytes => Ok(Published::Existing),
        Entry::File(_) | Entry::TooLarge => Err(conflict(path, "holds a different component")),
        Entry::NotRegular => Err(conflict(path, NOT_REGULAR)),
        // Gone since the link failed: still never replaced by this call.
        Entry::Missing => Err(conflict(path, "changed while it was being published")),
    }
}

/// Creates this source's per-source target `own` exclusively (`0700`) and checks it like the
/// target root (D55 c): an existing entry under that name (a file, a symlink, or a directory
/// the leftover sweep kept, e.g. its uppercase spelling on a case-insensitive file system) is
/// never adopted or removed, but refused with [`HostError::UnsafeWorkDir`].
fn create_per_source(own: PathBuf) -> Result<RemoveOnDrop, HostError> {
    match fs::DirBuilder::new().mode(0o700).create(&own) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(HostError::UnsafeWorkDir {
                path: own,
                problem: "already exists and is left untouched; remove it or choose another path",
            });
        }
        Err(e) => return Err(io_at(&own)(e)),
    }
    let dir = RemoveOnDrop(own);
    private_dir(&dir.0)?;
    Ok(dir)
}

/// Whether `name` is exactly `fn-` and 64 lowercase hex digits: a per-source target directory.
fn is_per_source_name(name: &OsStr) -> bool {
    (name.as_encoded_bytes())
        .strip_prefix(PER_SOURCE_PREFIX.as_bytes())
        .is_some_and(is_lower_hex_digest)
}

/// Removes every real directory of `target_root` named like a per-source target
/// ([`is_per_source_name`]): what an interrupted build left behind. Anything else, files and
/// symlinks included, is left alone (D55).
fn remove_leftovers(target_root: &Path) -> Result<(), HostError> {
    for entry in fs::read_dir(target_root).map_err(io_at(target_root))? {
        let entry = entry.map_err(io_at(target_root))?;
        let path = entry.path();
        if is_per_source_name(&entry.file_name())
            && entry.file_type().map_err(io_at(&path))?.is_dir()
        {
            fs::remove_dir_all(&path).map_err(io_at(&path))?;
        }
    }
    Ok(())
}

/// Fails if `target_dir` holds more than `max` bytes, after emptying it (except its lock).
fn check_target_size(target_dir: &Path, max: u64) -> Result<(), HostError> {
    let mut size = 0_u64;
    let mut stack = vec![target_dir.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(io_at(&dir))? {
            let entry = entry.map_err(io_at(&dir))?;
            let meta = entry.metadata().map_err(io_at(&entry.path()))?;
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                size = size.saturating_add(meta.len());
            }
        }
    }
    if size <= max {
        return Ok(());
    }
    for entry in fs::read_dir(target_dir).map_err(io_at(target_dir))? {
        let entry = entry.map_err(io_at(target_dir))?;
        if entry.file_name() == TARGET_LOCK {
            continue;
        }
        let path = entry.path();
        let removed = if entry.file_type().map_err(io_at(&path))?.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        removed.map_err(io_at(&path))?;
    }
    Err(HostError::BuildOutputTooLarge {
        what: "target directory",
        size,
        max,
    })
}

/// The cargo config file in `<root>/.cargo` that cargo, running from `root`, would read.
pub(crate) fn ambient_cargo_config(root: &Path) -> Option<PathBuf> {
    ["config.toml", "config"]
        .into_iter()
        .map(|name| root.join(".cargo").join(name))
        .find(|p| p.symlink_metadata().is_ok())
}

/// [`open_private_dir`], returning only the canonical path.
fn private_dir(dir: &Path) -> Result<PathBuf, HostError> {
    open_private_dir(dir).map(|(_, canonical)| canonical)
}

/// Creates `dir` (`0700`, and missing parents `0700`) if missing, opens it without following a
/// symlink and checks on that handle that it is a directory owned by this user, not group or
/// world writable (D55). Returns the handle and the canonical path.
pub(crate) fn open_private_dir(dir: &Path) -> Result<(OwnedFd, PathBuf), HostError> {
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    // Without trailing separators: `lstat("link/")` would resolve the symlink.
    let dir: &Path = &dir.components().collect::<PathBuf>();
    if dir.symlink_metadata().is_err() {
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            (fs::DirBuilder::new().recursive(true).mode(0o700))
                .create(parent)
                .map_err(io_at(parent))?;
        }
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return Err(io_at(dir)(e));
            }
            _ => {}
        }
    }
    let unsafe_dir = |problem| HostError::UnsafeWorkDir {
        path: dir.to_owned(),
        problem,
    };
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW;
    let handle = match rustix::fs::open(
        dir,
        flags | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::LOOP | Errno::NOTDIR) => {
            return Err(unsafe_dir(
                "not a directory (or a symlink); remove it or choose another path",
            ));
        }
        Err(e) => return Err(io_at(dir)(e.into())),
    };
    let stat = rustix::fs::fstat(&handle).map_err(|e| io_at(dir)(e.into()))?;
    if stat.st_uid != rustix::process::geteuid().as_raw() {
        return Err(unsafe_dir("not owned by this user"));
    }
    if Mode::from_raw_mode(stat.st_mode).intersects(Mode::WGRP | Mode::WOTH) {
        return Err(unsafe_dir("group or world writable"));
    }
    Ok((handle, dir.canonicalize().map_err(io_at(dir))?))
}

/// One locked crates.io package of the template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LockedCrate {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) checksum: String,
}

/// The crates.io packages of the template's `Cargo.lock`. Any other non-path source fails.
pub(crate) fn locked_crates() -> Result<Vec<LockedCrate>, HostError> {
    let bad = |package: &str, problem| HostError::Registry {
        package: package.to_owned(),
        problem: RegistryProblem::Lockfile(problem),
    };
    let lock: toml::Table = TEMPLATE_LOCK
        .parse()
        .map_err(|_| bad("Cargo.lock", "does not parse"))?;
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| bad("Cargo.lock", "has no packages"))?;
    let mut crates = Vec::new();
    for package in packages {
        let field = |k: &str| package.get(k).and_then(toml::Value::as_str);
        let (Some(name), Some(version)) = (field("name"), field("version")) else {
            return Err(bad("Cargo.lock", "a package lacks a name or version"));
        };
        match (field("source"), field("checksum")) {
            (None, _) => {} // a path package of the template
            (Some(CRATES_IO_SOURCE), Some(checksum)) => crates.push(LockedCrate {
                name: name.to_owned(),
                version: version.to_owned(),
                checksum: checksum.to_owned(),
            }),
            _ => return Err(bad(&format!("{name}-{version}"), "not a crates.io package")),
        }
    }
    Ok(crates)
}

/// The sparse-index cache path of `name`, relative to the index directory.
pub(crate) fn index_entry(name: &str) -> PathBuf {
    let name = name.to_ascii_lowercase();
    let prefix = match name.len() {
        1 => "1".to_owned(),
        2 => "2".to_owned(),
        3 => format!("3/{}", &name[..1]),
        _ => format!("{}/{}", &name[..2], &name[2..4]),
    };
    Path::new(".cache").join(prefix).join(name)
}

/// Recreates `home` as a host-owned `CARGO_HOME` holding only the template's locked `.crate`
/// files (each checked against its `Cargo.lock` SHA-256 before it is written) and their index
/// entries, copied from `source`, plus a host-written index `config.json` (D35). An existing
/// `home` is removed first by [`remove_cargo_home`] (D55 i, J1).
fn prepare_cargo_home(source: &Path, home: &Path) -> Result<(), HostError> {
    match home.symlink_metadata() {
        Ok(meta) => remove_cargo_home(home, &meta)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_at(home)(e)),
    }
    // Exclusive: a `cargo-home` planted since the check above is not adopted.
    fs::DirBuilder::new()
        .mode(0o700)
        .create(home)
        .map_err(io_at(home))?;
    let marker = home.join(CARGO_HOME_MARKER);
    (File::options().write(true).create_new(true))
        .open(&marker)
        .map_err(io_at(&marker))?;
    let cache = home.join("registry/cache").join(CRATES_IO_DIR);
    let index = home.join("registry/index").join(CRATES_IO_DIR);
    for dir in [&cache, &index] {
        fs::create_dir_all(dir).map_err(io_at(dir))?;
    }
    let config = index.join("config.json");
    fs::write(&config, CRATES_IO_CONFIG).map_err(io_at(&config))?;
    let src_cache = source.join("registry/cache").join(CRATES_IO_DIR);
    let src_index = source.join("registry/index").join(CRATES_IO_DIR);
    for krate in locked_crates()? {
        let package = format!("{}-{}", krate.name, krate.version);
        let read = |path: &Path, what, max| {
            read_registry_file(path, what, max).map_err(|problem| HostError::Registry {
                package: package.clone(),
                problem,
            })
        };
        let file = format!("{package}.crate");
        let bytes = read(&src_cache.join(&file), ".crate", MAX_CRATE_BYTES)?;
        if hex::encode(Sha256::digest(&bytes)) != krate.checksum {
            return Err(HostError::Registry {
                package,
                problem: RegistryProblem::ChecksumMismatch,
            });
        }
        let dest = cache.join(&file);
        fs::write(&dest, &bytes).map_err(io_at(&dest))?;

        let entry = index_entry(&krate.name);
        let bytes = read(
            &src_index.join(&entry),
            "index entry",
            MAX_INDEX_ENTRY_BYTES,
        )?;
        let dest = index.join(&entry);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        fs::write(&dest, &bytes).map_err(io_at(&dest))?;
    }
    Ok(())
}

/// Removes the existing host `CARGO_HOME` `home` (`meta` its `lstat`), D55 i. Only a real
/// directory owned by this user, not group or world writable, holding [`CARGO_HOME_MARKER`] as
/// a regular file of this user (none of them a symlink) is removed: everything but the marker
/// first, then the marker, then the directory, so an interrupted removal leaves a marked home
/// (removed again next time). An unmarked one is removed only if empty (`rmdir`, which refuses
/// anything else): what a crash between its `mkdir` and the marker leaves. Anything else is
/// [`HostError::ForeignCargoHome`] and left untouched.
fn remove_cargo_home(home: &Path, meta: &fs::Metadata) -> Result<(), HostError> {
    use std::os::unix::fs::MetadataExt as _;
    let foreign = |problem| HostError::ForeignCargoHome {
        path: home.to_owned(),
        problem,
    };
    let euid = rustix::process::geteuid().as_raw();
    if !meta.is_dir() {
        return Err(foreign("is not a directory (or is a symlink)"));
    }
    if let Some(problem) = foreign_home_problem(meta.uid(), meta.mode(), euid) {
        return Err(foreign(problem));
    }
    let marker = home.join(CARGO_HOME_MARKER);
    let has_marker = (marker.symlink_metadata()).is_ok_and(|m| m.is_file() && m.uid() == euid);
    if !has_marker {
        return match fs::remove_dir(home) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                Err(foreign("has no arc-host marker (`.arc-host-cargo-home`)"))
            }
            Err(e) => Err(io_at(home)(e)),
        };
    }
    for entry in fs::read_dir(home).map_err(io_at(home))? {
        let entry = entry.map_err(io_at(home))?;
        if entry.file_name() == CARGO_HOME_MARKER {
            continue;
        }
        let path = entry.path();
        let removed = if entry.file_type().map_err(io_at(&path))?.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        removed.map_err(io_at(&path))?;
    }
    fs::remove_file(&marker).map_err(io_at(&marker))?;
    fs::remove_dir(home).map_err(io_at(home))
}

/// Why a `cargo-home` with owner `uid` and `mode` is not this user's (`euid`) to remove.
pub(crate) fn foreign_home_problem(uid: u32, mode: u32, euid: u32) -> Option<&'static str> {
    if uid != euid {
        Some("is not owned by this user")
    } else if mode & 0o022 != 0 {
        Some("is group or world writable")
    } else {
        None
    }
}

/// Reads one registry file (D55): only a regular file, a symlink to one followed (the source
/// is the operator's own cargo home); opened without blocking, so a FIFO is refused, not
/// waited on; at most `max` bytes, checked on the handle's metadata and by a bounded read.
fn read_registry_file(
    path: &Path,
    what: &'static str,
    max: u64,
) -> Result<Vec<u8>, RegistryProblem> {
    use rustix::fs::{Mode, OFlags};
    let missing = |source| RegistryProblem::Missing { what, source };
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, Mode::empty()).map_err(|e| missing(e.into()))?;
    let file = File::from(fd);
    let meta = file.metadata().map_err(missing)?;
    if !meta.is_file() {
        return Err(RegistryProblem::NotRegularFile { what });
    }
    read_capped(file, max, Some(meta.len()))
        .map_err(missing)?
        .map_err(|OverCap { size }| RegistryProblem::TooLarge { what, size, max })
}

/// Writes the embedded template files, the `arc-guest` workspace stub and `source` as
/// `src/generated.rs` into `dir`.
fn write_build_dir(dir: &Path, source: &str) -> Result<(), HostError> {
    let files = TEMPLATE_FILES
        .iter()
        .copied()
        .chain([ARC_GUEST_WORKSPACE, (GENERATED_RS, source)]);
    for (rel, contents) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        fs::write(&path, contents).map_err(io_at(&path))?;
    }
    Ok(())
}
