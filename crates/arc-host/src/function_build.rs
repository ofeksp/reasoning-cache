//! `build_function`: one LLM-written source file → a `wasm32-wasip2` component (D30, D35).
//!
//! Compiling runs `cargo` and `rustc` on the **host**, outside the wasm sandbox (D28), so the
//! build path is hardened in three layers:
//!
//! 1. **Source gate** ([`SourceGate`], D30). A rejected file never reaches the filesystem or
//!    a [`Builder`].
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
//!    reaches the build.
//!
//! The work directory (default `<cache_dir>/.build`) must be owned by this user and not group
//! or world writable; builds that share it are serialised with a file lock.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};

use crate::guest_build::build_guest_with;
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

/// Where the generated file goes, relative to the build directory.
pub(crate) const GENERATED_RS: &str = "guests/template/src/generated.rs";
/// The template's manifest, relative to the build directory.
pub(crate) const TEMPLATE_MANIFEST: &str = "guests/template/Cargo.toml";
/// The template's lockfile, relative to the build directory.
const TEMPLATE_LOCK: &str = TEMPLATE_FILES[1].1;
/// The template's package.
pub(crate) const TEMPLATE_PACKAGE: &str = "cache-fn";

/// Directory name cargo gives the crates.io sparse index under `registry/{cache,index}`. It is
/// a stable hash of the index URL; if a future cargo changed it, the offline build would fail
/// with "no matching package", never build something else.
pub(crate) const CRATES_IO_DIR: &str = "index.crates.io-1949cf8c6b5b557f";
const CRATES_IO_SOURCE: &str = "registry+https://github.com/rust-lang/crates.io-index";
/// The sparse index's `config.json`, written by the host (cargo needs it even offline).
const CRATES_IO_CONFIG: &str =
    "{\n  \"dl\": \"https://static.crates.io/crates\",\n  \"api\": \"https://crates.io\"\n}\n";

/// Where and how [`build_function_with`] builds (D35).
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FunctionBuildConfig {
    /// Host-owned work directory: the lock file, the per-build `CARGO_HOME` and the fresh build
    /// directories. Created `0700` if missing; must be owned by this user and not group or
    /// world writable.
    pub work_dir: PathBuf,
    /// Cargo's target (and build) directory. Outputs only; shared between builds.
    pub target_dir: PathBuf,
    /// The cargo home the template's `.crate` files and index entries are **copied** from
    /// (after checking each `.crate` against `Cargo.lock`). Nothing else is read from it.
    pub registry_source: PathBuf,
    /// Timeout and log limits of the cargo run.
    pub build: BuildOptions,
}

impl FunctionBuildConfig {
    /// The default for `cache_dir`: work directory `<cache_dir>/.build`, target directory
    /// `<cache_dir>/.build/target`, registry copied from `$CARGO_HOME` (else `$HOME/.cargo`).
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
            build: BuildOptions::default(),
        }
    }
}

/// One cargo run requested by [`build_function_with`].
#[derive(Debug)]
#[non_exhaustive]
pub struct BuildJob<'a> {
    /// The template manifest inside the fresh build directory.
    pub manifest: &'a Path,
    /// The package to build (`cache-fn`).
    pub package: &'a str,
    /// Cargo's target directory.
    pub target_dir: &'a Path,
    /// The host-owned `CARGO_HOME` prepared for this build.
    pub cargo_home: &'a Path,
    /// Timeout and log limits.
    pub options: &'a BuildOptions,
}

/// Runs the compiler for [`build_function_with`]. [`CargoBuilder`] is the real one; tests
/// inject counting or inspecting builders.
pub trait Builder {
    /// Builds `job` and returns the path of the `.wasm` component.
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError>;
}

/// The real [`Builder`]: [`build_guest`](crate::build_guest)'s locked, offline, scrubbed cargo
/// run from `/`, with `CARGO_HOME` set to the job's host-owned home.
#[derive(Debug, Clone, Copy, Default)]
pub struct CargoBuilder;

impl Builder for CargoBuilder {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let home: OsString = job.cargo_home.as_os_str().to_owned();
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
        )
    }
}

/// Gates, builds and stores one generated cache function (D30, D35) with the default
/// [`FunctionBuildConfig::new`]`(cache_dir)` and [`CargoBuilder`]. Returns
/// `<cache_dir>/<sha256 of source>.wasm`.
pub fn build_function(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
) -> Result<PathBuf, HostError> {
    build_function_with(
        source,
        gate,
        cache_dir,
        &FunctionBuildConfig::new(cache_dir),
        &CargoBuilder,
    )
}

