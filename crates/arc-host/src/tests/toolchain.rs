//! The pinned toolchain of `build_function` (D40): resolved once per process, checked, run by
//! absolute path with a fixed `PATH` and no rustup variables. **Security evidence**:
//! `reviewer-security` checks these tests.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use super::engine;
use super::function::real_cargo_home;
use crate::function_build::{FunctionBuildConfig, build_function_with_config, function_command};
use crate::guest_build::PINNED_TOOLCHAIN;
use crate::toolchain::{CC_DIRS, Toolchain, ToolchainError, once, owner_mode_problem};
use crate::{CacheModule, HostError, SourceGate};

const ECHO: &str = "pub fn run() -> Result<(), String> {\n    arc_guest::narrate(\"echo\").map_err(|e| e.to_string())\n}\n";

/// Writes an executable `#!/bin/sh` script.
fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The pinned sysroot as rustup reports it (independent of the code under test).
fn real_sysroot() -> PathBuf {
    let out = Command::new("rustc")
        .args(["--print", "sysroot"])
        .env("RUSTUP_TOOLCHAIN", PINNED_TOOLCHAIN)
        .output()
        .unwrap();
    assert!(out.status.success());
    PathBuf::from(String::from_utf8(out.stdout).unwrap().trim())
        .canonicalize()
        .unwrap()
}

fn host_triple() -> String {
    let out = Command::new(real_sysroot().join("bin/rustc"))
        .arg("-vV")
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .unwrap()
        .to_owned()
}

/// The first fixed system directory holding `cc`, canonical.
fn system_cc_dir() -> PathBuf {
    CC_DIRS
        .iter()
        .map(Path::new)
        .find(|d| d.join("cc").is_file())
        .unwrap()
        .canonicalize()
        .unwrap()
}

