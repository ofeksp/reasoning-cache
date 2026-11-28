//! Tests for the host skeleton. Guests are built from `guests/` into `<workspace>/target/guests`
//! with [`build_guest`] (offline; `scripts/gate` pre-fetches the guest dependencies), once per
//! test run and under a cross-process lock (`tests::fixture`), so these tests run in parallel.

mod budgets;
mod build;
mod build_env;
mod calibration;
mod dispatch;
mod embed_bounds;
mod fixture;
mod fixture_lock;
mod function;
mod invoke;
mod isolation;
mod limits;
#[cfg(feature = "llm")]
mod llm;
mod opt_profile;
pub(crate) mod overflow;
mod per_source;
mod precheck;
mod primitives;
mod proposals;
mod reservation;
mod staging;
mod toolchain;
mod watchdog;

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use wasmtime::component::{Component, Linker};
use wasmtime::{Store, Trap};

use crate::module::{ALLOWED_WASI_INTERFACES, forbidden_imports, import_allowed};
use crate::{BuildOptions, CacheModule, HostConfig, HostEngine, HostError, build_guest};

/// Serialises the CPU- and memory-heavy tests (real cold builds, memory hogs, the CPU-limit
/// test) across nextest's test processes, so their wall-clock bounds hold when the whole suite
/// runs. Released on drop. Not re-entrant; the child processes those tests start never take it.
fn heavy_lock() -> std::fs::File {
    let path = workspace_root().join("target/arc-host-heavy-tests.lock");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .unwrap();
    file.lock().unwrap();
    file
}

/// A temporary directory created `0700` whatever the process umask: under `umask 002`
/// (Ubuntu's default) `tempfile::tempdir()` makes it `0775`, which the owner/mode checks of the
/// toolchain and of `build_function`'s directories refuse.
fn private_tempdir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

/// `create_dir_all` whose created directories are `0700` whatever the process umask.
fn private_dir_all(path: &Path) {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .unwrap();
}

/// Writes `contents` to `path` (mode `0644` whatever the process umask), creating missing
/// parents `0700`.
fn write_private(path: &Path, contents: impl AsRef<[u8]>) {
    use std::os::unix::fs::PermissionsExt as _;
    private_dir_all(path.parent().unwrap());
    std::fs::write(path, contents).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).unwrap();
}

/// The helpers above create `0700` directories and `0644` files even under `umask 002`.
/// Changing the umask is process-wide, so this runs only where each test has a process of its
/// own (nextest); under `cargo test` it would race the other tests' directory creation.
#[test]
fn private_helpers_ignore_the_umask() {
    use std::os::unix::fs::PermissionsExt as _;
    if std::env::var_os("NEXTEST_EXECUTION_MODE").as_deref() != Some("process-per-test".as_ref()) {
        eprintln!("skipped: needs nextest's process-per-test mode");
        return;
    }
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let old = rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o002));
    let dir = private_tempdir();
    let nested = dir.path().join("a/b");
    private_dir_all(&nested);
    let file = dir.path().join("c/d/f");
    write_private(&file, "x");
    // Control: plain creation under the same umask is group writable.
    let plain = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("plain")).unwrap();
    rustix::process::umask(old);
    assert_eq!(mode(&dir.path().join("plain")), 0o775, "control");
    assert_eq!(mode(plain.path()), 0o775, "control");
    for d in [
        dir.path(),
        &dir.path().join("a"),
        &nested,
        &dir.path().join("c/d"),
    ] {
        assert_eq!(mode(d), 0o700, "{}", d.display());
    }
    assert_eq!(mode(&file), 0o644);
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A workspace file (path relative to the root) parsed as TOML; a failure names the file.
fn workspace_toml(path: &str) -> toml::Table {
    let text = std::fs::read_to_string(workspace_root().join(path));
    toml::from_str(&text.unwrap_or_else(|e| panic!("{path}: {e}")))
        .unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The shared fixture target directory (`tests::fixture` guards it).
fn shared_guest_target() -> PathBuf {
    workspace_root().join("target/guests")
}

/// Builds `package` from `guests/` once per test run and returns the component bytes.
fn guest(package: &str) -> Vec<u8> {
    let manifest = workspace_root().join("guests/Cargo.toml");
    fixture::fixture_in(
        &shared_guest_target(),
        package,
        fixture::run_id(),
        |package, target| build_guest(&manifest, package, target, &BuildOptions::default()),
    )
}

fn engine() -> HostEngine {
    HostEngine::new(&HostConfig::default()).unwrap()
}

fn compile_err(wasm: &[u8]) -> HostError {
    match CacheModule::compile(&engine(), wasm) {
        Ok(_) => panic!("expected the component to be rejected"),
        Err(e) => e,
    }
}

fn assert_forbidden(package: &str, expected: &str) {
    match compile_err(&guest(package)) {
        HostError::ForbiddenImport { name } => assert_eq!(name, expected, "{package}"),
        e => panic!("{package}: expected ForbiddenImport, got {e:?}"),
    }
}

/// A core module exporting `run: () -> i32` and a memory, lifted with `ty` (WAT component
/// function type, e.g. `(result string)`), plus `extra` component items.
fn lifted_run(ty: &str, core_sig: &str, extra: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(component
            (core module $m
                (memory (export "mem") 1)
                (func (export "run") {core_sig} unreachable))
            (core instance $i (instantiate $m))
            (alias core export $i "mem" (core memory $mem))
            (func (export "run") {ty} (canon lift (core func $i "run") (memory $mem)))
            {extra})"#
    ))
    .unwrap()
}

