//! Tests for the host skeleton. Guests are built from `guests/` into `<workspace>/target/guests`
//! with [`build_guest`] (offline; `scripts/gate` pre-fetches the guest dependencies).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use wasmtime::component::{Component, Linker};
use wasmtime::{Store, Trap};

use crate::guest_build::build_guest;
use crate::module::forbidden_imports;
use crate::{ALLOWED_WASI_INTERFACES, CacheModule, HostConfig, HostEngine, HostError};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Builds `package` from `guests/` once per process and returns the component bytes.
fn guest(package: &str) -> Vec<u8> {
    static BUILT: OnceLock<Mutex<BTreeMap<String, PathBuf>>> = OnceLock::new();
    let built = BUILT.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut built = built.lock().unwrap();
    let path = built.entry(package.to_owned()).or_insert_with(|| {
        let root = workspace_root();
        build_guest(
            &root.join("guests/Cargo.toml"),
            package,
            &root.join("target/guests"),
        )
        .unwrap_or_else(|e| panic!("building guest {package}: {e}"))
    });
    std::fs::read(path).unwrap()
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

fn assert_forbidden(package: &str, prefix: &str) {
    match compile_err(&guest(package)) {
        HostError::ForbiddenImport { name } => {
            assert!(name.starts_with(prefix), "{package}: {name} !~ {prefix}");
        }
        e => panic!("{package}: expected ForbiddenImport, got {e:?}"),
    }
}

#[test]
fn compile_accepts_echo_guest() {
    let wasm = guest("echo");
    let module = CacheModule::compile(&engine(), &wasm).unwrap();
    assert_eq!(module.digest().len(), 64);
    let again = CacheModule::compile(&engine(), &wasm).unwrap();
    assert_eq!(module.digest(), again.digest());
}

#[test]
fn compile_rejects_fs_guest() {
    // `wasi:filesystem/types` depends on `wasi:clocks/wall-clock`, which sorts first, so the
    // error names the clock; the filesystem imports are in the full forbidden list.
    assert_forbidden("forbidden-fs", "wasi:clocks/wall-clock@");
    let engine = engine();
    let component = Component::from_binary(engine.engine(), &guest("forbidden-fs")).unwrap();
    let forbidden = forbidden_imports(&engine, &component);
    assert_eq!(
        forbidden,
        [
            "wasi:clocks/wall-clock@0.2.12",
            "wasi:filesystem/preopens@0.2.12",
            "wasi:filesystem/types@0.2.12",
        ]
    );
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
    let mut expected: Vec<String> = ALLOWED_WASI_INTERFACES.map(str::to_owned).to_vec();
    expected.push("arc:cache/host".to_owned());
    expected.sort();
    assert_eq!(names, expected);
}

#[test]
fn compile_rejects_net_guest() {
    assert_forbidden("forbidden-net", "wasi:sockets/");
}

#[test]
fn compile_rejects_random_guest() {
    assert_forbidden("forbidden-random", "wasi:random/");
}

#[test]
fn compile_rejects_wallclock_guest() {
    assert_forbidden("forbidden-wallclock", "wasi:clocks/wall-clock@");
}

#[test]
fn allowlist_matches_name_and_version_prefix() {
    use crate::module::import_allowed;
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
fn compile_rejects_bad_exports() {
    let wrong_sig = r#"(component
        (core module $m (func (export "run") (result i32) i32.const 0))
        (core instance $i (instantiate $m))
        (func (export "run") (result u32) (canon lift (core func $i "run"))))"#;
    let no_run = "(component)";
    let extra = r#"(component
        (core module $m (func (export "f")))
        (core instance $i (instantiate $m))
        (func (export "other") (canon lift (core func $i "f"))))"#;
    for wat in [wrong_sig, no_run, extra] {
        match compile_err(&wat::parse_str(wat).unwrap()) {
            HostError::BadExports(_) => {}
            e => panic!("expected BadExports, got {e:?}"),
        }
    }
}

#[test]
fn compile_rejects_garbage_bytes() {
    let garbage = b"\0asmSECRET-GARBAGE-BYTES-1234";
    match compile_err(garbage) {
        HostError::Compile(msg) => {
            assert!(!msg.contains("SECRET"), "message leaks input: {msg}");
            assert!(!msg.contains("1234"), "message leaks input: {msg}");
        }
        e => panic!("expected Compile, got {e:?}"),
    }
}

#[test]
fn compile_rejects_core_module() {
    // Disabled proposals reject at compile time too: a core module is not a component.
    let wasm = wat::parse_str("(module)").unwrap();
    assert!(matches!(compile_err(&wasm), HostError::Compile(_)));
}

#[test]
fn engine_rejects_disabled_proposal() {
    // memory64 is off (see `HostEngine`), so a component using it does not compile.
    let wat = "(component (core module (memory i64 1)))";
    assert!(matches!(
        compile_err(&wat::parse_str(wat).unwrap()),
        HostError::Compile(_)
    ));
}

#[test]
fn build_guest_unknown_package_errors() {
    let root = workspace_root();
    let err = build_guest(
        &root.join("guests/Cargo.toml"),
        "no-such-guest",
        &root.join("target/guests"),
    )
    .unwrap_err();
    match err {
        HostError::GuestBuild(msg) => assert!(msg.contains("no-such-guest"), "{msg}"),
        e => panic!("expected GuestBuild, got {e:?}"),
    }
}

#[test]
fn build_guest_rejects_bad_package_name() {
    let root = workspace_root();
    let err = build_guest(
        &root.join("guests/Cargo.toml"),
        "--locked",
        &root.join("target/guests"),
    )
    .unwrap_err();
    assert!(matches!(err, HostError::GuestBuild(_)), "{err:?}");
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