/// [`build_function`] with an explicit configuration and builder.
///
/// Steps: (1) the source gate; a rejection returns [`HostError::SourceRejected`] before
/// anything is written. (2) Refuse if `/.cargo/config{,.toml}` exists. (3) Lock the work
/// directory and recreate its `cargo-home` from checksum-verified `.crate` files. (4) Write the
/// template and `src/generated.rs` into a fresh temporary directory inside the work directory.
/// (5) Run `builder`. (6) Copy the `.wasm` to `<cache_dir>/<sha256 of source>.wasm`.
pub fn build_function_with(
    source: &str,
    gate: &SourceGate,
    cache_dir: &Path,
    config: &FunctionBuildConfig,
    builder: &dyn Builder,
) -> Result<PathBuf, HostError> {
    gate.check(source).map_err(HostError::SourceRejected)?;
    if let Some(found) = ambient_cargo_config(Path::new("/")) {
        return Err(HostError::AmbientCargoConfig(found));
    }
    let work_dir = private_dir(&config.work_dir)?;
    let lock_path = work_dir.join(".lock");
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io_at(&lock_path))?;
    lock.lock().map_err(io_at(&lock_path))?;

    let cargo_home = work_dir.join("cargo-home");
    prepare_cargo_home(&config.registry_source, &cargo_home)?;
    let build_dir = tempfile::Builder::new()
        .prefix("src-")
        .tempdir_in(&work_dir)
        .map_err(io_at(&work_dir))?;
    write_build_dir(build_dir.path(), source)?;

    let wasm = builder.build(&BuildJob {
        manifest: &build_dir.path().join(TEMPLATE_MANIFEST),
        package: TEMPLATE_PACKAGE,
        target_dir: &config.target_dir,
        cargo_home: &cargo_home,
        options: &config.build,
    })?;
    let bytes = fs::read(&wasm).map_err(io_at(&wasm))?;

    fs::create_dir_all(cache_dir).map_err(io_at(cache_dir))?;
    let dest = cache_dir.join(format!("{}.wasm", hex::encode(Sha256::digest(source))));
    let mut tmp = tempfile::NamedTempFile::new_in(cache_dir).map_err(io_at(cache_dir))?;
    tmp.write_all(&bytes).map_err(io_at(tmp.path()))?;
    tmp.persist(&dest).map_err(|e| HostError::Io {
        path: dest.clone(),
        source: e.error,
    })?;
    drop(build_dir);
    drop(lock);
    Ok(dest)
}

fn io_at(path: &Path) -> impl FnOnce(std::io::Error) -> HostError + use<> {
    let path = path.to_owned();
    move |source| HostError::Io { path, source }
}

/// The cargo config file in `<root>/.cargo` that cargo, running from `root`, would read.
pub(crate) fn ambient_cargo_config(root: &Path) -> Option<PathBuf> {
    ["config.toml", "config"]
        .into_iter()
        .map(|name| root.join(".cargo").join(name))
        .find(|p| p.symlink_metadata().is_ok())
}

/// Creates `dir` (`0700`) if missing and checks that it is a real directory owned by this
/// user, not group or world writable. Returns its canonical path.
fn private_dir(dir: &Path) -> Result<PathBuf, HostError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(io_at(dir))?;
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
        problem,
    };
    let lock: toml::Table = TEMPLATE_LOCK.parse().map_err(|_| {
        bad(
            "Cargo.lock",
            "the embedded template lockfile does not parse",
        )
    })?;
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| {
            bad(
                "Cargo.lock",
                "the embedded template lockfile has no packages",
            )
        })?;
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
        let missing = || HostError::Registry {
            package: package.clone(),
            problem: "not in the registry cache; run `cargo fetch --manifest-path \
                      guests/template/Cargo.toml --locked`",
        };
        let file = format!("{package}.crate");
        let bytes = fs::read(src_cache.join(&file)).map_err(|_| missing())?;
        if hex::encode(Sha256::digest(&bytes)) != krate.checksum {
            return Err(HostError::Registry {
                package,
                problem: "the cached .crate does not match the Cargo.lock checksum",
            });
        }
        let dest = cache.join(&file);
        fs::write(&dest, &bytes).map_err(io_at(&dest))?;

        let entry = index_entry(&krate.name);
        let bytes = fs::read(src_index.join(&entry)).map_err(|_| missing())?;
        let dest = index.join(&entry);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        fs::write(&dest, &bytes).map_err(io_at(&dest))?;
    }
    Ok(())
}

/// Writes the embedded template files and `source` as `src/generated.rs` into `dir`.
fn write_build_dir(dir: &Path, source: &str) -> Result<(), HostError> {
    let files = TEMPLATE_FILES
        .iter()
        .copied()
        .chain(std::iter::once((GENERATED_RS, source)));
    for (rel, contents) in files {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io_at(parent))?;
        }
        fs::write(&path, contents).map_err(io_at(&path))?;
    }
    Ok(())
}
