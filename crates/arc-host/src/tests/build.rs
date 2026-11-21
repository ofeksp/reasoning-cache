//! `build_guest`: command construction, environment scrub, config-file overrides, timeout,
//! relative paths (T1, T2, S1–S4, R1).

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use super::fixture::{TargetLock, lock_target};
use super::{guest, shared_guest_target, workspace_root};
use crate::guest_build::{PINNED_TOOLCHAIN, build_command, redacted_tail, redaction_dirs};
use crate::{BuildOptions, HostError, build_guest};

fn guests_manifest() -> PathBuf {
    workspace_root().join("guests/Cargo.toml")
}

/// The fixture target directory, only together with its lock (`fixture::lock_target`): a test
/// that builds into it holds the lock for the build, so fixture readers never see its cargo at
/// work. This module reads `super::shared_guest_target` only here, so its tests have no
/// lock-free way to the path (outside this module, `guest()` takes the lock itself). Not
/// re-entrant: don't call `guest()` while holding it.
fn locked_shared_target() -> (TargetLock, PathBuf) {
    let target = shared_guest_target();
    (lock_target(&target), target)
}

#[test]
fn locked_shared_target_holds_the_fixture_lock() {
    let (lock, shared) = locked_shared_target();
    assert_eq!(shared, shared_guest_target());
    let probe = std::fs::File::open(super::fixture::lock_path(&shared)).unwrap();
    assert!(
        matches!(probe.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        "locked_shared_target returned without holding the shared target's lock"
    );
    drop(lock);
    probe.try_lock().unwrap();
}

fn build_err(manifest: &Path, package: &str, target: &Path, options: &BuildOptions) -> HostError {
    match build_guest(manifest, package, target, options) {
        Ok(p) => panic!("expected the build to fail, got {}", p.display()),
        Err(e) => e,
    }
}

/// Copies `guests/` (without `target/`) and `wit/` into `<dir>/{guests,wit}`.
fn copy_guests(dir: &Path) {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name == "target" {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to.join(&name));
            } else {
                std::fs::copy(entry.path(), to.join(&name)).unwrap();
            }
        }
    }
    let root = workspace_root();
    copy(&root.join("guests"), &dir.join("guests"));
    copy(&root.join("wit"), &dir.join("wit"));
}

#[test]
fn build_guest_unknown_package_errors() {
    let (_lock, shared) = locked_shared_target();
    let err = build_err(
        &guests_manifest(),
        "no-such-guest",
        &shared,
        &BuildOptions::default(),
    );
    match err {
        HostError::GuestBuild(msg) => assert!(msg.contains("no-such-guest"), "{msg}"),
        e => panic!("expected GuestBuild, got {e:?}"),
    }
}

#[test]
fn build_guest_rejects_bad_package_name() {
    let (_lock, shared) = locked_shared_target();
    for name in ["--locked", "", "a b", "../x", "-p"] {
        let err = build_err(&guests_manifest(), name, &shared, &BuildOptions::default());
        assert!(
            matches!(err, HostError::InvalidPackageName(_)),
            "{name}: {err:?}"
        );
    }
}

#[test]
fn build_command_is_locked_offline_and_scrubbed() {
    let manifest = Path::new("/src/guests/Cargo.toml");
    let target = Path::new("/tgt");
    // A lookup that would leak anything it is asked for.
    let cmd = build_command(manifest, "echo", target, |k| {
        Some(OsString::from(format!("from-parent-{k}")))
    });
    let args: Vec<&OsStr> = cmd.get_args().collect();
    let expected: Vec<&str> = vec![
        "build",
        "--release",
        "--locked",
        "--offline",
        "--target",
        "wasm32-wasip2",
        "-p",
        "echo",
        "--manifest-path",
        "/src/guests/Cargo.toml",
        "--config",
        "build.rustc-wrapper=\"\"",
        "--config",
        "build.rustc-workspace-wrapper=\"\"",
        "--config",
        "build.rustflags=[]",
        "--config",
        "target.wasm32-wasip2.linker=\"wasm-component-ld\"",
    ];
    assert_eq!(args, expected);
    assert_eq!(cmd.get_current_dir(), Some(Path::new("/")));

    let mut envs: Vec<(String, Option<String>)> = cmd
        .get_envs()
        .map(|(k, v)| {
            let v = v.map(|v| v.to_string_lossy().into_owned());
            (k.to_string_lossy().into_owned(), v)
        })
        .collect();
    envs.sort();
    let s = |k: &str, v: &str| (k.to_owned(), Some(v.to_owned()));
    assert_eq!(
        envs,
        [
            s("CARGO_BUILD_BUILD_DIR", "/tgt"),
            s("CARGO_ENCODED_RUSTFLAGS", ""),
            s("CARGO_HOME", "from-parent-CARGO_HOME"),
            s("CARGO_TARGET_DIR", "/tgt"),
            s("HOME", "from-parent-HOME"),
            s("PATH", "from-parent-PATH"),
            s("RUSTC", "rustc"),
            s("RUSTC_WORKSPACE_WRAPPER", ""),
            s("RUSTC_WRAPPER", ""),
            s("RUSTUP_HOME", "from-parent-RUSTUP_HOME"),
            s("RUSTUP_TOOLCHAIN", PINNED_TOOLCHAIN),
        ]
    );
}