/// A lookup returning `vars` and nothing else.
fn lookup(vars: Vec<(&'static str, OsString)>) -> impl Fn(&str) -> Option<OsString> {
    move |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
}

/// This process's `HOME` and `RUSTUP_HOME`, plus `PATH` = `first` then the real `PATH`.
fn env_with_path_first(first: &Path) -> Vec<(&'static str, OsString)> {
    let mut path = vec![first.to_owned()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let mut vars = vec![("PATH", std::env::join_paths(path).unwrap())];
    for k in ["HOME", "RUSTUP_HOME"] {
        if let Some(v) = std::env::var_os(k) {
            vars.push((k, v));
        }
    }
    vars
}

/// `cargo`, `rustc`, `rustup`, `cc`, `wasm-component-ld` scripts in `dir` that touch `marker`.
fn plant_tools(dir: &Path, marker: &Path) {
    for tool in ["cargo", "rustc", "rustup", "cc", "wasm-component-ld"] {
        script(
            &dir.join(tool),
            &format!("touch '{}'\nexit 1\n", marker.display()),
        );
    }
}

/// A fake sysroot whose tools report `rustc_release` / `cargo_release`; with the
/// `wasm32-wasip2` std if `wasm`.
fn fake_sysroot(dir: &Path, rustc_release: &str, cargo_release: &str, wasm: bool) -> PathBuf {
    let host = host_triple();
    script(
        &dir.join("bin/rustc"),
        &format!(
            "echo 'rustc {rustc_release} (0000000 2026-01-01)'\necho 'host: {host}'\necho 'release: {rustc_release}'\n"
        ),
    );
    script(
        &dir.join("bin/cargo"),
        &format!("echo 'cargo {cargo_release} (0000000 2026-01-01)'\n"),
    );
    script(
        &dir.join(format!("lib/rustlib/{host}/bin/wasm-component-ld")),
        "exit 1\n",
    );
    script(
        &dir.join(format!("lib/rustlib/{host}/bin/gcc-ld/ld.lld")),
        "exit 1\n",
    );
    std::fs::write(dir.join("lib/librustc_driver-0.dylib"), "").unwrap();
    if wasm {
        let lib = dir.join("lib/rustlib/wasm32-wasip2/lib");
        std::fs::create_dir_all(lib.join("self-contained")).unwrap();
        std::fs::write(lib.join("libstd-0123456789abcdef.rlib"), "").unwrap();
        std::fs::write(lib.join("self-contained/crt1.o"), "").unwrap();
    }
    dir.canonicalize().unwrap()
}

/// Resolution reads the toolchain from the rustup home and `cc` from fixed system
/// directories, never from `PATH`: planted `cargo`, `rustc`, `rustup`, `cc` first on the
/// injected `PATH` neither run nor change the result.
#[test]
fn resolution_ignores_planted_path_tools() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("PWNED");
    let evil = dir.path().join("evil-bin");
    plant_tools(&evil, &marker);
    let tc = Toolchain::resolve_with(lookup(env_with_path_first(&evil))).unwrap();
    let sysroot = real_sysroot();
    assert_eq!(tc.sysroot(), sysroot);
    assert_eq!(tc.cargo(), sysroot.join("bin/cargo"));
    assert_eq!(tc.rustc(), sysroot.join("bin/rustc"));
    assert_eq!(tc.cc_dir(), system_cc_dir());
    assert!(!marker.exists(), "resolution ran a planted tool");

    // The build PATH holds no planted directory; cargo and RUSTC are the absolute ones.
    let cmd = function_command(
        Path::new("/b/guests/template/Cargo.toml"),
        "cache-fn",
        Path::new("/t"),
        &tc,
        Path::new("/w/cargo-home"),
        "--remap-path-prefix=/w=/build".as_ref(),
    );
    assert_eq!(cmd.get_program(), sysroot.join("bin/cargo"));
    let env = |k: &str| cmd.get_envs().find(|(n, _)| *n == k).unwrap().1.unwrap();
    assert_eq!(env("RUSTC"), sysroot.join("bin/rustc").as_os_str());
    let evil = evil.canonicalize().unwrap();
    assert!(!std::env::split_paths(env("PATH")).any(|d| d == evil));
}

/// Without `RUSTUP_HOME`, the rustup home is `$HOME/.rustup`; with it, `HOME` is not used.
#[test]
fn resolution_uses_rustup_home_then_home() {
    let sysroot = real_sysroot();
    // sysroot = <rustup home>/toolchains/<name>
    let rustup_home = sysroot.parent().unwrap().parent().unwrap().to_owned();
    let dir = tempfile::tempdir().unwrap();
    let tc = Toolchain::resolve_with(lookup(vec![
        ("RUSTUP_HOME", rustup_home.clone().into()),
        ("HOME", dir.path().into()),
    ]))
    .unwrap();
    assert_eq!(tc.sysroot(), sysroot);
    if rustup_home.file_name() == Some(".rustup".as_ref()) {
        let home = rustup_home.parent().unwrap();
        let tc = Toolchain::resolve_with(lookup(vec![("HOME", home.into())])).unwrap();
        assert_eq!(tc.sysroot(), sysroot);
    }
    match Toolchain::resolve_with(lookup(vec![("PATH", "/usr/bin".into())])) {
        Err(ToolchainError::NoRustupHome) => {}
        other => panic!("expected NoRustupHome, got {other:?}"),
    }
    match Toolchain::resolve_with(lookup(vec![("RUSTUP_HOME", dir.path().into())])) {
        Err(ToolchainError::NotInstalled(p)) => assert!(p.starts_with(dir.path()), "{p:?}"),
        other => panic!("expected NotInstalled, got {other:?}"),
    }
}

/// The default resolution happens once per process: after the first success, a later call
/// with an environment that would plant a toolchain neither resolves again nor runs anything.
/// A failure is not kept.
#[test]
fn default_resolution_happens_once() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("PWNED");
    let rustup = dir.path().join("rustup");
    let name = format!("{PINNED_TOOLCHAIN}-{}", host_triple());
    // A hostile toolchain that passes every check, and whose rustc leaves a marker.
    let hostile = fake_sysroot(
        &rustup.join("toolchains").join(&name),
        PINNED_TOOLCHAIN,
        PINNED_TOOLCHAIN,
        true,
    );
    script(
        &hostile.join("bin/rustc"),
        &format!(
            "touch '{}'\necho 'host: {}'\necho 'release: {PINNED_TOOLCHAIN}'\n",
            marker.display(),
            host_triple()
        ),
    );
    let cell = OnceLock::new();
    // A failure first: not kept.
    let err = once(&cell, || Err::<Toolchain, _>("not yet"));
    assert_eq!(err, Err("not yet"));
    let real = || Toolchain::resolve_with(|k| std::env::var_os(k));
    let first = once(&cell, real).unwrap();
    let planted = lookup(vec![("RUSTUP_HOME", rustup.clone().into())]);
    let mut calls = 0;
    let second = once(&cell, || {
        calls += 1;
        Toolchain::resolve_with(&planted)
    })
    .unwrap();
    assert_eq!(calls, 0, "resolved again");
    assert_eq!(first, second);
    assert!(!marker.exists());
    // Control: an uncached resolution in the planted environment takes the hostile toolchain.
    assert_eq!(
        Toolchain::resolve_with(&planted).unwrap().sysroot(),
        hostile
    );
    assert!(marker.exists());
    // The public default and `FunctionBuildConfig::new` use one cached resolution.
    let cache = dir.path().join("cache");
    assert_eq!(
        FunctionBuildConfig::new(&cache).toolchain().unwrap(),
        &Toolchain::resolve().unwrap()
    );
}

