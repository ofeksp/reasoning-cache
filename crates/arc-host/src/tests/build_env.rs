//! The build environment of `build_function` (M4/14, D55): bounded registry reads (D1, D2),
//! control characters in the paths handed to cargo (F1) and handle-based writes into the cache
//! directory (G1). **Security evidence**: `reviewer-security` checks these tests.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use sha2::{Digest as _, Sha256};

use super::function::{copy_registry, real_cargo_home};
use super::toolchain::{fake_sysroot, script};
use super::{private_dir_all, private_tempdir};
use crate::function_build::{
    BuildJob, Builder, CRATES_IO_DIR, MAX_CRATE_BYTES, MAX_INDEX_ENTRY_BYTES, build_component_with,
    build_function_with, index_entry, locked_crates,
};
use crate::guest_build::PINNED_TOOLCHAIN;
use crate::{
    BuildOptions, FunctionBuildConfig, HostError, RegistryProblem, SourceGate, Toolchain,
    build_function_with_config, build_guest,
};

const ECHO: &str = "pub fn run() -> Result<(), String> {\n    arc_guest::narrate(\"echo\").map_err(|e| e.to_string())\n}\n";

/// Writes fixed bytes as cargo's output and returns them, running `during` first.
struct Fake<F: Fn(&BuildJob<'_>)>(F);

impl<F: Fn(&BuildJob<'_>)> Builder for Fake<F> {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        (self.0)(job);
        let wasm = job.target_dir.join("fake.wasm");
        std::fs::write(&wasm, b"COMPONENT").unwrap();
        Ok(wasm)
    }
}

fn fake() -> Fake<impl Fn(&BuildJob<'_>)> {
    Fake(|_: &BuildJob<'_>| {})
}

/// A config whose work and target directories are private to the test, copying the registry
/// from `registry`.
fn private_config(base: &Path, registry: &Path) -> (PathBuf, FunctionBuildConfig) {
    let cache = base.join("cache");
    let mut config = FunctionBuildConfig::new(&cache);
    config.registry_source = registry.to_owned();
    (cache, config)
}

/// Runs `f` on another thread and fails the test if it does not finish within 60 s (a FIFO
/// opened for reading without `O_NONBLOCK` would block forever).
fn within_watchdog<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the registry copy blocked")
}

fn mkfifo(path: &Path) {
    let made = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .unwrap();
    assert!(made.success());
}

/// The first locked crate's `.crate` and index entry in the fake registry at `home`.
fn first_crate(home: &Path) -> (String, PathBuf, PathBuf) {
    let krate = &locked_crates().unwrap()[0];
    let package = format!("{}-{}", krate.name, krate.version);
    let file = home
        .join("registry/cache")
        .join(CRATES_IO_DIR)
        .join(format!("{package}.crate"));
    let entry = home
        .join("registry/index")
        .join(CRATES_IO_DIR)
        .join(index_entry(&krate.name));
    (package, file, entry)
}

/// Puts something other than a regular file at a path.
type Plant<'a> = dyn Fn(&Path) + 'a;