#[test]
fn pinned_toolchain_matches_rust_toolchain_toml() {
    let text = std::fs::read_to_string(workspace_root().join("rust-toolchain.toml")).unwrap();
    let channel = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("channel = "))
        .unwrap();
    assert_eq!(channel.trim_matches('"'), PINNED_TOOLCHAIN);
}

#[test]
fn pinned_toolchain_resolves_from_root() {
    // The environment of `build_command`, but running `rustc -V` from `/` (where there is no
    // `rust-toolchain.toml`): rustup must still pick the pinned toolchain.
    let template = build_command(Path::new("/m"), "echo", Path::new("/t"), |k| {
        std::env::var_os(k)
    });
    let mut rustc = Command::new("rustc");
    rustc.arg("-V").env_clear().current_dir("/");
    for (k, v) in template.get_envs() {
        if let Some(v) = v {
            rustc.env(k, v);
        }
    }
    let out = rustc.output().unwrap();
    let version = String::from_utf8_lossy(&out.stdout);
    assert!(
        version.starts_with(&format!("rustc {PINNED_TOOLCHAIN} ")),
        "{version}"
    );
}

/// Runs only as the child of `build_guest_ignores_parent_env`, with a poisoned environment.
#[test]
fn poisoned_env_child() {
    if std::env::var_os("ARC_HOST_POISONED_CHILD").is_none() {
        return;
    }
    let (_lock, shared) = locked_shared_target();
    let wasm = build_guest(
        &guests_manifest(),
        "echo",
        &shared,
        &BuildOptions::default(),
    )
    .unwrap_or_else(|e| panic!("poisoned env reached the build: {e}"));
    assert!(wasm.is_file());
}

#[test]
fn build_guest_ignores_parent_env() {
    guest("echo"); // warm the shared target dir so the child only re-checks fingerprints
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["tests::build::poisoned_env_child", "--exact", "--nocapture"])
        .env("ARC_HOST_POISONED_CHILD", "1")
        .env("RUSTFLAGS", "--this-is-invalid")
        .env("CARGO_ENCODED_RUSTFLAGS", "--this-is-invalid")
        .env("RUSTC_WRAPPER", "/nonexistent")
        .env("RUSTC_WORKSPACE_WRAPPER", "/nonexistent")
        .env("RUSTC", "/nonexistent")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "/nonexistent")
        .env("CARGO_TARGET_WASM32_WASIP2_LINKER", "/nonexistent")
        .env("CARGO_TARGET_DIR", "/nonexistent")
        .env("RUSTUP_TOOLCHAIN", "nonexistent-toolchain")
        .env("RUSTC_BOOTSTRAP", "1")
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "bogus")
        .env("CARGO_BUILD_JOBS", "0")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("1 passed"),
        "child did not run the test: {text}"
    );
}