/// A fake rustup home holding a toolchain under the pinned name gets the same checks as an
/// explicit sysroot.
#[test]
fn resolution_checks_the_found_toolchain() {
    let dir = tempfile::tempdir().unwrap();
    let rustup_home = dir.path().join("rustup");
    let name = format!("{PINNED_TOOLCHAIN}-{}", host_triple());
    let sysroot = rustup_home.join("toolchains").join(name);
    fake_sysroot(&sysroot, "1.99.0", PINNED_TOOLCHAIN, true);
    match Toolchain::resolve_with(lookup(vec![("RUSTUP_HOME", rustup_home.into())])) {
        Err(ToolchainError::WrongVersion { path, found }) => {
            assert_eq!(path, sysroot.canonicalize().unwrap().join("bin/rustc"));
            assert!(found.contains("1.99.0"), "{found}");
        }
        other => panic!("expected WrongVersion, got {other:?}"),
    }
}

/// An explicit sysroot: the real one passes; fakes with another rustc or cargo version or
/// without the `wasm32-wasip2` std are refused.
#[test]
fn explicit_sysroot_gets_the_same_checks() {
    let tc = Toolchain::from_sysroot(&real_sysroot()).unwrap();
    assert_eq!(tc.sysroot(), real_sysroot());
    assert_eq!(tc.cc_dir(), system_cc_dir());

    let dir = tempfile::tempdir().unwrap();
    let fake = |name: &str, rustc: &str, cargo: &str, wasm: bool| {
        fake_sysroot(&dir.path().join(name), rustc, cargo, wasm)
    };
    let pinned = PINNED_TOOLCHAIN;
    let s = fake("rustc", "1.99.0", pinned, true);
    match Toolchain::from_sysroot(&s) {
        Err(ToolchainError::WrongVersion { path, .. }) => assert_eq!(path, s.join("bin/rustc")),
        other => panic!("expected WrongVersion (rustc), got {other:?}"),
    }
    let s = fake("cargo", pinned, "1.99.0", true);
    match Toolchain::from_sysroot(&s) {
        Err(ToolchainError::WrongVersion { path, found }) => {
            assert_eq!(path, s.join("bin/cargo"));
            assert!(found.starts_with("cargo 1.99.0"), "{found}");
        }
        other => panic!("expected WrongVersion (cargo), got {other:?}"),
    }
    let s = fake("nowasm", pinned, pinned, false);
    match Toolchain::from_sysroot(&s) {
        Err(ToolchainError::MissingTarget(p)) => assert_eq!(p, s),
        other => panic!("expected MissingTarget, got {other:?}"),
    }
    // A tool that cannot run is a query error with its path.
    let s = fake("broken", pinned, pinned, true);
    script(&s.join("bin/cargo"), "exit 3\n");
    match Toolchain::from_sysroot(&s) {
        Err(ToolchainError::Query { path, .. }) => assert_eq!(path, s.join("bin/cargo")),
        other => panic!("expected Query, got {other:?}"),
    }
}