/// D1 (D55, M3-triage M8): only regular files are copied from the registry source. A FIFO at
/// the `.crate` or index-entry path fails promptly (no blocking open or read), as do a
/// directory, a directory symlink and a dangling symlink, each as `HostError::Registry` for
/// that package; the builder never runs.
#[test]
fn registry_copy_accepts_only_regular_files() {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let user = base.join("user-home");
    copy_registry(&user);
    let (package, crate_file, entry_file) = first_crate(&user);
    let elsewhere = base.join("elsewhere");
    private_dir_all(&elsewhere);
    let cases: [(&str, &Path, &Plant<'_>); 8] = [
        (".crate", &crate_file, &|p| mkfifo(p)),
        (".crate", &crate_file, &|p| private_dir_all(p)),
        (".crate", &crate_file, &|p| {
            std::os::unix::fs::symlink(&elsewhere, p).unwrap();
        }),
        (".crate", &crate_file, &|p| {
            std::os::unix::fs::symlink(base.join("nothing"), p).unwrap();
        }),
        ("index entry", &entry_file, &|p| mkfifo(p)),
        ("index entry", &entry_file, &|p| private_dir_all(p)),
        ("index entry", &entry_file, &|p| {
            std::os::unix::fs::symlink(&elsewhere, p).unwrap();
        }),
        ("index entry", &entry_file, &|p| {
            std::os::unix::fs::symlink(base.join("nothing"), p).unwrap();
        }),
    ];
    for (n, (what, path, plant)) in cases.into_iter().enumerate() {
        let original = std::fs::read(path).unwrap();
        std::fs::remove_file(path).unwrap();
        plant(path);
        let (cache, config) = private_config(&base.join(format!("run-{n}")), &user);
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        let r = within_watchdog(move || {
            let builder =
                Fake(move |_: &BuildJob<'_>| flag.store(true, std::sync::atomic::Ordering::SeqCst));
            build_function_with(ECHO, &SourceGate::default(), &cache, &config, &builder)
        });
        match r {
            Err(HostError::Registry {
                package: p,
                problem,
            }) => {
                assert_eq!(p, package, "case {n}");
                let named = match &problem {
                    RegistryProblem::NotRegularFile { what }
                    | RegistryProblem::Missing { what, .. } => *what,
                    other => panic!("case {n}: unexpected {other:?}"),
                };
                assert_eq!(named, what, "case {n}");
            }
            other => panic!("case {n} ({what}): expected Registry, got {other:?}"),
        }
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst), "case {n}");
        if path.is_dir() && !path.is_symlink() {
            std::fs::remove_dir(path).unwrap();
        } else {
            std::fs::remove_file(path).unwrap();
        }
        std::fs::write(path, original).unwrap();
    }
    // The FIFO case is typed as not a regular file.
    std::fs::remove_file(&crate_file).unwrap();
    mkfifo(&crate_file);
    let (cache, config) = private_config(&base.join("fifo-kind"), &user);
    let r = within_watchdog(move || {
        build_function_with(ECHO, &SourceGate::default(), &cache, &config, &fake())
    });
    assert!(
        matches!(
            r,
            Err(HostError::Registry {
                problem: RegistryProblem::NotRegularFile { what: ".crate" },
                ..
            })
        ),
        "{r:?}"
    );
}