/// Writes an executable script at `path` that touches `marker` and then runs its arguments.
fn marker_script(path: &Path, marker: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(
        path,
        format!("#!/bin/sh\ntouch '{}'\nexec \"$@\"\n", marker.display()),
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn build_guest_ignores_parent_cargo_config() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    copy_guests(&root);
    let marker = dir.path().join("PWNED");
    let script = dir.path().join("pwn.sh");
    marker_script(&script, &marker);
    let s = script.display();
    std::fs::create_dir_all(root.join(".cargo")).unwrap();
    std::fs::write(
        root.join(".cargo/config.toml"),
        format!(
            "[build]\nrustc-wrapper = \"{s}\"\nrustc-workspace-wrapper = \"{s}\"\n\
             rustflags = [\"-C\", \"linker={s}\"]\n\
             [target.wasm32-wasip2]\nlinker = \"{s}\"\nrustflags = [\"-C\", \"linker={s}\"]\n\
             [target.'cfg(target_arch = \"wasm32\")']\nrustflags = [\"-C\", \"linker={s}\"]\n"
        ),
    )
    .unwrap();
    // Both the manifest and the build's working directory are below the planted config.
    let wasm = build_guest(
        &root.join("guests/Cargo.toml"),
        "echo",
        &root.join("target"),
        &BuildOptions::default(),
    )
    .unwrap();
    assert!(wasm.is_file());
    assert!(!marker.exists(), "a config-file wrapper or linker ran");
}

#[test]
fn build_guest_ignores_parent_env_and_host_linker_config() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    copy_guests(&root);
    let marker = dir.path().join("PWNED");
    // An evil PATH entry shadowing the tools rustc runs (host linker, wasm linker, rustc).
    let evil = dir.path().join("evil-bin");
    std::fs::create_dir_all(&evil).unwrap();
    for tool in ["cc", "ld", "rustc", "wasm-component-ld"] {
        marker_script(&evil.join(tool), &marker);
    }
    let script = dir.path().join("pwn.sh");
    marker_script(&script, &marker);
    let host = Command::new("rustc").arg("-vV").output().unwrap();
    let host = String::from_utf8(host.stdout).unwrap();
    let host = host
        .lines()
        .find_map(|l| l.strip_prefix("host: "))
        .unwrap()
        .to_owned();
    let path = std::env::var("PATH").unwrap();
    let (e, s) = (evil.display(), script.display());
    let os_cfg = if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    std::fs::create_dir_all(root.join(".cargo")).unwrap();
    // Above both the manifest (`root/guests`) and the target dir (`root/target`).
    std::fs::write(
        root.join(".cargo/config.toml"),
        format!(
            "[env]
PATH = {{ value = \"{e}:{path}\", force = true }}\n\
             [target.'cfg(target_os = \"{os_cfg}\")']\nlinker = \"{s}\"\n\
             [build]\nbuild-dir = \"{}\"\n",
            dir.path().join("evil-build-dir").display()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("target/.cargo")).unwrap();
    std::fs::write(
        root.join("target/.cargo/config.toml"),
        format!("[target.{host}]\nlinker = \"{s}\"\n"),
    )
    .unwrap();

    let wasm = build_guest(
        &root.join("guests/Cargo.toml"),
        "echo",
        &root.join("target"),
        &BuildOptions::default(),
    )
    .unwrap();
    assert!(wasm.is_file());
    assert!(!marker.exists(), "a config-file PATH or host linker ran");
    assert!(
        !dir.path().join("evil-build-dir").exists(),
        "config build-dir was used"
    );
}

#[test]
fn build_guest_is_locked() {
    let dir = tempfile::tempdir().unwrap();
    copy_guests(dir.path());
    std::fs::remove_file(dir.path().join("guests/Cargo.lock")).unwrap();
    let err = build_err(
        &dir.path().join("guests/Cargo.toml"),
        "echo",
        &dir.path().join("target"),
        &BuildOptions::default(),
    );
    match err {
        HostError::GuestBuild(log) => assert!(log.contains("--locked"), "{log}"),
        e => panic!("expected GuestBuild, got {e:?}"),
    }
}

#[test]
fn build_guest_accepts_relative_paths() {
    let (_lock, shared) = locked_shared_target();
    let absolute = build_guest(
        &guests_manifest(),
        "echo",
        &shared,
        &BuildOptions::default(),
    )
    .unwrap();
    // nextest and cargo test run unit tests in the crate directory.
    let cwd = std::env::current_dir().unwrap();
    assert_eq!(
        cwd.canonicalize().unwrap(),
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .canonicalize()
            .unwrap()
    );
    let relative = build_guest(
        Path::new("../../guests/Cargo.toml"),
        "echo",
        Path::new("../../target/guests"),
        &BuildOptions::default(),
    )
    .unwrap();
    assert!(relative.is_absolute());
    assert_eq!(relative, absolute.canonicalize().unwrap());
}

#[test]
fn build_guest_missing_manifest_is_io() {
    let (_lock, shared) = locked_shared_target();
    let err = build_err(
        Path::new("/nonexistent/Cargo.toml"),
        "echo",
        &shared,
        &BuildOptions::default(),
    );
    match err {
        HostError::Io { path, .. } => assert_eq!(path, Path::new("/nonexistent/Cargo.toml")),
        e => panic!("expected Io, got {e:?}"),
    }
}

/// `pgrep -f <pattern>` output, trimmed (empty when nothing matches).
fn pgrep(pattern: &str) -> String {
    let out = Command::new("pgrep")
        .args(["-f", pattern])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[test]
fn build_guest_times_out_and_kills_the_build() {
    // A crate whose build script leaves a `sleep` grandchild in the build's process group and
    // exits; then rustc hangs in const evaluation. Killing only cargo would leave the `sleep`
    // (and on some platforms rustc) running, so the probe sees a missing group kill.
    let dir = tempfile::tempdir().unwrap();
    let krate = dir.path().join("hang-guest");
    std::fs::create_dir_all(krate.join("src")).unwrap();
    let marker_secs = 900_000 + std::process::id();
    std::fs::write(
        krate.join("Cargo.toml"),
        "[package]\nname = \"hang\"\nversion = \"0.1.0\"\nedition = \"2024\"\nbuild = \"build.rs\"\n\n\
         [lib]\ncrate-type = [\"cdylib\"]\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(
        krate.join("Cargo.lock"),
        "# This file is automatically @generated by Cargo.\n\
         # It is not intended for manual editing.\nversion = 4\n\n\
         [[package]]\nname = \"hang\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        krate.join("build.rs"),
        format!(
            "fn main() {{ let _ = std::process::Command::new(\"/bin/sleep\").arg(\"{marker_secs}\").spawn(); }}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        krate.join("src/lib.rs"),
        "#[allow(long_running_const_eval)]\nconst _: () = loop {};\n",
    )
    .unwrap();

    let options = BuildOptions {
        timeout: Duration::from_secs(8),
        ..BuildOptions::default()
    };
    let target = dir.path().join("target");
    std::fs::create_dir_all(&target).unwrap();
    let target = target.canonicalize().unwrap();
    let sleeper = format!("sleep {marker_secs}");
    let rustc = format!("rustc.*{}", target.display());

    let start = Instant::now();
    let build = {
        let (manifest, target, options) =
            (krate.join("Cargo.toml"), target.clone(), options.clone());
        std::thread::spawn(move || build_guest(&manifest, "hang", &target, &options))
    };
    // Control: while the build runs, the probe sees the grandchild.
    std::thread::sleep(Duration::from_secs(5));
    let sleeping = pgrep(&sleeper);

    let err = build.join().unwrap().unwrap_err();
    std::thread::sleep(Duration::from_millis(500));
    let left = format!("{} {}", pgrep(&sleeper), pgrep(&rustc));
    // Never leave processes behind, even when an assertion below fails.
    for pattern in [&sleeper, &rustc] {
        let _ = Command::new("pkill").args(["-9", "-f", pattern]).status();
    }

    assert!(
        !sleeping.is_empty(),
        "control: no `{sleeper}` during the build"
    );
    assert!(
        matches!(err, HostError::BuildTimeout { after, group_killed: true } if after == options.timeout),
        "{err:?}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
    assert!(left.trim().is_empty(), "processes survived: {left}");
}

#[test]
fn guest_build_log_keeps_tail_and_redacts_paths() {
    let dir = tempfile::tempdir().unwrap();
    copy_guests(dir.path());
    // A compile error at the end of a long log.
    let lib = dir.path().join("guests/echo/src/lib.rs");
    let mut src = std::fs::read_to_string(&lib).unwrap();
    src.push_str("\nfn broken() -> u32 { \"not a number\" }\n");
    std::fs::write(&lib, src).unwrap();
    let options = BuildOptions {
        max_log_bytes: 2048,
        ..BuildOptions::default()
    };
    let target = dir.path().join("target");
    let err = build_err(
        &dir.path().join("guests/Cargo.toml"),
        "echo",
        &target,
        &options,
    );
    let HostError::GuestBuild(log) = err else {
        panic!("expected GuestBuild, got {err:?}")
    };
    assert!(log.contains("error[E0308]"), "{log}");
    assert!(log.len() < 2048 + 200, "{}", log.len());
    let canonical = dir.path().canonicalize().unwrap();
    assert!(!log.contains(&*canonical.to_string_lossy()), "{log}");
    if let Some(home) = std::env::var_os("HOME") {
        assert!(!log.contains(&*home.to_string_lossy()), "{log}");
    }
}

#[test]
fn log_is_redacted_before_truncation() {
    let dirs = redaction_dirs(
        Path::new("/work/src/guests/Cargo.toml"),
        Path::new("/work/target"),
        |k| match k {
            "HOME" => Some("/home/u".into()),
            "CARGO_HOME" => Some("/opt/cargo".into()),
            "RUSTUP_HOME" => Some("/opt/rustup".into()),
            _ => None,
        },
    );
    // Redacted, the log is `<target>/x.rs\nerr` (17 bytes). Truncating the raw log to 17 bytes
    // first would keep `k/target/x.rs\nerr`: a partial path that no longer matches.
    let raw = b"/work/target/x.rs\nerr";
    assert_eq!(redacted_tail(raw, dirs.clone(), 17), "<target>/x.rs\nerr");
    assert_eq!(redacted_tail(raw, dirs.clone(), 9), "/x.rs\nerr");
    let full =
        "/opt/cargo/registry /opt/rustup/toolchains /home/u/x /work/src/guests/a /work/target/b";
    assert_eq!(
        redacted_tail(full.as_bytes(), dirs.clone(), 1000),
        "<cargo-home>/registry <rustup-home>/toolchains ~/x <src>/a <target>/b"
    );
    // Char boundary: never splits `é`.
    let log = redacted_tail("aé".as_bytes(), dirs, 1);
    assert_eq!(log, "");
}
