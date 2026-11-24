//! Live-run guards (M4/16 B, C; D58 b, c): a live build needs `ARC_ALLOW_HOST_BUILD=1` before
//! the client is built, and a store directory that is or contains the signing key's directory
//! is refused. No test here builds a paid client or touches the real state directory, even
//! with a guard broken: every `run` stops at a refusal before the client (the lookup records
//! what it was asked), at the live gate's own refusal (no key, so no ledger) or at the
//! [`LIVE_VARS`] tripwire. `run`'s use of the real state base is tested through the binary
//! with a temporary `HOME` (`e2e_build_cli`).

use super::*;

const OPT_IN: &str = "ARC_ALLOW_HOST_BUILD";
/// The live variables, plus a tripwire: a bad `ARC_HTTP_TIMEOUT_SECS` makes the live client
/// fail before its budget guard (no ledger) and before any request, so a broken guard fails
/// these tests instead of reaching the network or the real state directory.
const LIVE_VARS: [(&str, &str); 4] = [
    ("ARC_LIVE", "1"),
    ("ANTHROPIC_API_KEY", "sk-ant-SENTINEL-not-a-real-key"),
    ("ARC_BUDGET_USD", "1"),
    ("ARC_HTTP_TIMEOUT_SECS", "tripwire"),
];
const LIVE_NAMES: [&str; 3] = ["ARC_LIVE", "ANTHROPIC_API_KEY", "ARC_BUDGET_USD"];

/// A directory with the three input files; the store is `<dir>/store`, not created.
fn live_args(dir: &Path) -> BuildArgs {
    for (name, text) in [("q", QUERY), ("t", TRANSCRIPT), ("g", GOLDEN)] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    BuildArgs {
        query: dir.join("q"),
        transcript: dir.join("t"),
        golden: dir.join("g"),
        store: Some(dir.join("store")),
        replay: None,
        primitives: false,
    }
}

/// `run` over `vars`; returns the result and every variable name it looked up.
fn run_with(args: &BuildArgs, vars: &[(&str, &str)]) -> (Result<(), RunError>, Vec<String>) {
    let asked = RefCell::new(Vec::new());
    let lookup = |k: &str| {
        asked.borrow_mut().push(k.to_owned());
        vars.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_owned())
    };
    let result = run(args, &lookup);
    (result, asked.into_inner())
}

/// B1/B2: without `ARC_ALLOW_HOST_BUILD=1` a live build is refused (exit 1) before the client:
/// no live variable is read, no store is created; with the live variables set it is still this
/// refusal (not the live gate) that stops the run.
#[test]
fn b1_a_live_build_without_the_host_opt_in_is_refused_before_the_client() {
    for opt_in in [None, Some("0")] {
        for live in [true, false] {
            let dir = private_tempdir();
            let args = live_args(dir.path());
            let mut vars: Vec<(&str, &str)> = if live { LIVE_VARS.to_vec() } else { vec![] };
            vars.extend(opt_in.map(|v| (OPT_IN, v)));
            let (result, asked) = run_with(&args, &vars);
            let e = result.unwrap_err();
            assert_eq!(e.code, 1);
            for needle in [
                "ARC_ALLOW_HOST_BUILD=1",
                "--replay DIR",
                "model-written Rust",
                "on this machine",
                "container",
            ] {
                assert!(e.message.contains(needle), "{needle}: {}", e.message);
            }
            assert!(!e.message.contains("live runs need"), "{}", e.message);
            for name in LIVE_NAMES {
                assert!(!asked.iter().any(|k| k == name), "{name} read: {asked:?}");
            }
            assert!(asked.iter().any(|k| k == OPT_IN), "{asked:?}");
            assert!(!dir.path().join("store").exists());
        }
    }
}

/// B3: a value other than `0` or `1` is an error naming the variable and the accepted values,
/// never read as either; the client is not built.
#[test]
fn b3_a_malformed_host_opt_in_is_an_error() {
    for value in ["", "yes", " 1", "1 ", "true", "01", "2", "\u{1b}1"] {
        let dir = private_tempdir();
        let args = live_args(dir.path());
        let mut vars = LIVE_VARS.to_vec();
        vars.push((OPT_IN, value));
        let (result, asked) = run_with(&args, &vars);
        let e = result.unwrap_err();
        assert_eq!(e.code, 1);
        assert!(
            e.message.contains("ARC_ALLOW_HOST_BUILD must be 0 or 1"),
            "{value:?}: {}",
            e.message
        );
        assert!(!e.message.contains("model-written Rust"), "{}", e.message);
        assert!(!e.message.chars().any(char::is_control), "{:?}", e.message);
        for name in LIVE_NAMES {
            assert!(!asked.iter().any(|k| k == name), "{name} read: {asked:?}");
        }
        assert!(!dir.path().join("store").exists());
    }
}

