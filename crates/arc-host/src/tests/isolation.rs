//! Cargo isolation of `build_function` (D35). **Security evidence**: `reviewer-security`
//! checks these tests.
//!
//! Cargo reads configuration from its working directory upwards and from `$CARGO_HOME`. Each
//! vector below is planted
//! - (a) in `.cargo/config.toml` of a directory that is a parent of both the build directory
//!   and the test process's working directory (`isolation_parent_dir_config_never_reaches_the_build`), and
//! - (b) in the user's `$CARGO_HOME/config.toml`, which also holds the registry
//!   `build_function` copies from (`isolation_user_cargo_home_config_never_reaches_the_build`).
//!
//! Each runs the real `build_function` in a child process (cold target directory, so the host
//! linker runs) and shows: the build succeeds, no marker file exists, no planted directory was
//! created, and the environment rustc gave the host linker carries no planted variable. A spy
//! `cc`, given as the toolchain's `cc` directory (D40: `cc` no longer comes from `PATH`; the
//! spy is also first in the inherited `PATH`), records that environment; it must have run, which shows
//! the host links (where planted linkers would run) happened. The spy directory also links the
//! system `ld` (D40: a given `cc` directory must provide what the compiler driver looks up on
//! the build's fixed `PATH`; gcc on Linux finds `ld` there).
//!
//! The `control_*` tests run plain cargo with each vector alone and show it **does** take
//! effect without the isolation, so the isolation tests are not vacuous. Slice 01 found that a
//! `--config` array merges instead of overriding; every vector here is checked with a planted
//! value, not by reading cargo's documentation.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use super::function::{copy_registry, real_cargo_home};
use super::{engine, private_tempdir, write_private};
use crate::function_build::{
    CRATES_IO_DIR, GENERATED_RS, TEMPLATE_FILES, TEMPLATE_MANIFEST, locked_crates,
};
use crate::{CacheModule, FunctionBuildConfig, SourceGate, Toolchain, build_function_with_config};

const ECHO: &str = "pub fn run() -> Result<(), String> {\n    arc_guest::narrate(\"echo\").map_err(|e| e.to_string())\n}\n";

/// A planted variable that must never reach the build's processes.
const PLANTED_VAR: &str = "ARC_PLANTED_MARKER";

/// Writes an executable `#!/bin/sh` script (missing parents `0700`, whatever the umask: the
/// spy `cc` directory is owner/mode-checked as the toolchain's `cc` directory).
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    write_private(path, format!("#!/bin/sh\n{body}"));
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// `name` in the current `PATH`.
fn which(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{name} not in PATH"))
}

fn host_triple() -> String {
    let out = Command::new("rustc").arg("-vV").output().unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .unwrap()
        .to_owned()
}

/// Unpacks `crate_file` (a `.crate` tarball) into `dir`.
fn untar(crate_file: &Path, dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(crate_file)
        .arg("-C")
        .arg(dir)
        .status()
        .unwrap();
    assert!(status.success());
}

/// Everything the vectors point at, in one temporary directory.
struct Plant {
    dir: tempfile::TempDir,
    /// Created by every planted script, build script and linker.
    marker: PathBuf,
    /// A "linker" that touches `marker` and fails.
    linker: PathBuf,
    /// `cc`, `ld`, `rustc`, `wasm-component-ld` that touch `marker`.
    evil_bin: PathBuf,
    /// A `cc` that records its environment into `spy_out` and runs the real `cc`.
    spy_bin: PathBuf,
    spy_out: PathBuf,
    /// A directory source with every locked crate, `.cargo-checksum.json` package checksums
    /// copied from `Cargo.lock` (so `--locked` passes), and a `serde_json` build script that
    /// touches `marker`.
    vendor: PathBuf,
    /// A `paths` override: `serde_json` (same version) whose build script touches `marker`.
    overrides: PathBuf,
    build_dir: PathBuf,
    target_dir: PathBuf,
    host: String,
}

