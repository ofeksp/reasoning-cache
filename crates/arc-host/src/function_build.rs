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
//!    directory (`<work_dir>/cargo-home`), recreated for every build, that holds only the
//!    template's locked `.crate` files and their index entries, copied from the user's cargo
//!    home **after the host checked each `.crate` against the `Cargo.lock` SHA-256** (cargo
//!    itself does not re-check cached `.crate` files). No `config.toml`, credentials, `git/`,
//!    `bin/` or extracted `registry/src` is ever copied, so no user or ancestor cargo config
//!    (`[env]`, `[source]`, `paths`, `build.*`, `[target.*]` linkers, `links` overrides)
//!    reaches the build. A host-written `guests/Cargo.toml` workspace stub stops cargo's
//!    workspace search for `arc-guest` inside the build directory, so no ancestor
//!    `Cargo.toml` is read either.
//! 4. **Resource limits** (D29, D35). `RLIMIT_CPU` per compiler process (and `RLIMIT_AS` on
//!    Linux), the wall-clock timeout, a size cap on the `.wasm` (checked before it is read)
//!    and on the target directory (checked after the build).
//!
//! The work and target directories must be owned by this user and not group or world
//! writable. Builds sharing a work directory are serialised by a lock on it, and builds sharing
//! a target directory by a lock on that, held until the `.wasm` has been read. Host paths are
//! remapped (`--remap-path-prefix <work_dir>=/build`) so they do not reach the module, and are
//! redacted from build logs.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use crate::error::RegistryProblem;
use crate::guest_build::{CargoExtras, build_guest_with};
use crate::source_gate::SourceGate;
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

/// Directory name cargo gives the crates.io sparse index under `registry/{cache,index}`. It is
/// a stable hash of the index URL; if a future cargo changed it, the offline build would fail
/// with "no matching package", never build something else.
pub(crate) const CRATES_IO_DIR: &str = "index.crates.io-1949cf8c6b5b557f";
const CRATES_IO_SOURCE: &str = "registry+https://github.com/rust-lang/crates.io-index";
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
    /// Cargo's target (and build) directory, checked like `work_dir`. It may be shared between
    /// configs: builds using it are serialised by a lock in it.
    pub target_dir: PathBuf,
    /// The cargo home the template's `.crate` files and index entries are **copied** from
    /// (after checking each `.crate` against `Cargo.lock`). Nothing else is read from it.
    pub registry_source: PathBuf,
    /// Timeout, log, CPU and memory limits of the cargo run.
    pub build: BuildOptions,
    /// Maximum size of the built `.wasm`, checked before it is read (default 16 MiB, as
    /// `HostConfig::max_component_bytes`).
    pub max_wasm_bytes: u64,
    /// Maximum total size of `target_dir` after a build (default 2 GiB). Past it the build
    /// fails and the target directory is emptied.
    pub max_target_bytes: u64,
    /// The directory cargo runs from and whose `.cargo/` must not hold a config (`/`).
    pub(crate) cargo_config_root: PathBuf,
}

impl FunctionBuildConfig {
    /// The default for `cache_dir`: work directory `<cache_dir>/.build`, target directory
    /// `<cache_dir>/.build/target`, registry copied from `$CARGO_HOME` (else `$HOME/.cargo`),
    /// timeout 300 s, `RLIMIT_CPU` 240 s and (Linux) `RLIMIT_AS` 8 GiB per compiler process.
    pub fn new(cache_dir: &Path) -> Self {
        let work_dir = cache_dir.join(".build");
        let registry_source = std::env::var_os("CARGO_HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cargo")))
            .unwrap_or_default();
        Self {
            target_dir: work_dir.join("target"),
            work_dir,
            registry_source,
            build: BuildOptions {
                timeout: Duration::from_secs(300),
                cpu_seconds: Some(240),
                memory_bytes: Some(8 << 30),
                ..BuildOptions::default()
            },
            max_wasm_bytes: 16 << 20,
            max_target_bytes: 2 << 30,
            cargo_config_root: PathBuf::from("/"),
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
    /// Cargo's target directory (checked, locked).
    pub(crate) target_dir: &'a Path,
    /// The host-owned `CARGO_HOME` prepared for this build.
    pub(crate) cargo_home: &'a Path,
    /// The work directory (remapped in the module, redacted in logs).
    pub(crate) work_dir: &'a Path,
    /// The cache directory (redacted in logs).
    pub(crate) cache_dir: &'a Path,
    /// Timeout, log and resource limits.
    pub(crate) options: &'a BuildOptions,
}