/// B2b: with the opt-in the live gate still refuses as before, with its hint.
#[test]
fn b2b_with_the_opt_in_the_live_gate_still_refuses() {
    for vars in [vec![(OPT_IN, "1")], vec![(OPT_IN, "1"), ("ARC_LIVE", "1")]] {
        let dir = private_tempdir();
        let args = live_args(dir.path());
        let (result, asked) = run_with(&args, &vars);
        let e = result.unwrap_err();
        assert!(
            e.message
                .starts_with("live runs need ARC_LIVE=1, ANTHROPIC_API_KEY and ARC_BUDGET_USD"),
            "{}",
            e.message
        );
        assert!(asked.iter().any(|k| k == "ARC_LIVE"), "{asked:?}");
        assert!(!dir.path().join("store").exists());
    }
}

/// B4/B5: the opt-in gives one warning line for a live build; a replayed build never reads
/// the variable (a malformed value does not stop it) and gets no warning.
#[test]
fn b4_b5_the_host_build_gate_warns_live_and_ignores_replay() {
    let asked = &RefCell::new(Vec::new());
    let lookup = |value: &'static str| {
        move |k: &str| {
            asked.borrow_mut().push(k.to_owned());
            (k == OPT_IN).then(|| value.to_owned())
        }
    };
    let warning = host_build_gate(false, &lookup("1")).unwrap().unwrap();
    assert_eq!(warning, HOST_BUILD_WARNING);
    assert_eq!(warning.lines().count(), 1);
    assert!(
        warning.contains("on this machine") && warning.contains("container"),
        "{warning}"
    );
    asked.borrow_mut().clear();
    for value in ["yes", "0", "1", ""] {
        assert_eq!(host_build_gate(true, &lookup(value)), Ok(None));
    }
    assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
}

// ---- C: the store must not hold the signing key ---------------------------------------------

/// `<dir>/st<U+202E>ate`: a state base whose name needs escaping.
fn state_base_in(dir: &Path) -> PathBuf {
    dir.join("st\u{202e}ate")
}

#[track_caller]
fn assert_key_refusal(store: &Path, base: &Path) {
    let e = check_store_path(store, Some(base)).unwrap_err();
    assert!(
        e.contains("signing key") && e.contains("pass another --store DIR"),
        "{}: {e}",
        store.display()
    );
    assert!(
        e.contains(&display_safe(&store.display().to_string())),
        "{e}"
    );
    assert!(!e.contains('\u{202e}'), "{e:?}");
}

/// C1/C2: the key directory itself, an ancestor, through a symlinked store or a symlinked
/// ancestor, with a trailing `/` or `.`, and a case variant (a false refusal on a
/// case-sensitive filesystem is acceptable, a miss on a case-insensitive one is not), whether
/// or not the key directory (or its base) exists yet.
#[test]
fn c1_a_store_that_is_or_contains_the_key_directory_is_refused() {
    for (base_exists, key_exists) in [(true, true), (true, false), (false, false)] {
        let dir = private_tempdir();
        let base = state_base_in(dir.path());
        let key_dir = base.join("reasoning-cache");
        if key_exists {
            std::fs::create_dir_all(&key_dir).unwrap();
        } else if base_exists {
            std::fs::create_dir_all(&base).unwrap();
        }
        let links = dir.path().join("links");
        std::fs::create_dir(&links).unwrap();
        std::os::unix::fs::symlink(&key_dir, links.join("to-key")).unwrap();
        std::os::unix::fs::symlink(&base, links.join("to-base")).unwrap();
        std::os::unix::fs::symlink(dir.path(), links.join("to-dir")).unwrap();
        let mut slash = key_dir.as_os_str().to_owned();
        slash.push("/");
        let mut base_slash = base.as_os_str().to_owned();
        base_slash.push("/");
        let stores = [
            key_dir.clone(),
            PathBuf::from(slash),
            key_dir.join("."),
            base.clone(),
            PathBuf::from(base_slash),
            base.join("."),
            dir.path().to_path_buf(),
            links.join("to-key"),
            links.join("to-base").join("reasoning-cache"),
            links.join("to-base"),
            links
                .join("to-dir")
                .join("st\u{202e}ate")
                .join("reasoning-cache"),
            base.join("Reasoning-Cache"),
            state_base_in(&links.join("to-dir")).join("REASONING-CACHE/."),
        ];
        for store in &stores {
            assert_key_refusal(store, &base);
        }
        let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), if base_exists { 2 } else { 1 });
    }
}

/// C2/C3: the default store, any other path inside the key directory or outside it is
/// accepted; without a state base the check is skipped.
#[test]
fn c2_stores_beside_or_inside_the_key_directory_are_accepted() {
    for key_exists in [true, false] {
        let dir = private_tempdir();
        let base = state_base_in(dir.path());
        let key_dir = base.join("reasoning-cache");
        if key_exists {
            std::fs::create_dir_all(&key_dir).unwrap();
        }
        for store in [
            default_store_dir(&base, QUERY),
            key_dir.join("caches"),
            key_dir.join("other/store"),
            base.join("reasoning-cache-2"),
            base.join("other"),
            dir.path().join("elsewhere"),
        ] {
            check_store_path(&store, Some(&base))
                .unwrap_or_else(|e| panic!("{}: {e}", store.display()));
        }
        check_store_path(&key_dir, None).unwrap();
        check_store_path(&base, None).unwrap();
    }
}
