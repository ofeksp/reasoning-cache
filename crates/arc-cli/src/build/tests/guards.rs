//! Live-run guards (M4/16 B, C; D58 b, c): a live build needs `ARC_ALLOW_HOST_BUILD=1` before
//! the client is built, and a store directory that is or contains the signing key's directory
//! is refused. No test here builds a paid client or touches the real state directory, even
//! with a guard broken: every run goes through `run_with_key` with a key in a temp directory,
//! and stops at a refusal before the client (the lookup records what it was asked), at the
//! live gate's own refusal (no key, so no ledger), at the [`LIVE_VARS`] tripwire, or (replayed
//! from an empty directory) at a replay miss. `run`'s use of the real state base is tested
//! through the binary with a temporary `HOME` (`e2e_build_cli`).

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

/// `run` over `vars`, with the key in a temp directory; returns the result and every variable
/// name it looked up.
fn run_with(args: &BuildArgs, vars: &[(&str, &str)]) -> (Result<(), RunError>, Vec<String>) {
    let keys = private_tempdir();
    run_keyed(args, vars, &keys.path().join("reasoning-cache"))
}

/// [`run_with`] with the key (and its directory) at `key_dir`.
fn run_keyed(
    args: &BuildArgs,
    vars: &[(&str, &str)],
    key_dir: &Path,
) -> (Result<(), RunError>, Vec<String>) {
    let asked = RefCell::new(Vec::new());
    let lookup = |k: &str| {
        asked.borrow_mut().push(k.to_owned());
        vars.iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_owned())
    };
    let key = || {
        let key = StoreKey::at(&key_dir.join("store.key")).map_err(|e| e.to_string())?;
        Ok(key)
    };
    let result = run_with_key(args, &lookup, &key);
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

/// B2 order (review round 1, tests m3): the inputs and the store path are checked before the
/// host opt-in is read.
#[test]
fn inputs_and_store_path_are_checked_before_the_host_opt_in() {
    let dir = private_tempdir();
    let mut args = live_args(dir.path());
    args.store = Some(dir.path().join("a\u{1f}b"));
    let (result, asked) = run_with(&args, &[]);
    let e = result.unwrap_err();
    assert!(e.message.contains("control character"), "{}", e.message);
    assert!(!asked.iter().any(|k| k == OPT_IN), "{asked:?}");
    let mut args = live_args(dir.path());
    args.query = dir.path().join("missing");
    let (result, asked) = run_with(&args, &[]);
    let e = result.unwrap_err();
    assert!(e.message.contains("--query"), "{}", e.message);
    assert!(!asked.iter().any(|k| k == OPT_IN), "{asked:?}");
}

// ---- C: the store must not hold the signing key (D58 c) -------------------------------------

/// `<dir>/st<U+202E>ate/reasoning-cache`, created as `StoreKey::user` creates it.
fn key_dir_in(dir: &Path) -> PathBuf {
    let key_dir = dir.join("st\u{202e}ate").join("reasoning-cache");
    std::fs::create_dir_all(&key_dir).unwrap();
    key_dir
}

/// `check_store_holds_no_key` with the key at `<key_dir>/store.key` (created if missing).
fn checked_in(store: &Path, key_dir: &Path) -> Result<(), String> {
    let key = StoreKey::at(&key_dir.join("store.key")).unwrap();
    check_store_holds_no_key(store, &key)
}

#[track_caller]
fn assert_key_refusal(store: &Path, key_dir: &Path) {
    let e = checked_in(store, key_dir).unwrap_err();
    assert!(
        e.contains("would contain the signing key") && e.contains("pass another --store DIR"),
        "{}: {e}",
        store.display()
    );
    assert!(
        e.contains(&display_safe(&store.display().to_string())),
        "{e}"
    );
    assert!(!e.contains('\u{202e}'), "{e:?}");
}

/// C1: the key directory, an ancestor, through a symlinked store or a symlinked ancestor,
/// with a trailing `/` or `.`, and `..` in the key directory's own path (rust m1), all
/// refused by identity.
#[test]
fn c1_a_store_that_is_or_contains_the_key_directory_is_refused() {
    let dir = private_tempdir();
    let key_dir = key_dir_in(dir.path());
    let base = key_dir.parent().unwrap().to_path_buf();
    let links = dir.path().join("links");
    std::fs::create_dir(&links).unwrap();
    std::os::unix::fs::symlink(&key_dir, links.join("to-key")).unwrap();
    std::os::unix::fs::symlink(&base, links.join("to-base")).unwrap();
    std::os::unix::fs::symlink(dir.path(), links.join("to-dir")).unwrap();
    let mut slash = key_dir.as_os_str().to_owned();
    slash.push("/");
    for store in [
        key_dir.clone(),
        PathBuf::from(slash),
        key_dir.join("."),
        base.clone(),
        base.join("."),
        dir.path().to_path_buf(),
        PathBuf::from("/"),
        links.join("to-key"),
        links.join("to-base"),
        links.join("to-base").join("reasoning-cache"),
        links.join("to-dir").join("st\u{202e}ate"),
    ] {
        assert_key_refusal(&store, &key_dir);
    }
    let detour = dir.path().join("links/../st\u{202e}ate/reasoning-cache");
    assert_key_refusal(&base, &detour);
    assert_key_refusal(&key_dir, &detour);
}