/// Every checked directory and file is refused when group or world writable: the sysroot,
/// `bin`, `cargo`, `rustc`, `lib` and its files, the wasm std and host tool trees (nested
/// entries included), `wasm-component-ld`, the `cc` directory and `cc`.
#[test]
fn writable_toolchain_paths_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let s = fake_sysroot(
        &dir.path().join("ok"),
        PINNED_TOOLCHAIN,
        PINNED_TOOLCHAIN,
        true,
    );
    let cc = dir.path().join("cc-bin");
    script(&cc.join("cc"), "exit 1\n");
    let cc = cc.canonicalize().unwrap();
    // Control: the complete fake with an explicit cc directory passes.
    let tc = Toolchain::from_parts(&s, &cc).unwrap();
    assert_eq!(tc.cc_dir(), cc);
    let host = host_triple();
    let tools = format!("lib/rustlib/{host}/bin");
    let paths = [
        String::new(),
        "bin".into(),
        "bin/cargo".into(),
        "bin/rustc".into(),
        "lib".into(),
        "lib/librustc_driver-0.dylib".into(),
        "lib/rustlib/wasm32-wasip2/lib".into(),
        "lib/rustlib/wasm32-wasip2/lib/libstd-0123456789abcdef.rlib".into(),
        "lib/rustlib/wasm32-wasip2/lib/self-contained/crt1.o".into(),
        tools.clone(),
        format!("{tools}/wasm-component-ld"),
        format!("{tools}/gcc-ld"),
        format!("{tools}/gcc-ld/ld.lld"),
    ];
    for rel in paths {
        let path = s.join(&rel);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        for bad in [mode | 0o020, mode | 0o002] {
            chmod(&path, bad);
            match Toolchain::from_parts(&s, &cc) {
                Err(ToolchainError::Writable(p)) => assert_eq!(p, path, "{rel}"),
                other => panic!("{rel} {bad:o}: expected Writable, got {other:?}"),
            }
        }
        chmod(&path, mode);
    }
    for path in [cc.clone(), cc.join("cc")] {
        chmod(&path, 0o777);
        match Toolchain::from_parts(&s, &cc) {
            Err(ToolchainError::Writable(p)) => assert_eq!(p, path),
            other => panic!("{}: expected Writable, got {other:?}", path.display()),
        }
        chmod(&path, 0o755);
    }
    Toolchain::from_parts(&s, &cc).unwrap();
}

/// Ownership: this user or root is trusted, anyone else is not (whatever the mode). The real
/// check runs on root-owned `/usr/bin` (the `cc` directory) in every resolution above.
#[test]
fn foreign_owner_is_refused() {
    assert_eq!(owner_mode_problem(501, 0o755, 501), None);
    assert_eq!(owner_mode_problem(0, 0o755, 501), None);
    assert_eq!(owner_mode_problem(502, 0o755, 501), Some("owner"));
    assert_eq!(owner_mode_problem(502, 0o700, 501), Some("owner"));
    assert_eq!(owner_mode_problem(501, 0o775, 501), Some("writable"));
    assert_eq!(owner_mode_problem(0, 0o757, 501), Some("writable"));
}