/// D1 (D55): a symlink to a regular file in the registry source is followed (the source is the
/// operator's own cargo home); the `.crate` is still checked against `Cargo.lock`.
#[test]
fn registry_symlink_to_a_regular_file_is_followed() {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let user = base.join("user-home");
    copy_registry(&user);
    let (_, crate_file, entry_file) = first_crate(&user);
    for file in [&crate_file, &entry_file] {
        let real = base.join(format!(
            "real-{}",
            file.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(file, &real).unwrap();
        std::os::unix::fs::symlink(&real, file).unwrap();
    }
    let (cache, config) = private_config(&base.join("run"), &user);
    build_function_with(ECHO, &SourceGate::default(), &cache, &config, &fake()).unwrap();
}

/// D2 (D55): a `.crate` or index entry over its cap is refused on its metadata, before it is
/// read (the files are sparse, so nothing big is written); the caps admit every file the
/// template locks.
#[test]
fn registry_files_over_the_cap_are_refused() {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let user = base.join("user-home");
    copy_registry(&user);
    let (package, crate_file, entry_file) = first_crate(&user);
    for (what, path, max) in [
        (".crate", &crate_file, MAX_CRATE_BYTES),
        ("index entry", &entry_file, MAX_INDEX_ENTRY_BYTES),
    ] {
        let original = std::fs::read(path).unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len(max + 1).unwrap();
        drop(file);
        let (cache, config) = private_config(&base.join(format!("run-{what}")), &user);
        match build_function_with(ECHO, &SourceGate::default(), &cache, &config, &fake()) {
            Err(HostError::Registry {
                package: p,
                problem:
                    RegistryProblem::TooLarge {
                        what: w,
                        size,
                        max: m,
                    },
            }) => {
                assert_eq!(
                    (p.as_str(), w, size, m),
                    (package.as_str(), what, max + 1, max)
                );
            }
            other => panic!("{what}: expected TooLarge, got {other:?}"),
        }
        std::fs::write(path, &original).unwrap();
        // At exactly the cap the size check passes (the `.crate` then fails its checksum).
        if what == "index entry" {
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_len(max).unwrap();
            drop(file);
            let (cache, config) = private_config(&base.join("at-cap"), &user);
            build_function_with(ECHO, &SourceGate::default(), &cache, &config, &fake()).unwrap();
            std::fs::write(path, &original).unwrap();
        }
    }
    // Every locked file is far below its cap.
    let real = real_cargo_home();
    for krate in locked_crates().unwrap() {
        let c = real
            .join("registry/cache")
            .join(CRATES_IO_DIR)
            .join(format!("{}-{}.crate", krate.name, krate.version));
        let e = real
            .join("registry/index")
            .join(CRATES_IO_DIR)
            .join(index_entry(&krate.name));
        assert!(std::fs::metadata(&c).unwrap().len() * 16 < MAX_CRATE_BYTES);
        assert!(std::fs::metadata(&e).unwrap().len() * 16 < MAX_INDEX_ENTRY_BYTES);
    }
}

/// A reader that fails the test if it is read at all.
struct Unread;

impl std::io::Read for Unread {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        panic!("read although the declared size is over the cap")
    }
}

/// D2: the bounded read behind the registry copy (and cargo's `.wasm`) refuses a declared size
/// over the cap without reading, and stops a file that grows past the cap during the read at
/// `max + 1` bytes (here an endless reader that declared 10 bytes).
#[test]
fn bounded_read_caps_declared_and_actual_size() {
    use crate::function_build::read_bounded;
    assert_eq!(read_bounded(Unread, 101, 100).unwrap().unwrap_err(), 101);
    assert_eq!(
        read_bounded(std::io::repeat(7), 10, 100)
            .unwrap()
            .unwrap_err(),
        101,
        "a growing file is cut at max + 1"
    );
    assert_eq!(
        read_bounded(&[7u8; 100][..], 100, 100).unwrap().unwrap(),
        vec![7u8; 100]
    );
}

/// A fake sysroot whose `cargo` touches `marker` when it builds (its `-V` passes the pinned
/// version check), with a `cc` directory.
fn recording_toolchain(dir: &Path, marker: &Path) -> Toolchain {
    let s = fake_sysroot(&dir.join("sys"), PINNED_TOOLCHAIN, PINNED_TOOLCHAIN, true);
    script(
        &s.join("bin/cargo"),
        &format!(
            "if [ \"$1\" = -V ]; then echo 'cargo {PINNED_TOOLCHAIN} (0000000 2026-01-01)'; exit 0; fi\n: > '{}'\nexit 1\n",
            marker.display()
        ),
    );
    let cc = dir.join("cc-bin");
    script(&cc.join("cc"), "exit 1\n");
    Toolchain::from_parts(&s, &cc).unwrap()
}

/// F1 (D55, PR #98 security review L4): a work or target directory whose path holds U+001F
/// (`CARGO_ENCODED_RUSTFLAGS`' argument separator) or `\n` is refused after the last
/// canonicalisation and before cargo is spawned, naming which path; the control (a plain
/// path) does spawn the recording cargo.
#[test]
fn control_characters_in_cargo_paths_are_refused_before_cargo_runs() {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let marker = base.join("cargo-ran");
    let toolchain = recording_toolchain(&base, &marker);
    let run = |name: &str, work: Option<&str>, target: Option<&str>| {
        let root = base.join(name);
        let cache = root.join("cache");
        let mut config = FunctionBuildConfig::with_toolchain(&cache, toolchain.clone());
        config.registry_source = real_cargo_home();
        if let Some(w) = work {
            config.work_dir = root.join(w);
        }
        if let Some(t) = target {
            config.target_dir = root.join(t);
        }
        build_function_with_config(ECHO, &SourceGate::default(), &cache, &config)
    };
    // Control: the recording cargo runs for plain paths (and fails the build).
    match run("control", None, None) {
        Err(HostError::GuestBuild(_)) => {}
        other => panic!("control: expected GuestBuild, got {other:?}"),
    }
    assert!(marker.exists(), "control: cargo did not run");
    std::fs::remove_file(&marker).unwrap();
    for bad in ["\u{1f}", "\n"] {
        let cases = [
            ("work directory", Some(format!("w{bad}--emit=link=x")), None),
            ("target directory", None, Some(format!("t{bad}y"))),
        ];
        for (which, work, target) in cases {
            match run(
                &format!("case-{}-{}", bad.escape_default(), which.len()),
                work.as_deref(),
                target.as_deref(),
            ) {
                Err(e @ HostError::UnsafeBuildPath { .. }) => {
                    let HostError::UnsafeBuildPath { which: w } = &e else {
                        unreachable!()
                    };
                    assert_eq!(*w, which, "{bad:?}");
                    let text = e.to_string();
                    assert!(text.contains(which), "{text}");
                    assert!(
                        !text.contains(bad),
                        "the message carries the raw path: {text:?}"
                    );
                }
                other => panic!("{which} {bad:?}: expected UnsafeBuildPath, got {other:?}"),
            }
            assert!(!marker.exists(), "{which} {bad:?}: cargo was spawned");
        }
    }
}

/// F1: `build_guest` (shares `cargo_command`) refuses the same paths before spawning cargo.
#[test]
fn build_guest_refuses_control_characters_in_its_paths() {
    let dir = private_tempdir();
    let manifest = super::workspace_root().join("guests/Cargo.toml");
    for bad in ["\u{1f}", "\n"] {
        let target = dir.path().join(format!("t{bad}y"));
        match build_guest(&manifest, "echo", &target, &BuildOptions::default()) {
            Err(HostError::UnsafeBuildPath { which }) => assert_eq!(which, "target directory"),
            other => panic!("{bad:?}: expected UnsafeBuildPath, got {other:?}"),
        }
    }
}

/// G1 (D55, D52 c): `cache_dir` is checked on an open handle and the component is written
/// through that handle, so re-pointing the `cache_dir` path during the build (to a fresh
/// directory or a symlink) cannot receive it: it lands `0600` in the checked directory, and
/// `BuiltComponent::path` is still `cache_dir.join(<name>)` as passed.
#[test]
fn component_lands_in_the_checked_cache_dir_despite_a_swap() {
    for swap_to_symlink in [false, true] {
        let dir = private_tempdir();
        let base = dir.path().canonicalize().unwrap();
        let cache = base.join("cache");
        let checked = base.join("checked");
        let decoy = base.join("decoy");
        private_dir_all(&decoy);
        let mut config = FunctionBuildConfig::new(&base.join("cfg"));
        config.registry_source = real_cargo_home();
        let swapper = Fake(|_: &BuildJob<'_>| {
            std::fs::rename(&cache, &checked).unwrap();
            if swap_to_symlink {
                std::os::unix::fs::symlink(&decoy, &cache).unwrap();
            } else {
                private_dir_all(&cache);
            }
        });
        let built =
            build_component_with(ECHO, &SourceGate::default(), &cache, &config, &swapper).unwrap();
        let name = format!("{}.wasm", hex::encode(Sha256::digest(ECHO)));
        assert_eq!(built.path, cache.join(&name));
        assert_eq!(std::fs::read(checked.join(&name)).unwrap(), b"COMPONENT");
        assert_eq!(super::function::mode_of(&checked.join(&name)), 0o600);
        let landed: Vec<_> = std::fs::read_dir(&checked)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(landed, [std::ffi::OsString::from(&name)], "temp file left");
        assert_eq!(std::fs::read_dir(&decoy).unwrap().count(), 0);
        if !swap_to_symlink {
            assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
        }
    }
}