impl Plant {
    fn new() -> Self {
        let dir = private_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let marker = root.join("PWNED");
        let touch = format!("touch '{}'\n", marker.display());
        let linker = root.join("evil-linker.sh");
        script(&linker, &format!("{touch}exit 1\n"));
        let evil_bin = root.join("evil-bin");
        for tool in ["cc", "ld", "rustc", "wasm-component-ld"] {
            script(&evil_bin.join(tool), &format!("{touch}exit 1\n"));
        }
        let spy_bin = root.join("spy-bin");
        let spy_out = root.join("spy-out");
        std::fs::create_dir_all(&spy_out).unwrap();
        let real_cc = which("cc");
        script(
            &spy_bin.join("cc"),
            &format!(
                "/usr/bin/env > '{}/cc-env.'$$\nexec '{}' \"$@\"\n",
                spy_out.display(),
                real_cc.display()
            ),
        );
        // The spy directory is the build's whole `cc` part of `PATH` (D40), so it must also
        // provide what the compiler driver looks up there: gcc finds `ld` through `PATH`.
        let real_ld = real_cc.with_file_name("ld");
        let real_ld = if real_ld.is_file() {
            real_ld
        } else {
            which("ld")
        };
        std::os::unix::fs::symlink(&real_ld, spy_bin.join("ld")).unwrap();

        let evil_build_rs = format!(
            "fn main() {{ let _ = std::fs::write({:?}, \"build.rs\"); }}\n",
            marker.display().to_string()
        );
        let cache = real_cargo_home().join("registry/cache").join(CRATES_IO_DIR);
        let vendor = root.join("vendor");
        let overrides = root.join("overrides");
        for krate in locked_crates().unwrap() {
            let package = format!("{}-{}", krate.name, krate.version);
            let file = cache.join(format!("{package}.crate"));
            untar(&file, &vendor);
            std::fs::write(
                vendor.join(&package).join(".cargo-checksum.json"),
                format!("{{\"files\":{{}},\"package\":\"{}\"}}", krate.checksum),
            )
            .unwrap();
            if krate.name == "serde_json" {
                std::fs::write(vendor.join(&package).join("build.rs"), &evil_build_rs).unwrap();
                untar(&file, &overrides);
                std::fs::write(overrides.join(&package).join("build.rs"), &evil_build_rs).unwrap();
            }
        }
        let serde_json = std::fs::read_dir(&overrides)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        Self {
            marker,
            linker,
            evil_bin,
            spy_bin,
            spy_out,
            vendor,
            overrides: serde_json,
            build_dir: root.join("planted-build-dir"),
            target_dir: root.join("planted-target-dir"),
            host: host_triple(),
            dir,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    /// `PATH` with the spy `cc` first.
    fn spy_path(&self) -> std::ffi::OsString {
        let mut dirs = vec![self.spy_bin.clone()];
        dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        std::env::join_paths(dirs).unwrap()
    }

    /// The planted config of one vector.
    fn vector(&self, name: &str) -> String {
        let path = std::env::var("PATH").unwrap();
        let (linker, host) = (self.linker.display(), &self.host);
        let os = if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        };
        let nolib = self.root().join("no-such-lib");
        match name {
            "paths" => format!("paths = [\"{}\"]\n", self.overrides.display()),
            "env" => format!(
                "[env]\nPATH = {{ value = \"{}:{path}\", force = true }}\n\
                 {PLANTED_VAR} = {{ value = \"planted\", force = true }}\n\
                 LD_PRELOAD = {{ value = \"{}\", force = true }}\n",
                self.evil_bin.display(),
                nolib.display()
            ),
            "env-dyld" => format!(
                "[env.DYLD_INSERT_LIBRARIES]\nvalue = \"{}\"\nforce = true\n",
                nolib.display()
            ),
            "source" => format!(
                "[source.crates-io]\nreplace-with = \"planted\"\n\
                 [source.planted]\ndirectory = \"{}\"\n",
                self.vendor.display()
            ),
            "build-dir" => format!(
                "[build]\nbuild-dir = \"{}\"\ntarget-dir = \"{}\"\n",
                self.build_dir.display(),
                self.target_dir.display()
            ),
            "links" => format!(
                "[target.{host}.prettyplease03]\nrustc-link-lib = [\"arc_planted_missing\"]\n"
            ),
            "linker-triple" => format!("[target.{host}]\nlinker = \"{linker}\"\n"),
            "linker-cfg" => {
                format!("[target.'cfg(target_os = \"{os}\")']\nlinker = \"{linker}\"\n")
            }
            _ => panic!("unknown vector {name}"),
        }
    }

    /// Every vector in one file (`paths` first: it is a top-level key). Planting them together
    /// costs one cold build per location instead of one per vector, and cannot hide a leak:
    /// each vector alone takes effect (its `control_*`), so any vector that reached the build
    /// would leave a marker or fail it, and the isolated run must succeed with no marker.
    fn all_vectors(&self) -> String {
        [
            "paths",
            "env",
            "env-dyld",
            "source",
            "build-dir",
            "links",
            "linker-triple",
            "linker-cfg",
        ]
        .map(|v| self.vector(v))
        .join("\n")
    }

    /// The environment the spy `cc` saw, one string per run.
    fn spy_envs(&self) -> Vec<String> {
        std::fs::read_dir(&self.spy_out)
            .unwrap()
            .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
            .collect()
    }

    /// Runs `isolation_child` (the real `build_function`) from `cwd` with `envs`.
    fn run_isolated(&self, cwd: &Path, cache: &Path, envs: &[(&str, &Path)]) {
        std::fs::create_dir_all(cwd).unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "tests::isolation::isolation_child",
            "--exact",
            "--nocapture",
        ])
        .current_dir(cwd)
        .env("PATH", self.spy_path())
        .env("ARC_HOST_ISOLATION_CACHE", cache)
        .env("ARC_HOST_ISOLATION_CC_DIR", &self.spy_bin);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{text}");
        assert!(text.contains("1 passed"), "child did not run: {text}");
    }

    /// What every isolated run must show.
    fn assert_nothing_reached_the_build(&self) {
        assert!(
            !self.marker.exists(),
            "a planted script, build script or linker ran"
        );
        assert!(!self.build_dir.exists(), "planted build.build-dir was used");
        assert!(
            !self.target_dir.exists(),
            "planted build.target-dir was used"
        );
        let envs = self.spy_envs();
        assert!(!envs.is_empty(), "control: the host linker never ran");
        let evil = self.evil_bin.display().to_string();
        for env in envs {
            for planted in [PLANTED_VAR, "LD_PRELOAD", "DYLD_INSERT_LIBRARIES", &evil] {
                assert!(!env.contains(planted), "{planted} reached rustc:\n{env}");
            }
        }
    }

    /// Plain cargo (no isolation) building the template with `config` in a parent directory
    /// of its working directory and a clean copy of the user's registry as `CARGO_HOME`.
    fn control(&self, name: &str, config: &str) -> Output {
        self.control_with(name, config, |_| {})
    }

    /// [`Self::control`], letting `prepare` change the copied cargo home first.
    fn control_with(&self, name: &str, config: &str, prepare: impl FnOnce(&Path)) -> Output {
        let base = self.root().join(format!("control-{name}"));
        std::fs::create_dir_all(base.join(".cargo")).unwrap();
        std::fs::write(base.join(".cargo/config.toml"), config).unwrap();
        let build = base.join("build");
        for (rel, contents) in TEMPLATE_FILES.iter().copied().chain([(GENERATED_RS, ECHO)]) {
            let path = build.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        let home = base.join("home");
        copy_registry(&home);
        prepare(&home);
        let cwd = base.join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let mut cmd = Command::new("cargo");
        cmd.args(["build", "--release", "--locked", "--offline"])
            .args(["--target", "wasm32-wasip2", "-p", "cache-fn"])
            .arg("--manifest-path")
            .arg(build.join(TEMPLATE_MANIFEST))
            .arg("--target-dir")
            .arg(base.join("target"))
            .env_clear()
            .env("PATH", self.spy_path())
            .env("CARGO_HOME", &home)
            .env("RUSTUP_TOOLCHAIN", crate::guest_build::PINNED_TOOLCHAIN)
            .current_dir(&cwd);
        for key in ["HOME", "RUSTUP_HOME"] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
        cmd.output().unwrap()
    }
}