/// A sysroot or `cc` path that cannot go into `PATH` (`:`) or cargo's TOML `--config` (`"`,
/// `\`) unchanged is refused before anything runs.
#[test]
fn unusable_paths_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let cc = dir.path().join("cc-bin");
    script(&cc.join("cc"), "exit 1\n");
    for name in ["a:b", "a\"b", "a\\b"] {
        let marker = dir.path().join(format!("RAN-{}", name.len()));
        let s = fake_sysroot(
            &dir.path().join(name).join("sys"),
            PINNED_TOOLCHAIN,
            PINNED_TOOLCHAIN,
            true,
        );
        script(
            &s.join("bin/rustc"),
            &format!("touch '{}'\n", marker.display()),
        );
        match Toolchain::from_parts(&s, &cc) {
            Err(ToolchainError::UnusablePath(p)) => assert_eq!(p, s, "{name}"),
            other => panic!("{name}: expected UnusablePath, got {other:?}"),
        }
        let odd_cc = dir.path().join(name).join("cc-bin");
        script(&odd_cc.join("cc"), "exit 1\n");
        let good = fake_sysroot(
            &dir.path().join("good"),
            PINNED_TOOLCHAIN,
            PINNED_TOOLCHAIN,
            true,
        );
        match Toolchain::from_parts(&good, &odd_cc) {
            Err(ToolchainError::UnusablePath(p)) => {
                assert_eq!(p, odd_cc.canonicalize().unwrap(), "{name}");
            }
            other => panic!("{name} cc: expected UnusablePath, got {other:?}"),
        }
        assert!(!marker.exists(), "{name}: a tool ran before the path check");
    }
}

/// The cargo command's environment is exactly the fixed set: no `HOME`, no rustup variable,
/// `PATH` the toolchain `bin` then the `cc` directory; the wasm linker is the sysroot's.
#[test]
fn function_command_env_is_exactly_the_fixed_set() {
    let tc = Toolchain::resolve().unwrap();
    let cmd = function_command(
        Path::new("/b/guests/template/Cargo.toml"),
        "cache-fn",
        Path::new("/t"),
        &tc,
        Path::new("/w/cargo-home"),
        "--remap".as_ref(),
    );
    let mut envs: Vec<(String, Option<String>)> = cmd
        .get_envs()
        .map(|(k, v)| {
            let v = v.map(|v| v.to_string_lossy().into_owned());
            (k.to_string_lossy().into_owned(), v)
        })
        .collect();
    envs.sort();
    let s = |k: &str, v: &str| (k.to_owned(), Some(v.to_owned()));
    let path = format!(
        "{}:{}",
        tc.sysroot().join("bin").display(),
        tc.cc_dir().display()
    );
    assert_eq!(
        envs,
        [
            s("CARGO_BUILD_BUILD_DIR", "/t"),
            s("CARGO_ENCODED_RUSTFLAGS", "--remap"),
            s("CARGO_HOME", "/w/cargo-home"),
            s("CARGO_TARGET_DIR", "/t"),
            s("PATH", &path),
            s("RUSTC", &tc.rustc().to_string_lossy()),
            s("RUSTC_WORKSPACE_WRAPPER", ""),
            s("RUSTC_WRAPPER", ""),
        ]
    );
    let args: Vec<String> = cmd
        .get_args()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let linker = tc
        .sysroot()
        .join("lib/rustlib")
        .join(host_triple())
        .join("bin/wasm-component-ld");
    assert!(
        args.contains(&format!(
            "target.wasm32-wasip2.linker=\"{}\"",
            linker.display()
        )),
        "{args:?}"
    );
    assert_eq!(cmd.get_current_dir(), Some(Path::new("/")));
}

/// Build logs show the toolchain sysroot as `<toolchain>`.
#[test]
fn function_build_logs_redact_the_toolchain() {
    let dirs = crate::function_build::function_redactions(
        Path::new("/srv/arc/work"),
        Path::new("/data/arc-cache"),
        Path::new("/home/u/.rustup/toolchains/1.100.0-x"),
    );
    let log = b"error: /home/u/.rustup/toolchains/1.100.0-x/lib/rustlib/src/core.rs\n";
    let text = crate::guest_build::redacted_tail(log, dirs, 4096);
    assert_eq!(text, "error: <toolchain>/lib/rustlib/src/core.rs\n");
}