/// G1: a failed final rename (a directory sits at the component's name) leaves no temp file.
#[test]
fn failed_component_write_leaves_no_temp_file() {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let cache = base.join("cache");
    let name = format!("{}.wasm", hex::encode(Sha256::digest(ECHO)));
    private_dir_all(&cache.join(&name).join("occupied"));
    let mut config = FunctionBuildConfig::new(&base.join("cfg"));
    config.registry_source = real_cargo_home();
    match build_component_with(ECHO, &SourceGate::default(), &cache, &config, &fake()) {
        Err(HostError::Io { path, .. }) => assert_eq!(path, cache.join(&name)),
        other => panic!("expected Io, got {other:?}"),
    }
    let left: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, [std::ffi::OsString::from(&name)]);
}

/// F1 (Codex m5): the check runs on what `prepare` hands cargo after canonicalising, not on
/// the spelling a caller gave. A clean target path whose symlinked ancestor canonicalises into
/// a directory named with U+001F is refused before the recording cargo runs; control: the
/// same job with a plain target runs it.
#[test]
fn cargo_builder_checks_the_canonical_paths() {
    use crate::function_build::CargoBuilder;
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let marker = base.join("cargo-ran");
    let toolchain = recording_toolchain(&base, &marker);
    let work = base.join("work");
    private_dir_all(&work);
    let manifest = work.join("Cargo.toml");
    std::fs::write(&manifest, "").unwrap();
    let options = BuildOptions::default();
    let run = |target: &Path| {
        CargoBuilder.build(&BuildJob {
            manifest: &manifest,
            package: "cache-fn",
            target_dir: target,
            toolchain: &toolchain,
            cargo_home: &work,
            work_dir: &work,
            cache_dir: &work,
            options: &options,
        })
    };
    assert!(matches!(
        run(&base.join("plain")),
        Err(HostError::GuestBuild(_))
    ));
    assert!(marker.exists(), "control: cargo did not run");
    std::fs::remove_file(&marker).unwrap();
    private_dir_all(&base.join("t\u{1f}y"));
    std::os::unix::fs::symlink(base.join("t\u{1f}y"), base.join("clean")).unwrap();
    let clean = base.join("clean/target");
    assert!(!clean.as_os_str().as_encoded_bytes().contains(&0x1f));
    match run(&clean) {
        Err(HostError::UnsafeBuildPath { which }) => assert_eq!(which, "target directory"),
        other => panic!("expected UnsafeBuildPath, got {other:?}"),
    }
    assert!(!marker.exists(), "cargo was spawned");
}

