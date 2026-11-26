//! `arc show` through the binary (M5/10a A4, A5): exit codes, stdout and stderr. The store key
//! is created under a private `HOME` (never the user's); the store is a hand-made, signed,
//! empty v3 cache. No network, no model weights.

#![allow(clippy::unwrap_used, clippy::panic)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use arc_build::StoreKey;
use arc_build::store::MANIFEST_FILE;
use serde_json::json;

fn private_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

/// Writes `bytes` to a new file at `path` with mode `0600` (as `CacheStore::save` writes the
/// manifest; not umask-dependent).
fn write_private(path: &Path, bytes: &[u8]) {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// A private `HOME` for `arc`.
struct Sandbox {
    home: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        Self {
            home: private_tempdir(),
        }
    }

    /// The key `StoreKey::user` finds under this `HOME` (macOS has no state dir).
    fn key(&self) -> StoreKey {
        let base = if cfg!(target_os = "macos") {
            self.home.path().join("Library/Application Support")
        } else {
            self.home.path().join("state")
        };
        StoreKey::at(&base.join("reasoning-cache/store.key")).unwrap()
    }

    /// An empty, signed v3 cache in `<HOME>/store`.
    fn store(&self) -> PathBuf {
        let dir = self.home.path().join("store");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let manifest = json!({
            "format": "arc-cache-manifest",
            "version": 3,
            "provenance": {
                "models": {
                    "source": {"model": "unknown", "fallbacks": []},
                    "builder": {"model": "b", "fallbacks": []},
                    "judge": {"model": "j", "fallbacks": []},
                    "target": {"model": "t", "fallbacks": ["t2"]}
                },
                "embedder": {"profile": "ab".repeat(32), "dim": 256},
                "primitives": false
            },
            "functions": [],
            "entry_points": []
        });
        let body = serde_json::to_vec(&manifest).unwrap();
        write_private(&dir.join(MANIFEST_FILE), &self.key().sign_for_tests(&body));
        dir
    }

    fn arc(&self, args: &[&str]) -> Output {
        self.arc_with(args, &[])
    }

    /// `arc args` with the extra environment variables `vars`.
    fn arc_with(&self, args: &[&str], vars: &[(OsString, OsString)]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_arc"))
            .env_clear()
            .envs(vars.iter().map(|(k, v)| (k, v)))
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn path(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// A1/A4: a store is printed with exit 0 and nothing on stderr.
#[test]
fn show_prints_a_store_and_exits_0() {
    let s = Sandbox::new();
    let store = s.store();
    let out = s.arc(&["show", "--store", path(&store)]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert_eq!(text(&out.stderr), "");
    let expected = format!(
        "cache store: {}\nfunctions: 0\nentry points: 0\nprovenance:\n  source model: unknown\n  \
         source fallbacks: none\n  builder model: b\n  builder fallbacks: none\n  judge model: \
         j\n  judge fallbacks: none\n  target model: t\n  target fallbacks: t2\n  embedder \
         profile: {}\n  embedder dim: 256\n  primitives: no\n",
        store.display(),
        "ab".repeat(32)
    );
    assert_eq!(text(&out.stdout), expected);
}

/// A4: a missing store and a manifest signed by another key exit 1 with one `arc show:` line
/// on stderr and nothing on stdout.
#[test]
fn a_refused_store_exits_1_with_one_line() {
    let s = Sandbox::new();
    let missing = s.home.path().join("missing");
    let out = s.arc(&["show", "--store", path(&missing)]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), "");
    let err = text(&out.stderr);
    assert_eq!(err.lines().count(), 1, "{err}");
    assert!(err.starts_with("arc show: cache store "), "{err}");

    let store = s.store();
    let other = private_tempdir();
    let key = StoreKey::at(&other.path().join("k/store.key")).unwrap();
    write_private(&store.join(MANIFEST_FILE), &key.sign_for_tests(b"{}"));
    let out = s.arc(&["show", "--store", path(&store)]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), "");
    assert_eq!(
        text(&out.stderr),
        "arc show: cache store: the manifest's signature does not verify with this user's key\n"
    );
}

/// A4/A5: usage errors exit 2 with nothing on stdout; `arc show --help` exits 0; the top-level
/// usage names `arc show`.
#[test]
fn usage_errors_exit_2_and_help_exits_0() {
    let s = Sandbox::new();
    for args in [
        &["show"][..],
        &["show", "--store", "a", "--store", "b"],
        &["show", "--store", "a", "--bogus"],
        &["show", "--store"],
    ] {
        let out = s.arc(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&out.stdout), "", "{args:?}");
        assert!(text(&out.stderr).starts_with("arc: "), "{args:?}");
    }
    let out = s.arc(&["show", "--help"]);
    assert_eq!(out.status.code(), Some(0));
    assert!(text(&out.stdout).starts_with("arc show: print a saved reasoning cache"));
    let out = s.arc(&["--help"]);
    assert!(text(&out.stdout).contains("arc show --store DIR"));
}

/// A2: `arc show --store` runs `Env::check` first, as `arc build` does: an `ARC_*` variable
/// that is not UTF-8 exits 1 with one line naming it (never its value) and nothing on stdout,
/// although the store itself would show (round-1 triage #8). `--help` does not check it.
#[test]
fn show_refuses_a_non_utf8_arc_variable_before_reading_the_store() {
    let s = Sandbox::new();
    let store = s.store();
    let bad = [(
        OsString::from("ARC_SHOW_PROBE"),
        OsString::from_vec(b"v\xff-secret".to_vec()),
    )];
    let out = s.arc_with(&["show", "--store", path(&store)], &bad);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), "");
    assert_eq!(
        text(&out.stderr),
        "arc show: environment variable(s) not valid UTF-8: ARC_SHOW_PROBE (fix or unset them)\n"
    );
    // Before the store is read: with a missing store too, the environment error wins.
    let missing = s.home.path().join("missing");
    let out = s.arc_with(&["show", "--store", path(&missing)], &bad);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(text(&out.stdout), "");
    assert_eq!(
        text(&out.stderr),
        "arc show: environment variable(s) not valid UTF-8: ARC_SHOW_PROBE (fix or unset them)\n"
    );
    let out = s.arc_with(&["show", "--help"], &bad);
    assert_eq!(out.status.code(), Some(0));
    // Control: the same store shows without the variable.
    let out = s.arc(&["show", "--store", path(&store)]);
    assert_eq!(out.status.code(), Some(0));
}