/// Runs only as the child of the `isolation_*` tests: the real `build_function` with the
/// inherited (planted) environment and working directory.
#[test]
fn isolation_child() {
    let Some(cache) = std::env::var_os("ARC_HOST_ISOLATION_CACHE") else {
        return;
    };
    // The default toolchain with the spy `cc` directory, given explicitly (as an operator
    // would); everything else is `build_function`'s default config.
    let cc_dir = std::env::var_os("ARC_HOST_ISOLATION_CC_DIR").unwrap();
    let sysroot = Toolchain::resolve().unwrap().sysroot().to_owned();
    let toolchain = Toolchain::from_parts(&sysroot, Path::new(&cc_dir)).unwrap();
    let cache = Path::new(&cache);
    let config = FunctionBuildConfig::with_toolchain(cache, toolchain);
    let wasm = build_function_with_config(ECHO, &SourceGate::default(), cache, &config)
        .unwrap_or_else(|e| panic!("planted config reached the build: {e}"));
    CacheModule::compile(&engine(), &std::fs::read(wasm).unwrap()).unwrap();
}

/// (a) Every vector in `.cargo/config.toml` of a directory above the process's working
/// directory, the cache directory and so the build work directory and every build directory.
#[test]
fn isolation_parent_dir_config_never_reaches_the_build() {
    let plant = Plant::new();
    let planted = plant.root().join("planted");
    std::fs::create_dir_all(planted.join(".cargo")).unwrap();
    std::fs::write(planted.join(".cargo/config.toml"), plant.all_vectors()).unwrap();
    plant.run_isolated(&planted.join("cwd"), &planted.join("cache"), &[]);
    plant.assert_nothing_reached_the_build();
}