/// The correct `run: func() -> result<_, string>`, hand-written.
fn good_run_wat() -> Vec<u8> {
    lifted_run("(result (result (error string)))", "(result i32)", "")
}

#[test]
fn compile_accepts_echo_guest() {
    let wasm = guest("echo");
    let module = CacheModule::compile(&engine(), &wasm).unwrap();
    let expected: [u8; 32] = Sha256::digest(&wasm).into();
    assert_eq!(module.digest().0, expected);
    assert_eq!(module.digest().to_string(), hex::encode(expected));
}

#[test]
fn digest_differs_between_components() {
    let echo = CacheModule::compile(&engine(), &guest("echo")).unwrap();
    let wat = good_run_wat();
    let hand = CacheModule::compile(&engine(), &wat).unwrap();
    assert_eq!(hand.digest().0, <[u8; 32]>::from(Sha256::digest(&wat)));
    assert_ne!(echo.digest(), hand.digest());
}

#[test]
fn compile_rejects_fs_guest() {
    // `wasi:filesystem/types` depends on `wasi:clocks/wall-clock`, which sorts first, so the
    // error names the clock; the filesystem imports are in the full forbidden list.
    assert_forbidden("forbidden-fs", "wasi:clocks/wall-clock@0.2.12");
    let engine = engine();
    let component = Component::from_binary(engine.engine(), &guest("forbidden-fs")).unwrap();
    assert_eq!(
        forbidden_imports(&engine, &component),
        [
            "wasi:clocks/wall-clock@0.2.12",
            "wasi:filesystem/preopens@0.2.12",
            "wasi:filesystem/types@0.2.12",
        ]
    );
}

#[test]
fn compile_rejects_net_guest() {
    assert_forbidden("forbidden-net", "wasi:sockets/instance-network@0.2.12");
}

#[test]
fn compile_rejects_random_guest() {
    assert_forbidden("forbidden-random", "wasi:random/insecure-seed@0.2.12");
}

#[test]
fn compile_rejects_wallclock_guest() {
    assert_forbidden("forbidden-wallclock", "wasi:clocks/wall-clock@0.2.12");
}

#[test]
fn echo_imports_exactly_the_allowlist() {
    let engine = engine();
    let component = Component::from_binary(engine.engine(), &guest("echo")).unwrap();
    let mut names: Vec<String> = component
        .component_type()
        .imports(engine.engine())
        .map(|(n, _)| n.split_once('@').unwrap().0.to_owned())
        .collect();
    names.sort();
    let mut expected: Vec<String> = ALLOWED_WASI_INTERFACES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    expected.push("arc:cache/host".to_owned());
    expected.sort();
    assert_eq!(names, expected);
}

#[test]
fn allowlist_matches_name_and_version_prefix() {
    assert!(import_allowed("arc:cache/host@0.1.0"));
    assert!(import_allowed("wasi:io/poll@0.2.12"));
    assert!(import_allowed("wasi:cli/terminal-stderr@0.2.0"));
    for name in [
        "arc:cache/host",
        "arc:cache/host@0.1.1",
        "arc:cache/other@0.1.0",
        "wasi:io/poll",
        "wasi:io/poll@0.3.0",
        "wasi:io/poll@0.2.",
        "wasi:io/poll@0.2.1-rc",
        "wasi:io/poll@0.2.12x",
        "wasi:io/polling@0.2.12",
        "wasi:clocks/wall-clock@0.2.12",
        "wasi:random/random@0.2.12",
        "xwasi:io/poll@0.2.12",
    ] {
        assert!(!import_allowed(name), "{name} must be rejected");
    }
}

#[test]
fn compile_rejects_unknown_import_kind_mismatch() {
    // An allow-listed name imported as a function rather than an instance.
    let wat = r#"(component (import "wasi:io/poll@0.2.12" (func)))"#;
    match compile_err(&wat::parse_str(wat).unwrap()) {
        HostError::ForbiddenImport { name } => assert_eq!(name, "wasi:io/poll@0.2.12"),
        e => panic!("expected ForbiddenImport, got {e:?}"),
    }
}

#[test]
fn compile_accepts_hand_written_run() {
    // Positive control for the WAT shapes in `compile_rejects_bad_exports`.
    CacheModule::compile(&engine(), &good_run_wat()).unwrap();
}