/// C1 (security minor-2, Codex 1): a dangling symlink whose target has `..`, under a key base
/// that does not exist before the run. Once `StoreKey::user` has created the key directory,
/// the kernel resolves the store to it and the identity check refuses it.
#[test]
fn c1_a_symlink_with_a_parent_component_is_resolved_by_the_kernel() {
    let dir = private_tempdir();
    let d = dir.path();
    std::fs::create_dir(d.join("share")).unwrap();
    std::fs::create_dir(d.join("links")).unwrap();
    std::os::unix::fs::symlink(d.join("share"), d.join("links/lnk")).unwrap();
    std::os::unix::fs::symlink("lnk/../state", d.join("links/L")).unwrap();
    let store = d.join("links/L/reasoning-cache");
    assert!(!store.exists());
    let key_dir = d.join("state/reasoning-cache");
    std::fs::create_dir_all(&key_dir).unwrap();
    assert_key_refusal(&store, &key_dir);
    assert_key_refusal(&d.join("links/L"), &key_dir);
}

/// C1/C2 (tests m1, Codex 2): case, long-s and NFD aliases of key-directory components that
/// did not exist before the run. Where the filesystem makes the alias the same directory
/// (APFS), it is refused; where it does not, it is another directory and accepted.
#[test]
fn c1_case_and_unicode_aliases_are_refused_where_they_are_the_key_directory() {
    let dir = private_tempdir();
    let key_dir = dir.path().join("caf\u{e9}-state/reasoning-cache");
    std::fs::create_dir_all(&key_dir).unwrap();
    for alias in [
        dir.path().join("caf\u{e9}-state/rea\u{17f}oning-cache"),
        dir.path().join("caf\u{e9}-state/REASONING-CACHE"),
        dir.path().join("cafe\u{301}-state/reasoning-cache"),
        dir.path().join("CAFE\u{301}-STATE"),
    ] {
        if std::fs::metadata(&alias).is_ok() {
            assert_key_refusal(&alias, &key_dir);
        } else {
            checked_in(&alias, &key_dir).unwrap_or_else(|e| panic!("{}: {e}", alias.display()));
        }
    }
}

/// C2: the default store, any other path inside the key directory or beside it, and a store
/// that does not exist yet are accepted.
#[test]
fn c2_stores_beside_or_inside_the_key_directory_are_accepted() {
    let dir = private_tempdir();
    let key_dir = key_dir_in(dir.path());
    let base = key_dir.parent().unwrap().to_path_buf();
    let caches = key_dir.join("caches");
    std::fs::create_dir_all(caches.join("existing")).unwrap();
    std::fs::create_dir_all(base.join("sibling")).unwrap();
    for store in [
        default_store_dir(&base, QUERY),
        caches.join("existing"),
        caches.clone(),
        key_dir.join("other/store"),
        base.join("sibling"),
        base.join("reasoning-cache-2"),
        dir.path().join("elsewhere"),
    ] {
        checked_in(&store, &key_dir).unwrap_or_else(|e| panic!("{}: {e}", store.display()));
    }
}

/// C1: an error other than "not found" while looking at the store or the key directory is a
/// refusal, never an acceptance.
#[test]
fn c1_a_store_that_cannot_be_checked_is_refused() {
    let dir = private_tempdir();
    let key_dir = key_dir_in(dir.path());
    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    let e = checked_in(&file.join("store"), &key_dir).unwrap_err();
    assert!(e.contains("cannot check"), "{e}");
    // A `..` component (normally refused earlier by `check_store_path`) says so.
    let e = checked_in(&key_dir.join("new/.."), &key_dir).unwrap_err();
    assert!(e.contains("`..` component, which is not allowed"), "{e}");
    // The key's directory removed after the key was read: its parent is still refused
    // (where the OS still resolves `..` of the removed directory) or the walk fails; either
    // way a refusal.
    let gone = dir.path().join("gone");
    let key = StoreKey::at(&gone.join("store.key")).unwrap();
    std::fs::remove_dir_all(&gone).unwrap();
    let e = check_store_holds_no_key(dir.path(), &key).unwrap_err();
    assert!(e.contains("pass another --store DIR"), "{e}");
}

/// C1 through `run`: a replayed build into the key directory or an ancestor is refused after
/// the key exists and before the build: no lock file and no manifest (the replay directory is
/// empty, so a build that started would fail with a replay miss instead).
#[test]
fn c1_run_refuses_a_store_holding_the_key_before_the_build() {
    let dir = private_tempdir();
    let replay = dir.path().join("replay");
    std::fs::create_dir(&replay).unwrap();
    let keys = dir.path().join("keys");
    let key_dir = keys.join("reasoning-cache");
    for store in [key_dir.clone(), keys.clone()] {
        let mut args = live_args(dir.path());
        args.replay = Some(replay.clone());
        args.store = Some(store.clone());
        let (result, _) = run_keyed(&args, &[], &key_dir);
        let e = result.unwrap_err();
        assert!(
            e.message.contains("would contain the signing key"),
            "{}",
            e.message
        );
        assert!(key_dir.join("store.key").is_file());
        assert!(!store.join(arc_build::LOCK_FILE).exists());
        assert!(!store.join(MANIFEST_FILE).exists());
    }
}

/// Review round 2 (tests m5): the key directory's path is canonicalized before the identity
/// walk, so a parent of its real location, reached only through a symlinked ancestor, is
/// refused.
#[test]
fn c1_an_ancestor_of_the_real_key_dir_behind_a_symlink_is_refused() {
    let dir = private_tempdir();
    let elsewhere = dir.path().join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("real/state/reasoning-cache")).unwrap();
    std::os::unix::fs::symlink(elsewhere.join("real"), dir.path().join("home")).unwrap();
    let key_dir = dir.path().join("home/state/reasoning-cache");
    assert_key_refusal(&elsewhere, &key_dir);
}