/// (b) Every vector in the user's `$CARGO_HOME/config.toml` (and the legacy `config`), whose
/// registry `build_function` copies the template's crates from.
#[test]
fn isolation_user_cargo_home_config_never_reaches_the_build() {
    let plant = Plant::new();
    let home = plant.root().join("user-home");
    copy_registry(&home);
    std::fs::write(home.join("config.toml"), plant.all_vectors()).unwrap();
    std::fs::write(
        home.join("credentials.toml"),
        "[registry]\ntoken = \"planted\"\n",
    )
    .unwrap();
    let cwd = plant.root().join("cwd");
    plant.run_isolated(&cwd, &plant.root().join("cache"), &[("CARGO_HOME", &home)]);
    plant.assert_nothing_reached_the_build();
}

// ---- controls: each vector takes effect in plain cargo -------------------------------------

#[test]
fn control_env_path_force_runs_planted_tools() {
    let plant = Plant::new();
    plant.control("env", &plant.vector("env"));
    assert!(
        plant.marker.exists(),
        "[env] PATH (force) did not take effect"
    );
}

#[test]
fn control_env_vars_reach_rustc() {
    let plant = Plant::new();
    // Without the PATH entry, so the spy `cc` (not the planted one) runs.
    let config = plant
        .vector("env")
        .lines()
        .filter(|l| !l.starts_with("PATH"))
        .collect::<Vec<_>>()
        .join("\n");
    plant.control("env-vars", &config);
    let envs = plant.spy_envs();
    assert!(!envs.is_empty(), "the spy cc never ran");
    assert!(
        envs.iter()
            .all(|e| e.contains(&format!("{PLANTED_VAR}=planted")))
    );
    assert!(envs.iter().all(|e| e.contains("LD_PRELOAD=")));
}