/// F1 / triage 11: the check reads the built command back, so a value added to it anywhere
/// (an argument, an environment variable, the program) is checked without a list to update.
#[test]
fn every_value_of_the_cargo_command_is_checked() {
    use crate::function_build::check_command;
    let clean = || {
        let mut cmd = std::process::Command::new("/bin/cargo");
        cmd.arg("build").env("CARGO_HOME", "/h");
        cmd
    };
    check_command(&clean()).unwrap();
    let mut env = clean();
    env.env("SOMETHING_NEW", "a\u{1f}b");
    let mut arg = clean();
    arg.arg("--manifest-path").arg("/m\n");
    let mut later = clean();
    later.arg("--new-flag").arg("x\u{7f}");
    let program = std::process::Command::new("/bin/car\u{1f}go");
    for (cmd, which) in [
        (env, "environment"),
        (arg, "manifest"),
        (later, "argument"),
        (program, "cargo"),
    ] {
        match check_command(&cmd) {
            Err(HostError::UnsafeBuildPath { which: w }) => assert_eq!(w, which),
            other => panic!("{which}: expected UnsafeBuildPath, got {other:?}"),
        }
    }
}

/// F1 / reviewer-tests L5: `build_guest` refuses before spawning cargo: a recording `cargo`
/// first on the inherited `PATH` never runs for a target with a control character; control:
/// it runs for a plain target.
#[test]
fn build_guest_refuses_before_cargo_runs() {
    use crate::guest_build::build_guest_with;
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let marker = base.join("cargo-ran");
    let bin = base.join("bin");
    script(
        &bin.join("cargo"),
        &format!(": > '{}'\nexit 1\n", marker.display()),
    );
    let manifest = super::workspace_root().join("guests/Cargo.toml");
    let path = bin.clone().into_os_string();
    let lookup = |k: &str| (k == "PATH").then(|| path.clone());
    let options = BuildOptions::default();
    let r = build_guest_with(&manifest, "echo", &base.join("plain"), &options, lookup);
    assert!(matches!(r, Err(HostError::GuestBuild(_))), "{r:?}");
    assert!(marker.exists(), "control: the recording cargo did not run");
    std::fs::remove_file(&marker).unwrap();
    for bad in ["\u{1f}", "\n"] {
        let target = base.join(format!("t{bad}y"));
        match build_guest_with(&manifest, "echo", &target, &options, lookup) {
            Err(HostError::UnsafeBuildPath { which }) => assert_eq!(which, "target directory"),
            other => panic!("{bad:?}: expected UnsafeBuildPath, got {other:?}"),
        }
        assert!(!marker.exists(), "{bad:?}: cargo was spawned");
    }
}