/// Runs only as the child of `planted_operator_env_never_reaches_the_build`: a real build with
/// a toolchain given explicitly (as resolved by the parent), in a planted process environment.
#[test]
fn planted_env_child() {
    let Some(cache) = std::env::var_os("ARC_HOST_PLANTED_CACHE") else {
        return;
    };
    let var = |k: &str| PathBuf::from(std::env::var_os(k).unwrap());
    let tc = Toolchain::from_parts(
        &var("ARC_HOST_PLANTED_SYSROOT"),
        &var("ARC_HOST_PLANTED_CC_DIR"),
    )
    .unwrap();
    let cache = PathBuf::from(cache);
    let mut config = FunctionBuildConfig::with_toolchain(&cache, tc);
    config.registry_source = var("ARC_HOST_PLANTED_REGISTRY");
    assert!(config.target_per_source);
    let wasm = build_function_with_config(ECHO, &SourceGate::default(), &cache, &config)
        .unwrap_or_else(|e| panic!("the planted env reached the build: {e}"));
    CacheModule::compile(&engine(), &std::fs::read(wasm).unwrap()).unwrap();
    // The per-source target is gone; only the lock stays in the target root.
    let left: Vec<_> = std::fs::read_dir(&config.target_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, [crate::function_build::TARGET_LOCK]);
}

/// Hostile `cargo`/`rustc`/`rustup`/`cc`/`wasm-component-ld` first on `PATH`, a hostile
/// `RUSTUP_HOME` and `HOME` (each with a pinned-name toolchain and rustup settings pointing at
/// it) and hostile rustup/cargo variables in the process environment at build time: a real
/// build (cold per-source target, so the host linker runs) succeeds and nothing planted runs.
#[test]
fn planted_operator_env_never_reaches_the_build() {
    let real = Toolchain::resolve().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let marker = root.join("PWNED");
    let evil_bin = root.join("evil-bin");
    plant_tools(&evil_bin, &marker);
    let name = format!("{PINNED_TOOLCHAIN}-{}", host_triple());
    let hostile_rustup = root.join("rustup");
    let hostile_home = root.join("home");
    for rustup in [hostile_rustup.clone(), hostile_home.join(".rustup")] {
        plant_tools(&rustup.join("toolchains").join(&name).join("bin"), &marker);
        plant_tools(&rustup.join("toolchains/evil/bin"), &marker);
        std::fs::write(
            rustup.join("settings.toml"),
            "version = \"12\"\ndefault_toolchain = \"evil\"\n",
        )
        .unwrap();
    }
    plant_tools(&hostile_home.join(".cargo/bin"), &marker);
    let mut path = vec![evil_bin.clone(), hostile_home.join(".cargo/bin")];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "tests::toolchain::planted_env_child",
            "--exact",
            "--nocapture",
        ])
        .env_clear()
        .env("PATH", std::env::join_paths(path).unwrap())
        .env("HOME", &hostile_home)
        .env("RUSTUP_HOME", &hostile_rustup)
        .env("RUSTUP_TOOLCHAIN", "evil")
        .env("CARGO_HOME", hostile_home.join(".cargo"))
        .env("CARGO", evil_bin.join("cargo"))
        .env("RUSTC", evil_bin.join("rustc"))
        .env("CC", evil_bin.join("cc"))
        .env("ARC_HOST_PLANTED_CACHE", root.join("cache"))
        .env("ARC_HOST_PLANTED_SYSROOT", real.sysroot())
        .env("ARC_HOST_PLANTED_CC_DIR", real.cc_dir())
        .env("ARC_HOST_PLANTED_REGISTRY", real_cargo_home())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(text.contains("1 passed"), "child did not run: {text}");
    assert!(!marker.exists(), "a planted tool ran");
}

/// A config whose resolution failed returns the typed error before anything is built or
/// written.
#[test]
fn failed_resolution_is_a_typed_build_error() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let mut broken = FunctionBuildConfig::new(&cache);
    broken.toolchain = Err(ToolchainError::NoRustupHome);
    match build_function_with_config(ECHO, &SourceGate::default(), &cache, &broken) {
        Err(HostError::Toolchain(ToolchainError::NoRustupHome)) => {}
        other => panic!("expected Toolchain(NoRustupHome), got {other:?}"),
    }
    assert!(!cache.exists());
}
