//! The pinned toolchain of `build_function` (D40): resolved once at config time, checked, run
//! by absolute path with a fixed `PATH` and no rustup variables. **Security evidence**:
//! `reviewer-security` checks these tests.

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::engine;
use super::function::real_cargo_home;
use crate::function_build::{FunctionBuildConfig, build_function_with_config, function_command};
use crate::guest_build::PINNED_TOOLCHAIN;
use crate::toolchain::{Toolchain, ToolchainError};
use crate::{CacheModule, HostError, SourceGate};

const ECHO: &str = "pub fn run() -> Result<(), String> {\n    arc_guest::narrate(\"echo\").map_err(|e| e.to_string())\n}\n";

/// Writes an executable `#!/bin/sh` script.
fn script(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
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

/// The directory of the first `cc` on this process's `PATH`, canonical.
fn real_cc_dir() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .find(|d| d.join("cc").is_file())
        .unwrap()
        .canonicalize()
        .unwrap()
}

/// A lookup returning `vars` and nothing else.
fn lookup(vars: Vec<(&'static str, OsString)>) -> impl Fn(&str) -> Option<OsString> {
    move |k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone())
}

/// `cargo`, `rustc`, `rustup`, `cc` scripts in `dir` that touch `marker` and fail.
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
    if wasm {
        let lib = dir.join("lib/rustlib/wasm32-wasip2/lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("libstd-0123456789abcdef.rlib"), "").unwrap();
    }
    dir.canonicalize().unwrap()
}

/// Resolution reads the toolchain from the rustup home, never from `PATH`: planted `cargo`,
/// `rustc`, `rustup` first on the injected `PATH` neither run nor change the result.
#[test]
fn resolution_ignores_planted_path_tools() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("PWNED");
    let evil = dir.path().join("evil-bin");
    plant_tools(&evil, &marker);
    // `cc` is resolved from `PATH` (config time, trusted); keep the real one for it.
    std::fs::remove_file(evil.join("cc")).unwrap();
    let mut path = vec![evil.clone()];
    path.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
    let mut vars = vec![("PATH", std::env::join_paths(path).unwrap())];
    for k in ["HOME", "RUSTUP_HOME"] {
        if let Some(v) = std::env::var_os(k) {
            vars.push((k, v));
        }
    }
    let tc = Toolchain::resolve_with(lookup(vars)).unwrap();
    let sysroot = real_sysroot();
    assert_eq!(tc.sysroot(), sysroot);
    assert_eq!(tc.cargo(), sysroot.join("bin/cargo"));
    assert_eq!(tc.rustc(), sysroot.join("bin/rustc"));
    assert_eq!(tc.cc_dir(), real_cc_dir());
    assert!(!marker.exists(), "resolution ran a planted tool");

    // The cargo command of a build: that absolute cargo, `RUSTC` that absolute rustc.
    let cmd = function_command(
        Path::new("/b/guests/template/Cargo.toml"),
        "cache-fn",
        Path::new("/t"),
        &tc,
        Path::new("/w/cargo-home"),
        "--remap-path-prefix=/w=/build".as_ref(),
    );
    assert_eq!(cmd.get_program(), sysroot.join("bin/cargo"));
    let rustc = cmd.get_envs().find(|(k, _)| *k == "RUSTC").unwrap().1;
    assert_eq!(rustc, Some(sysroot.join("bin/rustc").as_os_str()));
}

/// Without `RUSTUP_HOME`, the rustup home is `$HOME/.rustup`; with it, `HOME` is not used.
#[test]
fn resolution_uses_rustup_home_then_home() {
    let sysroot = real_sysroot();
    // sysroot = <rustup home>/toolchains/<name>
    let rustup_home = sysroot.parent().unwrap().parent().unwrap().to_owned();
    let path = std::env::var_os("PATH").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let tc = Toolchain::resolve_with(lookup(vec![
        ("PATH", path.clone()),
        ("RUSTUP_HOME", rustup_home.clone().into()),
        ("HOME", dir.path().into()),
    ]))
    .unwrap();
    assert_eq!(tc.sysroot(), sysroot);
    if rustup_home.file_name() == Some(".rustup".as_ref()) {
        let tc = Toolchain::resolve_with(lookup(vec![
            ("PATH", path.clone()),
            ("HOME", rustup_home.parent().unwrap().into()),
        ]))
        .unwrap();
        assert_eq!(tc.sysroot(), sysroot);
    }
    // Neither: refused, typed.
    match Toolchain::resolve_with(lookup(vec![("PATH", path)])) {
        Err(ToolchainError::NotFound(_)) => {}
        other => panic!("expected NotFound, got {other:?}"),
    }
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
    match Toolchain::resolve_with(lookup(vec![
        ("PATH", std::env::var_os("PATH").unwrap()),
        ("RUSTUP_HOME", rustup_home.into()),
    ])) {
        Err(ToolchainError::WrongVersion { path, found }) => {
            assert_eq!(path, sysroot.canonicalize().unwrap().join("bin/rustc"));
            assert!(found.contains("1.99.0"), "{found}");
        }
        other => panic!("expected WrongVersion, got {other:?}"),
    }
}