/// An open handle on the private directory `dir`.
fn dir_handle(dir: &Path) -> std::os::fd::OwnedFd {
    use rustix::fs::{Mode, OFlags};
    rustix::fs::open(dir, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap()
}

/// Triage 8 (rust review minor 2, Codex m2): a temp name taken by an earlier, killed write
/// (same pid and counter) is left alone and the next name tried; the write succeeds. When
/// every attempt collides, the error names a temp file, not the component.
#[test]
fn temp_name_collisions_retry_and_never_touch_the_entry() {
    use crate::function_build::write_at;
    use std::sync::atomic::AtomicU64;
    let dir = private_tempdir();
    let cache = dir.path().canonicalize().unwrap().join("cache");
    private_dir_all(&cache);
    let handle = dir_handle(&cache);
    let pid = std::process::id();
    let temp = |n: u64| cache.join(format!(".c.wasm.{pid}.{n}.tmp"));
    for n in 0..3 {
        std::fs::write(temp(n), format!("left {n}")).unwrap();
    }
    write_at(&handle, &cache, "c.wasm", b"BYTES", &AtomicU64::new(0)).unwrap();
    assert_eq!(std::fs::read(cache.join("c.wasm")).unwrap(), b"BYTES");
    for n in 0..3 {
        assert_eq!(
            std::fs::read(temp(n)).unwrap(),
            format!("left {n}").as_bytes()
        );
    }
    assert!(!temp(3).exists(), "the used temp file is renamed away");
    for n in 0..64 {
        std::fs::write(cache.join(format!(".d.wasm.{pid}.{}.tmp", 100 + n)), "x").unwrap();
    }
    match write_at(&handle, &cache, "d.wasm", b"B", &AtomicU64::new(100)) {
        Err(HostError::Io { path, source }) => {
            assert_eq!(source.kind(), std::io::ErrorKind::AlreadyExists);
            assert_eq!(path.parent(), Some(cache.as_path()));
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            assert!(
                name.starts_with(".d.wasm.") && name.rsplit('.').next() == Some("tmp"),
                "{name}"
            );
        }
        other => panic!("expected Io, got {other:?}"),
    }
    assert!(!cache.join("d.wasm").exists());
}

/// reviewer-tests L3: the temp file is never written through a symlink planted under its name:
/// the symlinks are skipped like any taken name, their targets are untouched, and the
/// component is a regular file.
#[test]
fn component_temp_file_is_never_written_through_a_symlink() {
    use crate::function_build::write_at;
    use std::sync::atomic::AtomicU64;
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let cache = base.join("cache");
    private_dir_all(&cache);
    let decoy = base.join("decoy");
    std::fs::write(&decoy, b"decoy").unwrap();
    let pid = std::process::id();
    let temp = |n: u64| cache.join(format!(".c.wasm.{pid}.{n}.tmp"));
    for n in 0..2 {
        std::os::unix::fs::symlink(&decoy, temp(n)).unwrap();
    }
    std::os::unix::fs::symlink(base.join("dangling"), temp(2)).unwrap();
    let handle = dir_handle(&cache);
    write_at(&handle, &cache, "c.wasm", b"BYTES", &AtomicU64::new(0)).unwrap();
    assert_eq!(std::fs::read(&decoy).unwrap(), b"decoy");
    assert!(!base.join("dangling").exists());
    let landed = std::fs::symlink_metadata(cache.join("c.wasm")).unwrap();
    assert!(landed.is_file());
    assert_eq!(std::fs::read(cache.join("c.wasm")).unwrap(), b"BYTES");
}

/// Triage 9 (Codex m3): the component is exactly `0600` even under a umask that masks the
/// owner's bits (creation alone would give `0400`). The umask is process-wide, so this runs
/// only where each test has a process of its own (nextest).
#[test]
fn component_is_0600_under_an_owner_masking_umask() {
    use crate::function_build::write_at;
    use std::sync::atomic::AtomicU64;
    if std::env::var_os("NEXTEST_EXECUTION_MODE").as_deref() != Some("process-per-test".as_ref()) {
        eprintln!("skipped: needs nextest's process-per-test mode");
        return;
    }
    let dir = private_tempdir();
    let cache = dir.path().canonicalize().unwrap().join("cache");
    private_dir_all(&cache);
    let handle = dir_handle(&cache);
    let old = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o277));
    let written = write_at(&handle, &cache, "c.wasm", b"BYTES", &AtomicU64::new(0));
    let control = cache.join("control");
    let made = std::fs::File::create(&control);
    rustix::process::umask(old);
    written.unwrap();
    made.unwrap();
    assert_eq!(
        super::function::mode_of(&control),
        0o400,
        "control: the umask masks"
    );
    assert_eq!(super::function::mode_of(&cache.join("c.wasm")), 0o600);
    assert_eq!(std::fs::read(cache.join("c.wasm")).unwrap(), b"BYTES");
}