#[test]
fn compile_rejects_bad_exports() {
    let other = r#"(func (export "other") (result (result (error string)))
        (canon lift (core func $i "run") (memory $mem)))"#;
    let cases: [(&str, Vec<u8>); 7] = [
        (
            "run(x: u32) -> result<_, string>",
            lifted_run(
                r#"(param "x" u32) (result (result (error string)))"#,
                "(param i32) (result i32)",
                "",
            ),
        ),
        (
            "run() -> result<_, u32>",
            lifted_run("(result (result (error u32)))", "(result i32)", ""),
        ),
        (
            "run() -> result<u32, string>",
            lifted_run("(result (result u32 (error string)))", "(result i32)", ""),
        ),
        ("run() without result", lifted_run("", "", "")),
        (
            "run() -> string",
            lifted_run("(result string)", "(result i32)", ""),
        ),
        (
            "run plus an extra export",
            lifted_run("(result (result (error string)))", "(result i32)", other),
        ),
        ("no run", wat::parse_str("(component)").unwrap()),
    ];
    for (what, wasm) in cases {
        match compile_err(&wasm) {
            HostError::BadExports(_) => {}
            e => panic!("{what}: expected BadExports, got {e:?}"),
        }
    }
}

#[test]
fn compile_rejects_garbage_bytes() {
    // Underscores make it an invalid component-model name, so it cannot be echoed as an import
    // name (valid names are echoed, capped: `forbidden_import_name_is_capped`).
    const MARKER: &str = "arc_leak_marker_7f3a";
    let mut garbage = b"\0asm\x0d\0\x01\0".to_vec(); // valid component header
    garbage.extend_from_slice(MARKER.as_bytes());
    // A valid header whose import name is not a valid component-model name.
    let bad_name = wat::parse_str(format!(r#"(component (import "{MARKER}" (func)))"#)).unwrap();
    // A custom section carrying the marker inside an otherwise broken component.
    let custom = wat::parse_str(format!(
        r#"(component (@custom "{MARKER}" "{MARKER}") (core module (func (export "f") (result i32))))"#
    ))
    .unwrap();
    for wasm in [garbage, bad_name, custom] {
        let err = compile_err(&wasm);
        assert!(matches!(err, HostError::InvalidComponent), "{err:?}");
        for text in [err.to_string(), format!("{err:?}"), format!("{err:#?}")] {
            assert!(!text.contains(MARKER), "error leaks input: {text}");
        }
    }
}

#[test]
fn forbidden_import_name_is_capped() {
    let long = format!("a{}", "-b".repeat(300));
    let wasm = wat::parse_str(format!(r#"(component (import "{long}" (instance)))"#)).unwrap();
    match compile_err(&wasm) {
        HostError::ForbiddenImport { name } => {
            assert!(name.len() <= 256 + "…[truncated]".len(), "{}", name.len());
            assert!(name.ends_with("…[truncated]"), "{name}");
            assert!(long.starts_with(name.trim_end_matches("…[truncated]")));
        }
        e => panic!("expected ForbiddenImport, got {e:?}"),
    }
}

#[test]
fn compile_rejects_oversized_component() {
    let wasm = good_run_wat();
    let mut config = HostConfig::default();
    assert_eq!(config.max_component_bytes, 16 * 1024 * 1024);
    config.max_component_bytes = wasm.len() - 1;
    let small = HostEngine::new(&config).unwrap();
    match CacheModule::compile(&small, &wasm) {
        Err(HostError::ComponentTooLarge { size, max }) => {
            assert_eq!((size, max), (wasm.len(), wasm.len() - 1));
        }
        other => panic!("expected ComponentTooLarge, got {other:?}"),
    }
    config.max_component_bytes = wasm.len();
    CacheModule::compile(&HostEngine::new(&config).unwrap(), &wasm).unwrap();
}

#[test]
fn compile_rejects_core_module() {
    let wasm = wat::parse_str("(module)").unwrap();
    assert!(matches!(compile_err(&wasm), HostError::InvalidComponent));
}

#[test]
fn engine_has_fuel_and_epoch() {
    let engine = engine();
    let module = CacheModule::compile(&engine, &guest("echo")).unwrap();
    let mut linker = Linker::<()>::new(engine.engine());
    linker
        .define_unknown_imports_as_traps(module.component())
        .unwrap();

    // Fuel: a fresh store has none, so the first guest instruction traps.
    let mut store = Store::new(engine.engine(), ());
    store.set_epoch_deadline(u64::MAX / 2);
    let err = linker
        .instantiate(&mut store, module.component())
        .and_then(|i| {
            let run = i.get_typed_func::<(), (Result<(), String>,)>(&mut store, "run")?;
            run.call(&mut store, ())
        })
        .unwrap_err();
    assert_eq!(
        err.downcast_ref::<Trap>(),
        Some(&Trap::OutOfFuel),
        "{err:?}"
    );

    // Epoch: with fuel, a deadline already reached interrupts the guest.
    let mut store = Store::new(engine.engine(), ());
    store.set_fuel(u64::MAX).unwrap();
    store.set_epoch_deadline(1);
    engine.engine().increment_epoch();
    let err = linker
        .instantiate(&mut store, module.component())
        .and_then(|i| {
            let run = i.get_typed_func::<(), (Result<(), String>,)>(&mut store, "run")?;
            run.call(&mut store, ())
        })
        .unwrap_err();
    assert_eq!(
        err.downcast_ref::<Trap>(),
        Some(&Trap::Interrupt),
        "{err:?}"
    );
}