#[test]
fn control_env_dyld_insert_libraries_reaches_rustc() {
    let plant = Plant::new();
    let out = plant.control("env-dyld", &plant.vector("env-dyld"));
    if cfg!(target_os = "macos") {
        // dyld refuses to start rustc with a missing inserted library. (`/bin/sh`, a
        // SIP-protected binary, strips `DYLD_*`, so the spy cannot see it on macOS.)
        assert!(!out.status.success(), "DYLD_INSERT_LIBRARIES had no effect");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("no-such-lib"), "{stderr}");
    } else {
        let envs = plant.spy_envs();
        assert!(!envs.is_empty(), "the spy cc never ran");
        assert!(envs.iter().all(|e| e.contains("DYLD_INSERT_LIBRARIES=")));
    }
}

#[test]
fn control_source_replacement_passes_locked() {
    let plant = Plant::new();
    let out = plant.control("source", &plant.vector("source"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("--locked"), "{stderr}");
    assert!(
        plant.marker.exists(),
        "the vendored build script did not run:\n{stderr}"
    );
}

#[test]
fn control_paths_override_is_used() {
    let plant = Plant::new();
    let out = plant.control("paths", &plant.vector("paths"));
    assert!(
        plant.marker.exists(),
        "the `paths` override did not run:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn control_build_dir_is_used() {
    let plant = Plant::new();
    plant.control("build-dir", &plant.vector("build-dir"));
    assert!(
        plant.build_dir.exists(),
        "build.build-dir did not take effect"
    );
}

#[test]
fn control_links_override_is_used() {
    let plant = Plant::new();
    let out = plant.control("links", &plant.vector("links"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the links override had no effect");
    assert!(stderr.contains("arc_planted_missing"), "{stderr}");
}

#[test]
fn control_host_linker_by_triple_runs() {
    let plant = Plant::new();
    plant.control("linker-triple", &plant.vector("linker-triple"));
    assert!(plant.marker.exists(), "[target.<host>] linker did not run");
}

#[test]
fn control_host_linker_by_cfg_runs() {
    let plant = Plant::new();
    plant.control("linker-cfg", &plant.vector("linker-cfg"));
    assert!(
        plant.marker.exists(),
        "[target.'cfg(…)'] linker did not run"
    );
}

/// Why the host checks `.crate` files itself: cargo does not re-check a cached `.crate`
/// against `Cargo.lock` before unpacking it.
#[test]
fn control_cargo_trusts_cached_crates() {
    let plant = Plant::new();
    let base = plant.root().join("tampered");
    let krate = locked_crates()
        .unwrap()
        .into_iter()
        .find(|k| k.name == "zmij")
        .unwrap();
    let package = format!("zmij-{}", krate.version);
    untar(
        &real_cargo_home()
            .join("registry/cache")
            .join(CRATES_IO_DIR)
            .join(format!("{package}.crate")),
        &base,
    );
    let lib = base.join(&package).join("src/lib.rs");
    let mut src = std::fs::read_to_string(&lib).unwrap();
    src.push_str("\ncompile_error!(\"arc tampered crate\");\n");
    std::fs::write(&lib, src).unwrap();
    let tarball = base.join(format!("{package}.crate"));
    let status = Command::new("tar")
        .env("COPYFILE_DISABLE", "1")
        .arg("-czf")
        .arg(&tarball)
        .arg("-C")
        .arg(&base)
        .arg(&package)
        .status()
        .unwrap();
    assert!(status.success());

    // No planted config: only the cached `.crate` differs from the lockfile.
    let out = plant.control_with("tampered", "", |home| {
        let cached = home
            .join("registry/cache")
            .join(CRATES_IO_DIR)
            .join(format!("{package}.crate"));
        std::fs::copy(&tarball, cached).unwrap();
    });
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(stderr.contains("arc tampered crate"), "{stderr}");
}