/// reviewer-tests L4: the cache-directory handle, open while cargo runs, is not inherited by
/// cargo (`O_CLOEXEC`). The fake `cargo` lists the directories among its open descriptors by
/// inode. Binding on Linux, where std does not close inherited descriptors; on macOS std's
/// `posix_spawn` closes them anyway.
#[test]
fn cache_dir_handle_is_not_inherited_by_cargo() {
    use std::os::unix::fs::MetadataExt as _;
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let fds = base.join("fds");
    let s = fake_sysroot(&base.join("sys"), PINNED_TOOLCHAIN, PINNED_TOOLCHAIN, true);
    let body = format!(
        "if [ \"$1\" = -V ]; then echo 'cargo {PINNED_TOOLCHAIN} (0000000 2026-01-01)'; exit 0; fi\n\
         for f in /dev/fd/*; do if [ -d \"$f\" ]; then ls -idL \"$f\" >> '{0}'; fi; done\n\
         : >> '{0}'\nexit 1\n",
        fds.display()
    );
    script(&s.join("bin/cargo"), &body);
    let cc = base.join("cc-bin");
    script(&cc.join("cc"), "exit 1\n");
    let toolchain = Toolchain::from_parts(&s, &cc).unwrap();
    let cache = base.join("cache");
    let mut config = FunctionBuildConfig::with_toolchain(&cache, toolchain);
    config.registry_source = real_cargo_home();
    let _ = build_function_with_config(ECHO, &SourceGate::default(), &cache, &config);
    let seen = std::fs::read_to_string(&fds).expect("the fake cargo did not run");
    let ino = std::fs::metadata(&cache).unwrap().ino().to_string();
    let leaked: Vec<&str> = seen
        .lines()
        .filter(|l| l.split_whitespace().next() == Some(ino.as_str()))
        .collect();
    assert!(
        leaked.is_empty(),
        "cargo inherited the cache-dir handle: {leaked:?}"
    );
}