/// Runs the compiler for [`build_function_with`]. [`CargoBuilder`] is the real one; tests
/// inject counting or inspecting builders. Crate-private: nothing outside the crate can
/// replace the isolated cargo run.
pub(crate) trait Builder {
    /// Builds `job` and returns the path of the `.wasm` component.
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError>;
}

/// The real [`Builder`]: [`build_guest`](crate::build_guest)'s locked, offline, scrubbed cargo
/// run from `/`, with `CARGO_HOME` set to the job's host-owned home, host paths remapped and
/// redacted, and the job's resource limits.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CargoBuilder;

impl Builder for CargoBuilder {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let home: OsString = job.cargo_home.as_os_str().to_owned();
        let mut remap = OsString::from("--remap-path-prefix=");
        remap.push(job.work_dir);
        remap.push("=/build");
        let extras = CargoExtras {
            rustflags: Some(remap),
            redact: function_redactions(job.work_dir, job.cache_dir),
        };
        build_guest_with(
            job.manifest,
            job.package,
            job.target_dir,
            job.options,
            |k| {
                if k == "CARGO_HOME" {
                    Some(home.clone())
                } else {
                    std::env::var_os(k)
                }
            },
            &extras,
        )
    }
}

/// Directories a function build hides in its logs, besides `build_guest`'s own (D35).
pub(crate) fn function_redactions(
    work_dir: &Path,
    cache_dir: &Path,
) -> Vec<(PathBuf, &'static str)> {
    vec![
        (work_dir.to_owned(), "<work>"),
        (cache_dir.to_owned(), "<cache>"),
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

/// [`build_function`] with an explicit configuration.
pub fn build_function_with_config(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
    config: &FunctionBuildConfig,
) -> Result<PathBuf, HostError> {
    build_function_with(source, gate, cache_dir, config, &CargoBuilder)
}

/// [`build_function_with_config`] with an injected builder (tests).
///
/// Steps: (1) the source gate; a rejection returns [`HostError::SourceRejected`] before
/// anything is written. (2) Refuse if `/.cargo/config{,.toml}` exists. (3) Check the cache,
/// work and target directories; lock the work directory and recreate its `cargo-home` from
/// checksum-verified `.crate` files. (4) Write the template and `src/generated.rs` into a fresh
/// temporary directory inside the work directory. (5) Lock the target directory and run
/// `builder`; check the target directory's and the `.wasm`'s size, then read the `.wasm`.
/// (6) Write it to `<cache_dir>/<sha256 of source>.wasm`.
pub(crate) fn build_function_with(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
    config: &FunctionBuildConfig,
    builder: &dyn Builder,
) -> Result<PathBuf, HostError> {
    gate.check(source).map_err(HostError::SourceRejected)?;
    if let Some(found) = ambient_cargo_config(&config.cargo_config_root) {
        return Err(HostError::AmbientCargoConfig(found));
    }
    fs::create_dir_all(cache_dir).map_err(io_at(cache_dir))?;
    let cache_canonical = cache_dir.canonicalize().map_err(io_at(cache_dir))?;
    let work_dir = private_dir(&config.work_dir)?;
    let _work_lock = lock(&work_dir.join(".lock"))?;

    let cargo_home = work_dir.join("cargo-home");
    prepare_cargo_home(&config.registry_source, &cargo_home)?;
    let build_dir = tempfile::Builder::new()
        .prefix("src-")
        .tempdir_in(&work_dir)
        .map_err(io_at(&work_dir))?;
    write_build_dir(build_dir.path(), source)?;

    let target_dir = private_dir(&config.target_dir)?;
    let bytes = {
        let _target_lock = lock(&target_dir.join(TARGET_LOCK))?;
        let wasm = builder.build(&BuildJob {
            manifest: &build_dir.path().join(TEMPLATE_MANIFEST),
            package: TEMPLATE_PACKAGE,
            target_dir: &target_dir,
            cargo_home: &cargo_home,
            work_dir: &work_dir,
            cache_dir: &cache_canonical,
            options: &config.build,
        })?;
        check_target_size(&target_dir, config.max_target_bytes)?;
        let size = fs::metadata(&wasm).map_err(io_at(&wasm))?.len();
        if size > config.max_wasm_bytes {
            return Err(HostError::BuildOutputTooLarge {
                what: "component",
                size,
                max: config.max_wasm_bytes,
            });
        }
        fs::read(&wasm).map_err(io_at(&wasm))?
    };

    let dest = cache_dir.join(format!("{}.wasm", hex::encode(Sha256::digest(source))));
    let mut tmp = tempfile::NamedTempFile::new_in(cache_dir).map_err(io_at(cache_dir))?;
    tmp.write_all(&bytes).map_err(io_at(tmp.path()))?;
    tmp.persist(&dest).map_err(|e| HostError::Io {
        path: dest.clone(),
        source: e.error,
    })?;
    Ok(dest)
}

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> HostError + use<> {
    let path = path.to_owned();
    move |source| HostError::Io { path, source }
}

/// Opens `path` and takes an exclusive `flock` on it, released when the file is dropped.
fn lock(path: &Path) -> Result<File, HostError> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .map_err(io_at(path))?;
    file.lock().map_err(io_at(path))?;
    Ok(file)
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

/// Creates `dir` (`0700`; missing parents get default permissions) if missing and checks that
/// it is a real directory owned by this user, not group or world writable. Returns its
/// canonical path.
fn private_dir(dir: &Path) -> Result<PathBuf, HostError> {
    if dir.symlink_metadata().is_err() {
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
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
    let meta = dir.symlink_metadata().map_err(io_at(dir))?;
    if !meta.is_dir() {
        return Err(unsafe_dir("not a directory (or a symlink)"));
    }
    if meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(unsafe_dir("not owned by this user"));
    }
    if meta.mode() & 0o022 != 0 {
        return Err(unsafe_dir("group or world writable"));
    }
    dir.canonicalize().map_err(io_at(dir))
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
/// entries, copied from `source`, plus a host-written index `config.json` (D35).
fn prepare_cargo_home(source: &Path, home: &Path) -> Result<(), HostError> {
    if home.symlink_metadata().is_ok() {
        fs::remove_dir_all(home).map_err(io_at(home))?;
    }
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
        let missing = |what| {
            let package = package.clone();
            move |source| HostError::Registry {
                package,
                problem: RegistryProblem::Missing { what, source },
            }
        };
        let file = format!("{package}.crate");
        let bytes = fs::read(src_cache.join(&file)).map_err(missing(".crate"))?;
        if hex::encode(Sha256::digest(&bytes)) != krate.checksum {
            return Err(HostError::Registry {
                package,
                problem: RegistryProblem::ChecksumMismatch,
            });
        }
        let dest = cache.join(&file);
        fs::write(&dest, &bytes).map_err(io_at(&dest))?;

        let entry = index_entry(&krate.name);
        let bytes = fs::read(src_index.join(&entry)).map_err(missing("index entry"))?;
        let dest = index.join(&entry);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        fs::write(&dest, &bytes).map_err(io_at(&dest))?;
    }
    Ok(())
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