/// An explicit sysroot: the real one passes; fakes with another rustc or cargo version, without
/// the `wasm32-wasip2` std, or with a group/world-writable `bin` or `cc` directory are refused.
#[test]
fn explicit_sysroot_gets_the_same_checks() {
    let path = lookup(vec![("PATH", std::env::var_os("PATH").unwrap())]);
    let tc = Toolchain::from_sysroot_with(&real_sysroot(), &path).unwrap();
    assert_eq!(tc.sysroot(), real_sysroot());
    assert_eq!(tc.cc_dir(), real_cc_dir());

    let dir = tempfile::tempdir().unwrap();
    let fake = |name: &str, rustc: &str, cargo: &str, wasm: bool| {
        fake_sysroot(&dir.path().join(name), rustc, cargo, wasm)
    };
    let pinned = PINNED_TOOLCHAIN;

    let s = fake("rustc", "1.99.0", pinned, true);
    match Toolchain::from_sysroot_with(&s, &path) {
        Err(ToolchainError::WrongVersion { path, .. }) => assert_eq!(path, s.join("bin/rustc")),
        other => panic!("expected WrongVersion (rustc), got {other:?}"),
    }
    let s = fake("cargo", pinned, "1.99.0", true);
    match Toolchain::from_sysroot_with(&s, &path) {
        Err(ToolchainError::WrongVersion { path, found }) => {
            assert_eq!(path, s.join("bin/cargo"));
            assert!(found.starts_with("cargo 1.99.0"), "{found}");
        }
        other => panic!("expected WrongVersion (cargo), got {other:?}"),
    }
    let s = fake("nowasm", pinned, pinned, false);
    match Toolchain::from_sysroot_with(&s, &path) {
        Err(ToolchainError::MissingTarget(p)) => assert_eq!(p, s),
        other => panic!("expected MissingTarget, got {other:?}"),
    }
    // Control: the complete fake passes, so the refusals below are the modes'.
    let s = fake("ok", pinned, pinned, true);
    Toolchain::from_sysroot_with(&s, &path).unwrap();
    for mode in [0o775, 0o757, 0o777] {
        std::fs::set_permissions(s.join("bin"), std::fs::Permissions::from_mode(mode)).unwrap();
        match Toolchain::from_sysroot_with(&s, &path) {
            Err(ToolchainError::Writable(p)) => assert_eq!(p, s.join("bin")),
            other => panic!("bin {mode:o}: expected Writable, got {other:?}"),
        }
    }
    std::fs::set_permissions(s.join("bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
    // A writable `cc` directory (first `cc` on the operator's `PATH`).
    let cc = dir.path().join("cc-bin");
    script(&cc.join("cc"), "exit 1\n");
    let cc_path = lookup(vec![("PATH", cc.clone().into())]);
    Toolchain::from_sysroot_with(&s, &cc_path).unwrap();
    for mode in [0o775, 0o777] {
        std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(mode)).unwrap();
        match Toolchain::from_sysroot_with(&s, &cc_path) {
            Err(ToolchainError::Writable(p)) => assert_eq!(p, cc.canonicalize().unwrap()),
            other => panic!("cc {mode:o}: expected Writable, got {other:?}"),
        }
    }
    // No `cc` anywhere on `PATH`.
    match Toolchain::from_sysroot_with(&s, lookup(vec![("PATH", "/nonexistent".into())])) {
        Err(ToolchainError::NotFound(_)) => {}
        other => panic!("expected NotFound, got {other:?}"),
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
    let dirs = crate::function_build::build_redactions(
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
    let wasm = build_function_with_config(ECHO, &SourceGate::default(), &cache, &config)
        .unwrap_or_else(|e| panic!("the planted env reached the build: {e}"));
    CacheModule::compile(&engine(), &std::fs::read(wasm).unwrap()).unwrap();
}

/// Hostile `cargo`/`rustc`/`rustup`/`cc`/`wasm-component-ld` first on `PATH`, a hostile
/// `RUSTUP_HOME` and `HOME` (each with a pinned-name toolchain and rustup settings pointing at
/// it) and hostile rustup/cargo variables: a real build (cold target, so the host linker runs)
/// succeeds and nothing planted runs.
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

/// `build_function`'s default config resolves the toolchain; a config whose resolution failed
/// returns the typed error before anything is built or written.
#[test]
fn failed_resolution_is_a_typed_build_error() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let config = FunctionBuildConfig::new(&cache);
    assert_eq!(
        config.toolchain().unwrap().sysroot(),
        Toolchain::resolve().unwrap().sysroot()
    );
    let mut broken = config.clone();
    broken.toolchain = Err(ToolchainError::NotFound("planted".to_owned()));
    match build_function_with_config(ECHO, &SourceGate::default(), &cache, &broken) {
        Err(HostError::Toolchain(ToolchainError::NotFound(m))) => assert_eq!(m, "planted"),
        other => panic!("expected Toolchain(NotFound), got {other:?}"),
    }
    assert!(!cache.exists());
}