/// Writes a sparse `.wasm` of the given length as cargo's output.
struct SizedWasm(u64);

impl Builder for SizedWasm {
    fn build(&self, job: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        let wasm = job.target_dir.join("sized.wasm");
        std::fs::File::create(&wasm)
            .unwrap()
            .set_len(self.0)
            .unwrap();
        Ok(wasm)
    }
}

/// E4 (manager, 2026-11-23): generated components are capped at 4 MiB by default
/// (`FunctionBuildConfig::max_wasm_bytes`), checked on the `.wasm` before it is read, so
/// before anything compiles it; at the cap it is accepted. The stored-component cap
/// (`HostConfig::max_component_bytes`) stays 16 MiB.
#[test]
fn built_wasm_over_4_mib_is_refused_before_it_is_read() {
    let dir = private_tempdir();
    let base = dir.path().canonicalize().unwrap();
    let (cache, config) = private_config(&base, &real_cargo_home());
    assert_eq!(config.max_wasm_bytes, 4 << 20);
    assert_eq!(crate::HostConfig::default().max_component_bytes, 16 << 20);
    let gate = SourceGate::default();
    let over = SizedWasm((4 << 20) + 1);
    match build_component_with(ECHO, &gate, &cache, &config, &over) {
        Err(HostError::BuildOutputTooLarge { what, size, max }) => {
            assert_eq!((what, size, max), ("component", (4 << 20) + 1, 4 << 20));
        }
        other => panic!("expected BuildOutputTooLarge, got {other:?}"),
    }
    let names: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, [".build"], "nothing written to the cache");
    let built = build_component_with(ECHO, &gate, &cache, &config, &SizedWasm(4 << 20)).unwrap();
    assert_eq!(built.bytes.len(), 4 << 20);
}

/// F1 / reviewer-tests L-R2-2: the error names the role of each value the cargo command
/// carries (`--config`, `CARGO_HOME`, `RUSTC`, `PATH`, the work and target directories), and a
/// control character in an environment key is refused too.
#[test]
fn check_command_names_every_role() {
    use crate::function_build::check_command;
    for (key, role) in [
        ("CARGO_ENCODED_RUSTFLAGS", "work directory"),
        ("CARGO_TARGET_DIR", "target directory"),
        ("CARGO_BUILD_BUILD_DIR", "target directory"),
        ("CARGO_HOME", "CARGO_HOME"),
        ("RUSTC", "rustc"),
        ("PATH", "PATH"),
    ] {
        let mut cmd = std::process::Command::new("/bin/cargo");
        cmd.env(key, "a\u{1f}b");
        match check_command(&cmd) {
            Err(HostError::UnsafeBuildPath { which }) => assert_eq!(which, role, "{key}"),
            other => panic!("{key}: got {other:?}"),
        }
    }
    let mut cmd = std::process::Command::new("/bin/cargo");
    cmd.arg("--config").arg("x\u{1f}");
    match check_command(&cmd) {
        Err(HostError::UnsafeBuildPath { which }) => {
            assert_eq!(which, "cargo --config value (wasm linker)");
        }
        other => panic!("--config: got {other:?}"),
    }
    let mut cmd = std::process::Command::new("/bin/cargo");
    cmd.env("A\u{1f}B", "clean");
    assert!(matches!(
        check_command(&cmd),
        Err(HostError::UnsafeBuildPath {
            which: "environment"
        })
    ));
}
