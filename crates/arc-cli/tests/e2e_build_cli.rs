//! `arc build` through the binary (M4/06b, D53). Every run gets a `0700` temp `HOME`,
//! `XDG_STATE_HOME` and `XDG_DATA_HOME` (so the store key, the default store and the ledger never
//! touch the user's state dir), the real `CARGO_HOME` and `RUSTUP_HOME` (guest builds copy the
//! registry and resolve the pinned toolchain from them), `PATH`, and nothing else: no `ARC_LIVE`,
//! `ANTHROPIC_API_KEY`, `ARC_BUDGET_USD` or model overrides. No test calls the network: the only
//! successful build is replayed from the committed fixtures (`committed_fixtures`).
//! Test binaries named `e2e*` run in `scripts/gate full` (see docs/ORCHESTRATION.md).

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_build::{CacheStore, LOCK_FILE, LoadEnv, StoreKey};
use arc_embed::{EMBEDDING_DIM, Embedder, FakeEmbedder};
use arc_host::{Executor, HostConfig, SourceGate};
use sha2::{Digest as _, Sha256};

const ROOT: &str =
    "compute the total picked when the afternoon amount is a fraction of the morning amount";
const QUERY: &str = "Maya picks 24 apples in the morning and 0.5 times as many in the \
                     afternoon. How many apples does she pick in total?";
const TEMPLATE: &str = "Maya picks {{1}} apples in the morning and {{2}} times as many in the \
                        afternoon. How many apples does she pick in total?";
const TRANSCRIPT: &str = "In the afternoon she picks 24 * 0.5 = 12 apples. In total she picks \
                          24 + 12 = 36 apples. The answer is 36.";
const GOLDEN: &str = "36";
const TIMEOUT: Duration = Duration::from_secs(150);
/// The live build's host-build opt-in (M4/16 B, D58 b), removed by M5/02 (D60).
const HOST_OPT_IN: &str = "ARC_ALLOW_HOST_BUILD";

/// A temp directory only its owner can use, whatever the umask.
fn private_tempdir() -> tempfile::TempDir {
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

fn real_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap())
}

fn real_var(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map_or_else(|| real_home().join(default), PathBuf::from)
}

/// A private `HOME` and the three input files.
struct Sandbox {
    home: tempfile::TempDir,
    files: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let files = private_tempdir();
        for (name, text) in [
            ("query", QUERY),
            ("transcript", TRANSCRIPT),
            ("golden", GOLDEN),
        ] {
            std::fs::write(files.path().join(name), text).unwrap();
        }
        Self {
            home: private_tempdir(),
            files,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.files.path().join(name)
    }

    /// An empty `0700` directory under the files dir (a replay dir without fixtures, a store).
    fn dir(&self, name: &str) -> PathBuf {
        let dir = self.file(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    /// `<state dir>` as `dirs` resolves it under this `HOME` (macOS has no state dir).
    fn state_base(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.path().join("Library/Application Support")
        } else {
            self.home.path().join("state")
        }
    }

    fn arc(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_arc"));
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .env("CARGO_HOME", real_var("CARGO_HOME", ".cargo"))
            .env("RUSTUP_HOME", real_var("RUSTUP_HOME", ".rustup"))
            .env_remove("ARC_LIVE")
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("ARC_BUDGET_USD")
            .stdin(Stdio::null());
        cmd
    }

    /// `arc build` on the three files plus `extra`.
    fn build(&self, extra: &[&OsStr]) -> Output {
        run(&mut self.build_command(extra))
    }

    /// The command [`Self::build`] runs.
    fn build_command(&self, extra: &[&OsStr]) -> Command {
        let mut cmd = self.arc();
        cmd.arg("build");
        for name in ["query", "transcript", "golden"] {
            cmd.arg(format!("--{name}")).arg(self.file(name));
        }
        cmd.args(extra);
        cmd
    }

    /// Every path under `HOME` (none: no store, no key, no ledger was created).
    fn home_entries(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut stack = vec![self.home.path().to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path.clone());
                }
                found.push(path);
            }
        }
        found
    }

    /// No store, key or ledger was created under `HOME`.
    #[track_caller]
    fn assert_home_empty(&self) {
        let entries = self.home_entries();
        assert!(entries.is_empty(), "{entries:?}");
    }
}

/// Runs `cmd` with piped output; kills it and fails after [`TIMEOUT`] (a blocked open must not
/// hang the suite).
fn run(cmd: &mut Command) -> Output {
    run_with(cmd.stdout(Stdio::piped()))
}

/// [`run`] with the stdout the caller set.
fn run_with(cmd: &mut Command) -> Output {
    let child = cmd.stderr(Stdio::piped()).spawn().unwrap();
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output()));
    if let Ok(output) = rx.recv_timeout(TIMEOUT) {
        output.unwrap()
    } else {
        Command::new("kill")
            .arg("-9")
            .arg(pid.to_string())
            .status()
            .ok();
        panic!("arc did not finish within {TIMEOUT:?}");
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn os(s: &str) -> &OsStr {
    OsStr::new(s)
}

#[track_caller]
fn assert_fails_with(output: &Output, needles: &[&str]) {
    let stderr = text(&output.stderr);
    assert!(!output.status.success(), "unexpected success: {stderr}");
    for needle in needles {
        assert!(stderr.contains(needle), "{needle:?} not in: {stderr}");
    }
}

/// The committed replay fixtures of the one-function build (`tests/fixtures/build`), written
/// by the recorder from a scripted run of the same build (`arc-cli`'s ignored
/// `build::tests::fixtures::regenerate_the_committed_build_fixtures`, which says how to run it).
/// A request change fails these tests with a replay miss until they are regenerated.
fn committed_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/build")
}

/// C1: a replayed build exits 0, prints the store, both entry keys, the function, attempts and
/// spent, and the store it names loads with this user's key.
#[test]
fn c1_a_replayed_build_prints_its_outcome_and_the_store_loads() {
    let sandbox = Sandbox::new();
    let fixtures = committed_fixtures();
    let store = sandbox.file("store");
    // M5/02 A2, A3: a replayed build ignores the removed ARC_ALLOW_HOST_BUILD and needs no
    // container runtime (the sandbox's PATH and fixed directories are not consulted for one).
    let output = run(build_command(&sandbox, &fixtures, &store).env(HOST_OPT_IN, "yes"));
    let (stdout, stderr) = (text(&output.stdout), text(&output.stderr));
    assert!(output.status.success(), "{stderr}");
    assert!(stderr.contains(arc_cli::EMBEDDER_NOTICE), "{stderr}");
    assert!(!stderr.contains(HOST_OPT_IN), "{stderr}");
    let store_line = format!("store: {}", store.display());
    for line in [
        store_line.as_str(),
        &format!("entry key: {TEMPLATE}"),
        &format!("entry key: {QUERY}"),
        &format!("function: {ROOT}"),
        "attempts: 1",
        // The script's 10 replies (no Stage 2 J call, D56), each 100 input and 50 output
        // tokens, at the bundled prices of the default (Opus) roles.
        "spent: $0.014000 (bundled prices)",
    ] {
        assert!(
            stdout.lines().any(|l| l == line),
            "{line:?} not in: {stdout}"
        );
    }

    let key_path = sandbox.state_base().join("reasoning-cache/store.key");
    assert!(key_path.is_file(), "no key at {}", key_path.display());
    let load_env = LoadEnv {
        executor: Arc::new(Executor::new(&HostConfig::default()).unwrap()),
        gate: Arc::new(SourceGate::default()),
        config: Arc::new(arc_build::BuilderConfig::default()),
        embedder: Arc::new(FakeEmbedder::new(EMBEDDING_DIM).unwrap()) as Arc<dyn Embedder>,
        entry_min_score: 0.5,
    };
    let loaded = CacheStore::new(&store, StoreKey::at(&key_path).unwrap())
        .load(&load_env)
        .unwrap_or_else(|e| panic!("load failed: {e}"));
    assert!(loaded.library.registry().get_exact(ROOT).is_some());
}

/// C1, stdout after the save: a closed stdout (`arc build … | head`) still exits 0, and any
/// other stdout error (a full non-blocking pipe) exits 1 saying the cache was saved. Split from
/// the C1 test above to keep each under the nextest `function-build` limit.
#[test]
fn c1_a_stdout_error_after_the_save_keeps_the_cache() {
    let sandbox = Sandbox::new();
    let fixtures = committed_fixtures();

    // The reader of stdout went away (`arc build … | head`): the saved cache is still a
    // success (exit 0), not "writing the outcome failed".
    let store = sandbox.file("store-closed-stdout");
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut cmd = build_command(&sandbox, &fixtures, &store);
    let output = run_with(cmd.stdout(writer));
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert!(store.join("manifest.json").is_file());

    // Any other stdout error after the save (here: a full non-blocking pipe, `WouldBlock`)
    // exits 1 and says the cache was saved.
    let store = sandbox.file("store-full-stdout");
    let (reader, writer) = std::io::pipe().unwrap();
    rustix::fs::fcntl_setfl(&writer, rustix::fs::OFlags::NONBLOCK).unwrap();
    let mut filler = writer.try_clone().unwrap();
    while filler.write(&[b'x'; 4096]).is_ok() {}
    let mut cmd = build_command(&sandbox, &fixtures, &store);
    let output = run_with(cmd.stdout(writer));
    let stderr = text(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let saved = format!(
        "the cache was saved in {}, but writing the outcome failed",
        store.display()
    );
    assert!(stderr.contains(&saved), "{stderr}");
    assert!(store.join("manifest.json").is_file());
    // The reader stays open until `arc` has exited, so its write saw a full pipe, not EPIPE.
    drop((filler, reader));
}

/// `arc build` on the sandbox's files, replayed from `fixtures`, into `store`.
fn build_command(sandbox: &Sandbox, fixtures: &Path, store: &Path) -> Command {
    let mut cmd = sandbox.arc();
    cmd.arg("build");
    for name in ["query", "transcript", "golden"] {
        cmd.arg(format!("--{name}")).arg(sandbox.file(name));
    }
    cmd.arg("--replay")
        .arg(fixtures)
        .arg("--store")
        .arg(store)
        .stdin(Stdio::null());
    cmd
}

/// The live variables with a sentinel key, plus a tripwire: a bad `ARC_HTTP_TIMEOUT_SECS`
/// stops a broken guard in the client before any request or ledger.
fn live(cmd: &mut Command) -> &mut Command {
    cmd.env("ARC_LIVE", "1")
        .env("ANTHROPIC_API_KEY", "sk-ant-SENTINEL-not-a-real-key")
        .env("ARC_BUDGET_USD", "1")
        .env("ARC_HTTP_TIMEOUT_SECS", "tripwire")
}

/// M5/02 A3: `ARC_ALLOW_HOST_BUILD`, set to any value, stops a live build: it was removed and
/// live builds run in the container. Nothing is created and it is not the live gate's refusal.
#[test]
fn a3_the_removed_host_opt_in_stops_a_live_build() {
    let sandbox = Sandbox::new();
    for value in ["1", "0", "true"] {
        let output = run(live(&mut sandbox.build_command(&[])).env(HOST_OPT_IN, value));
        assert_eq!(output.status.code(), Some(1));
        assert_fails_with(
            &output,
            &[
                "ARC_ALLOW_HOST_BUILD was removed in M5/02",
                "container build environment",
                "scripts/container-image",
            ],
        );
        let stderr = text(&output.stderr);
        assert!(!stderr.contains("live runs need"), "{stderr}");
        assert!(!stderr.contains("ARC_HTTP_TIMEOUT_SECS"), "{stderr}");
        sandbox.assert_home_empty();
    }
}

/// M5/02 A4, A5: a live build whose container runtime cannot be used (here a relative
/// `ARC_CONTAINER_RUNTIME`, and one that is not docker or podman) is refused before the client,
/// naming the variable; nothing is created or sent.
#[test]
fn a4_a_live_build_without_a_usable_runtime_is_refused_first() {
    let sandbox = Sandbox::new();
    for (value, needle) in [
        ("docker", "ARC_CONTAINER_RUNTIME must be an absolute path"),
        ("", "ARC_CONTAINER_RUNTIME must be an absolute path"),
        ("/bin/sh", "not docker or podman"),
    ] {
        let output = run(live(&mut sandbox.build_command(&[])).env("ARC_CONTAINER_RUNTIME", value));
        assert_eq!(output.status.code(), Some(1));
        assert_fails_with(
            &output,
            &["container build environment, which is not ready", needle],
        );
        assert!(!text(&output.stderr).contains("live runs need"));
        sandbox.assert_home_empty();
    }
}

/// M5/02 D2: `arc container-context DIR` writes the image's build context and prints the
/// image and the inputs label this binary checks.
#[test]
fn container_context_writes_the_labelled_context() {
    let sandbox = Sandbox::new();
    let dir = sandbox.file("ctx");
    let output = run(sandbox.arc().arg("container-context").arg(&dir));
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert_eq!(
        text(&output.stdout),
        format!(
            "image {}\nlabel {}\n",
            arc_host::container::IMAGE,
            arc_host::container::inputs_label()
        )
    );
    assert!(dir.join("Containerfile").is_file() && dir.join("entry.sh").is_file());
    let again = run(sandbox.arc().arg("container-context").arg(&dir));
    assert_eq!(
        again.status.code(),
        Some(1),
        "an existing directory is refused"
    );
}

/// M4/16 C1 (amended in review round 1): `--store` naming the per-user key's directory under
/// the state base (here the sandbox's) or an ancestor of it is refused once the key exists and
/// before the build: nothing but the key (and its directories) is created, no lock file.
#[test]
fn a_store_holding_the_signing_key_is_refused_before_the_build() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    for store in [
        sandbox.state_base().join("reasoning-cache"),
        sandbox.state_base(),
        sandbox.home.path().to_path_buf(),
    ] {
        let output = sandbox.build(&[
            os("--replay"),
            replay.as_os_str(),
            os("--store"),
            store.as_os_str(),
        ]);
        assert_eq!(output.status.code(), Some(1));
        assert_fails_with(
            &output,
            &[
                &format!("store directory {}", store.display()),
                "would contain the signing key",
            ],
        );
        assert!(!text(&output.stderr).contains("building into"));
        let key = sandbox.state_base().join("reasoning-cache/store.key");
        let entries = sandbox.home_entries();
        assert!(entries.iter().all(|e| key.starts_with(e)), "{entries:?}");
        assert!(key.is_file());
    }
}

/// C3: bad inputs and bad arguments are refused, naming the problem, before any client, store
/// directory or key file exists.
#[test]
fn c3_bad_inputs_and_arguments_are_refused_first() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let dir = sandbox.dir("a-directory");
    let fifo = sandbox.file("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    // One byte over each input's own cap.
    let caps = arc_build::BuilderConfig::default();
    let over = |name: &str, cap: usize| {
        let path = sandbox.file(name);
        std::fs::write(&path, "a".repeat(cap + 1)).unwrap();
        path
    };
    let big = over("big", caps.max_query_bytes);
    let big_transcript = over("big-transcript", caps.max_transcript_bytes);
    let big_golden = over("big-golden", caps.max_text_bytes);
    let query_cap = format!("larger than its cap of {} bytes", caps.max_query_bytes);
    let transcript_cap = format!("larger than its cap of {} bytes", caps.max_transcript_bytes);
    let golden_cap = format!("larger than its cap of {} bytes", caps.max_text_bytes);
    let latin1 = sandbox.file("latin1");
    std::fs::write(&latin1, b"caf\xe9").unwrap();
    let missing = sandbox.file("missing");

    // (flag replaced, value, expected message parts)
    let file_cases: [(&str, &Path, &[&str]); 7] = [
        (
            "--transcript",
            &big_transcript,
            &["--transcript", &transcript_cap],
        ),
        ("--golden", &big_golden, &["--golden", &golden_cap]),
        ("--query", &missing, &["--query", "cannot open"]),
        (
            "--transcript",
            &dir,
            &["--transcript", "directory, not a regular file"],
        ),
        ("--golden", &fifo, &["--golden", "FIFO, not a regular file"]),
        ("--query", &big, &["--query", &query_cap]),
        (
            "--transcript",
            &latin1,
            &["--transcript", "not valid UTF-8"],
        ),
    ];
    for (flag, path, needles) in file_cases {
        let mut cmd = sandbox.arc();
        cmd.arg("build");
        for name in ["--query", "--transcript", "--golden"] {
            let value = if name == flag {
                path.to_path_buf()
            } else {
                sandbox.file(&name[2..])
            };
            cmd.arg(name).arg(value);
        }
        let output = run(cmd.args([os("--replay"), replay.as_os_str()]));
        assert_eq!(output.status.code(), Some(1), "{flag} {}", path.display());
        assert_fails_with(&output, needles);
    }

    let output = sandbox.build(&[os("--replay"), big.as_os_str()]);
    assert_fails_with(&output, &["--replay", "not a directory"]);
    let output = sandbox.build(&[os("--bogus")]);
    assert_eq!(output.status.code(), Some(2));
    assert_fails_with(&output, &["unknown flag --bogus", "usage:"]);
    let output = run(sandbox
        .arc()
        .args(["build", "--query", "q", "--transcript", "t"]));
    assert_eq!(output.status.code(), Some(2));
    assert_fails_with(&output, &["missing --golden FILE"]);
    let output = run(sandbox.arc().arg("frobnicate"));
    assert_eq!(output.status.code(), Some(2));
    assert_fails_with(&output, &["unknown subcommand frobnicate"]);

    assert!(
        sandbox.home_entries().is_empty(),
        "{:?}",
        sandbox.home_entries()
    );
}

/// C3 (a file exactly at its cap passes the reader) and C4 (a replay miss is reported, with no
/// live fallback).
#[test]
fn c4_a_replay_miss_is_reported_and_a_query_at_its_cap_is_read() {
    let sandbox = Sandbox::new();
    let cap = arc_build::BuilderConfig::default().max_query_bytes;
    std::fs::write(sandbox.file("query"), "a".repeat(cap)).unwrap();
    let replay = sandbox.dir("replay");
    let store = sandbox.file("store");
    let output = sandbox.build(&[
        os("--replay"),
        replay.as_os_str(),
        os("--store"),
        store.as_os_str(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert_fails_with(&output, &["no recorded response for request key"]);
    assert_eq!(text(&output.stdout), "");
    assert!(!store.join("manifest.json").exists());
}

/// C5: a store that already holds a manifest is refused, named, with the way to proceed; its
/// manifest and components are unchanged and nothing is added but the lock file.
#[test]
fn c5_an_existing_store_is_refused_and_left_unchanged() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let store = sandbox.dir("store");
    std::fs::write(store.join("manifest.json"), "{\"not\": \"touched\"}").unwrap();
    std::fs::write(store.join(format!("{}.wasm", "a".repeat(64))), b"\0asm").unwrap();
    let snapshot = |dir: &Path| -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.file_name() != LOCK_FILE)
            .map(|e| {
                (
                    e.file_name().into_string().unwrap(),
                    std::fs::read(e.path()).unwrap(),
                )
            })
            .collect()
    };
    let before = snapshot(&store);
    let output = sandbox.build(&[
        os("--replay"),
        replay.as_os_str(),
        os("--store"),
        store.as_os_str(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let named = format!("{} already holds a cache manifest", store.display());
    let remove = format!("or remove {} to rebuild it", store.display());
    assert_fails_with(&output, &[&named, "pass another --store DIR", &remove]);
    assert_eq!(snapshot(&store), before);
}

fn building_into(output: &Output) -> PathBuf {
    let stderr = text(&output.stderr);
    let line = stderr
        .lines()
        .find_map(|l| l.strip_prefix("building into "))
        .unwrap_or_else(|| panic!("no store line in: {stderr}"));
    PathBuf::from(line)
}

/// C6: the default store is `<state dir>/reasoning-cache/caches/<16 hex of sha256(query)>`:
/// the same for the same query, another for another query.
#[test]
fn c6_the_default_store_depends_only_on_the_query() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let expected = |query: &str| {
        let digest = hex::encode(Sha256::digest(query.as_bytes()));
        sandbox
            .state_base()
            .join("reasoning-cache/caches")
            .join(&digest[..16])
    };
    let first = sandbox.build(&[os("--replay"), replay.as_os_str()]);
    assert_fails_with(&first, &["no recorded response"]);
    assert_eq!(building_into(&first), expected(QUERY));
    assert!(expected(QUERY).is_dir());

    std::fs::write(sandbox.file("transcript"), "another transcript").unwrap();
    let second = sandbox.build(&[os("--replay"), replay.as_os_str()]);
    assert_eq!(building_into(&second), expected(QUERY));

    std::fs::write(sandbox.file("query"), "another query").unwrap();
    let third = sandbox.build(&[os("--replay"), replay.as_os_str()]);
    assert_eq!(building_into(&third), expected("another query"));
    assert!(expected("another query").is_dir());
    assert_ne!(expected(QUERY), expected("another query"));
}

/// E1: control and format characters in printed paths are escaped (the store path and an input
/// path), never printed raw.
#[test]
fn e1_control_characters_in_printed_paths_are_escaped() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let evil = "s\u{1b}[31m\u{7f}\u{85}\u{2028}\u{202e}t";
    let escaped = "s\\u{1b}[31m\\u{7f}\\u{85}\\u{2028}\\u{202e}t";
    let raw = |output: &Output| {
        let all = format!("{}{}", text(&output.stdout), text(&output.stderr));
        all.chars()
            .any(|c| (c.is_control() && c != '\n') || matches!(c, '\u{2028}' | '\u{202e}'))
    };

    // A store path may not hold a control character (refused, D53 d), but format characters
    // reach the build and are printed escaped.
    let store = sandbox.file("s\u{2028}\u{202e}t");
    let output = sandbox.build(&[
        os("--replay"),
        replay.as_os_str(),
        os("--store"),
        store.as_os_str(),
    ]);
    let shown = format!(
        "building into {}",
        sandbox.file("s\\u{2028}\\u{202e}t").display()
    );
    assert_fails_with(&output, &[&shown, "no recorded response"]);
    assert!(!raw(&output), "{:?}", text(&output.stderr));

    let output = run(sandbox.arc().args([
        os("build"),
        os("--query"),
        sandbox.file(evil).join("q").as_os_str(),
        os("--transcript"),
        os("t"),
        os("--golden"),
        os("g"),
    ]));
    assert_fails_with(
        &output,
        &[&format!(
            "--query {}",
            sandbox.file(escaped).join("q").display()
        )],
    );
    assert!(!raw(&output), "{:?}", text(&output.stderr));
}

/// D53 e: `arc build --help` says the embedder is a fake and the loader re-embeds.
#[test]
fn build_help_explains_the_fake_embedder() {
    let sandbox = Sandbox::new();
    let output = run(sandbox.arc().args(["build", "--help"]));
    assert!(output.status.success());
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("fake embedder") && stdout.contains("re-embeds"),
        "{stdout}"
    );
    assert!(stdout.contains("ARC_LIVE=1"), "{stdout}");
    // M5/02 A3, E2: the removed opt-in is gone; the setup of a live build is named.
    assert!(!stdout.contains("ARC_ALLOW_HOST_BUILD"), "{stdout}");
    for needle in [
        "scripts/container-image",
        "colima",
        "podman",
        "ARC_CONTAINER_RUNTIME",
        "D55 e",
    ] {
        assert!(stdout.contains(needle), "{needle}: {stdout}");
    }
}

/// `arc --help` prints the usage and exits 0.
#[test]
fn help_prints_the_usage() {
    let sandbox = Sandbox::new();
    for flag in ["--help", "-h"] {
        let output = run(sandbox.arc().arg(flag));
        assert_eq!(output.status.code(), Some(0));
        let stdout = text(&output.stdout);
        assert!(stdout.starts_with("usage:\n"), "{stdout}");
        assert!(stdout.contains("arc build --query FILE"), "{stdout}");
        // M5/02 A3: what a live build needs instead of the removed opt-in.
        assert!(!stdout.contains("ARC_ALLOW_HOST_BUILD"), "{stdout}");
        assert!(
            stdout.contains("container runtime") && stdout.contains("scripts/container-image"),
            "{stdout}"
        );
        assert!(stdout.contains("ARC_LIVE=1"), "{stdout}");
    }
}

/// `--store --replay DIR` must not take `--replay` as the store and fall through to the paid
/// client: a separated value that looks like a flag is a usage error, before any client.
#[test]
fn a_flag_taken_as_a_value_is_a_usage_error() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let output = sandbox.build(&[os("--store"), os("--replay"), replay.as_os_str()]);
    assert_eq!(output.status.code(), Some(2));
    assert_fails_with(&output, &["--store: the value --replay looks like a flag"]);
    // The usage names the live variables (M4/16 B5); neither live refusal is printed.
    let stderr = text(&output.stderr);
    assert!(!stderr.contains("live runs need"), "{stderr}");
    assert!(
        !stderr.contains("compiles model-written Rust on this machine,"),
        "{stderr}"
    );
    assert!(
        sandbox.home_entries().is_empty(),
        "{:?}",
        sandbox.home_entries()
    );
}

/// D53 order: without `--replay` (the live path) a bad input is reported as the input error,
/// not as the live gate's refusal, so the inputs are read before the client is built.
#[test]
fn a_bad_input_on_the_live_path_is_reported_before_the_live_gate() {
    let sandbox = Sandbox::new();
    let output = run(sandbox.arc().args([
        os("build"),
        os("--query"),
        sandbox.file("missing").as_os_str(),
        os("--transcript"),
        sandbox.file("transcript").as_os_str(),
        os("--golden"),
        sandbox.file("golden").as_os_str(),
    ]));
    assert_eq!(output.status.code(), Some(1));
    assert_fails_with(&output, &["--query", "cannot open"]);
    assert!(!text(&output.stderr).contains("ARC_LIVE"));
    sandbox.assert_home_empty();
}

/// D53 d: a store path with a control character (U+001F splits `CARGO_ENCODED_RUSTFLAGS` in
/// the guest build) is refused, escaped, before the client, the key or the store exist.
#[test]
fn a_store_path_with_a_control_character_is_refused_first() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let store = sandbox.file("s\u{1f}t");
    let output = sandbox.build(&[
        os("--replay"),
        replay.as_os_str(),
        os("--store"),
        store.as_os_str(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    let named = format!(
        "store directory {}: the path contains a control character",
        sandbox.file("s\\u{1f}t").display()
    );
    assert_fails_with(&output, &[&named, "pass another --store DIR"]);
    assert!(!text(&output.stderr).contains('\u{1f}'));
    assert!(!text(&output.stderr).contains("building into"));
    assert!(!store.exists());
    sandbox.assert_home_empty();
}

/// A toolchain that cannot be used is refused before the build, so no model call is made: with
/// an empty replay directory the first call would be a replay miss.
#[test]
fn an_unusable_toolchain_is_refused_before_any_model_call() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let empty = sandbox.dir("empty-rustup");
    let mut cmd = sandbox.arc();
    cmd.env("RUSTUP_HOME", &empty).arg("build");
    for name in ["query", "transcript", "golden"] {
        cmd.arg(format!("--{name}")).arg(sandbox.file(name));
    }
    let output = run(cmd.args([os("--replay"), replay.as_os_str()]));
    assert_eq!(output.status.code(), Some(1));
    assert_fails_with(&output, &["the guest toolchain cannot be used"]);
    let stderr = text(&output.stderr);
    assert!(!stderr.contains("no recorded response"), "{stderr}");
    assert!(!stderr.contains("building into"), "{stderr}");
    sandbox.assert_home_empty();
}

/// A non-UTF-8 `ARC_*`/`ANTHROPIC_*` value is an error naming only the variable, before any
/// client: it is never read as unset (a malformed `ARC_MONTHLY_BUDGET_USD` would otherwise
/// become the default ceiling).
#[test]
fn a_non_utf8_environment_variable_is_refused_by_name() {
    use std::os::unix::ffi::OsStringExt as _;
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    for extra in [&[][..], &[os("--replay"), replay.as_os_str()][..]] {
        let mut cmd = sandbox.arc();
        cmd.env(
            "ARC_MONTHLY_BUDGET_USD",
            std::ffi::OsString::from_vec(b"5\xff".to_vec()),
        )
        .arg("build");
        for name in ["query", "transcript", "golden"] {
            cmd.arg(format!("--{name}")).arg(sandbox.file(name));
        }
        let output = run(cmd.args(extra));
        assert_eq!(output.status.code(), Some(1));
        assert_fails_with(
            &output,
            &["environment variable(s) not valid UTF-8: ARC_MONTHLY_BUDGET_USD"],
        );
        let stderr = text(&output.stderr);
        assert!(!stderr.contains("ARC_LIVE=1"), "{stderr}");
        assert!(!stderr.contains("building into"), "{stderr}");
    }
    sandbox.assert_home_empty();
}

/// D53 d: a store directory that is group or world writable is refused with how to proceed.
#[test]
fn a_shared_store_directory_says_how_to_proceed() {
    let sandbox = Sandbox::new();
    let replay = sandbox.dir("replay");
    let store = sandbox.dir("store");
    std::fs::set_permissions(&store, std::fs::Permissions::from_mode(0o777)).unwrap();
    let output = sandbox.build(&[
        os("--replay"),
        replay.as_os_str(),
        os("--store"),
        store.as_os_str(),
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert_fails_with(
        &output,
        &["pass another --store DIR (a directory you own that is not group or world writable)"],
    );
}

/// The role table escapes model names from the environment (D53 f).
#[test]
fn the_role_table_escapes_model_names() {
    let sandbox = Sandbox::new();
    let output = run(sandbox
        .arc()
        .env("ARC_MODEL_TARGET", "m\u{1b}[31m\u{2028}x"));
    assert_eq!(output.status.code(), Some(0));
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("T (Target): m\\u{1b}[31m\\u{2028}x\n"),
        "{stdout}"
    );
    assert!(!stdout.contains('\u{1b}') && !stdout.contains('\u{2028}'));
}

/// A closed stdout or stderr (`arc | head`) never panics (exit 101): the documented exit
/// codes stay 0 and 2.
#[test]
fn a_closed_pipe_keeps_the_exit_code() {
    let sandbox = Sandbox::new();
    let closed = || {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        Stdio::from(writer)
    };
    for args in [&[][..], &["--help"][..], &["build", "--help"][..]] {
        let status = sandbox
            .arc()
            .args(args)
            .stdout(closed())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0), "{args:?}");
    }
    let status = sandbox
        .arc()
        .arg("frobnicate")
        .stdout(Stdio::null())
        .stderr(closed())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
}

/// The role table refuses a non-UTF-8 `ARC_*` value by name too (plain `arc`).
#[test]
fn the_role_table_refuses_a_non_utf8_variable() {
    use std::os::unix::ffi::OsStringExt as _;
    let sandbox = Sandbox::new();
    let output = run(sandbox.arc().env(
        "ARC_MODEL_TARGET",
        std::ffi::OsString::from_vec(b"m\xff".to_vec()),
    ));
    assert_eq!(output.status.code(), Some(1));
    assert_fails_with(
        &output,
        &["arc: environment variable(s) not valid UTF-8: ARC_MODEL_TARGET"],
    );
    assert_eq!(text(&output.stdout), "");
}

/// A running `arc` whose stdout and stderr are collected by threads, so the test can poll them.
struct Running {
    child: Child,
    stdout: Arc<Mutex<Vec<u8>>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    /// The collector threads; they end at EOF, once `arc` has exited.
    collectors: Vec<std::thread::JoinHandle<()>>,
}

impl Running {
    fn spawn(cmd: &mut Command) -> Self {
        let mut child = cmd
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut collectors = Vec::new();
        let mut collect = |mut from: Box<dyn std::io::Read + Send>| {
            let into = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::clone(&into);
            collectors.push(std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = from.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    sink.lock().unwrap().extend_from_slice(&buf[..n]);
                }
            }));
            into
        };
        let stdout = collect(Box::new(child.stdout.take().unwrap()));
        let stderr = collect(Box::new(child.stderr.take().unwrap()));
        Self {
            child,
            stdout,
            stderr,
            collectors,
        }
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.stderr.lock().unwrap()).into_owned()
    }

    fn stdout(&self) -> String {
        String::from_utf8_lossy(&self.stdout.lock().unwrap()).into_owned()
    }

    fn signal(&self, signal: rustix::process::Signal) {
        let pid = rustix::process::Pid::from_raw(i32::try_from(self.child.id()).unwrap()).unwrap();
        rustix::process::kill_process(pid, signal).unwrap();
    }

    /// Waits until stderr contains `needle`; fails (killing `arc`) after [`TIMEOUT`].
    #[track_caller]
    fn wait_for(&mut self, needle: &str) {
        let start = Instant::now();
        while !self.stderr().contains(needle) {
            if start.elapsed() > TIMEOUT {
                self.kill();
                panic!("{needle:?} not on stderr: {}", self.stderr());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The exit status, or a failure (killing `arc`) after `timeout`.
    #[track_caller]
    fn wait_exit(&mut self, timeout: Duration) -> ExitStatus {
        let start = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                // The collectors reach EOF now that `arc` has exited (no grandchild holds the
                // pipes): joining them means its last output has been read.
                for collector in self.collectors.drain(..) {
                    collector.join().unwrap();
                }
                return status;
            }
            if start.elapsed() > timeout {
                self.kill();
                panic!("arc did not exit within {timeout:?}: {}", self.stderr());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn kill(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// A store whose candidate builds wait on a lock the test holds (D50 refuses a FIFO fixture,
/// so the build is held in the guest build instead). `FunctionBuildConfig::new(store)` builds
/// under `<store>/.build` with its target root `<store>/.build/target`, and each candidate build
/// takes an exclusive, blocking `flock` on `.arc-function-build.lock` there (arc-host
/// `TARGET_LOCK`, D35) after creating its `src-*` build directory in its blocking task.
struct HeldStore {
    store: PathBuf,
    lock: Option<std::fs::File>,
}

impl HeldStore {
    fn new(sandbox: &Sandbox) -> Self {
        let store = sandbox.dir("store");
        let target = store.join(".build").join("target");
        for dir in [store.join(".build"), target.clone()] {
            std::fs::create_dir(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let lock = std::fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(target.join(".arc-function-build.lock"))
            .unwrap();
        lock.lock().unwrap();
        Self {
            store,
            lock: Some(lock),
        }
    }

    /// Waits until `arc`'s candidate build has started in its blocking task (its `src-*`
    /// directory exists): from then on it reaches the held lock and waits there whatever
    /// signals arrive, since a blocking task cannot be cancelled.
    #[track_caller]
    fn wait_until_blocked(&self, arc: &mut Running) {
        let build = self.store.join(".build");
        let start = Instant::now();
        loop {
            let started = std::fs::read_dir(&build).unwrap().any(|e| {
                e.unwrap()
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(b"src-")
            });
            if started {
                return;
            }
            assert!(
                arc.child.try_wait().unwrap().is_none(),
                "arc exited: {}",
                arc.stderr()
            );
            if start.elapsed() > TIMEOUT {
                arc.kill();
                panic!("arc never started a candidate build: {}", arc.stderr());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn release(&mut self) {
        self.lock.take();
    }
}

/// Signals always end `arc`: the first SIGINT/SIGTERM prints the stopping line at once, even
/// while the build is blocked (here a candidate build waiting on a lock the test holds, where
/// cleanup cannot finish), and a second one exits immediately with 130.
#[test]
fn c1_a_second_signal_exits_at_once() {
    use rustix::process::Signal;
    let fixtures = committed_fixtures();
    for (first, second, name) in [
        (Signal::INT, Signal::INT, "SIGINT"),
        (Signal::TERM, Signal::TERM, "SIGTERM"),
    ] {
        let sandbox = Sandbox::new();
        let mut held = HeldStore::new(&sandbox);
        let mut arc = Running::spawn(&mut build_command(&sandbox, &fixtures, &held.store));
        held.wait_until_blocked(&mut arc);
        arc.signal(first);
        arc.wait_for("stopping: cleaning up the build; press Ctrl-C again to exit now");
        // Still alive: the blocked build cannot be cleaned up yet.
        std::thread::sleep(Duration::from_millis(500));
        assert!(arc.child.try_wait().unwrap().is_none(), "{}", arc.stderr());
        arc.signal(second);
        let status = arc.wait_exit(Duration::from_secs(30));
        assert_eq!(status.code(), Some(130), "{}", arc.stderr());
        let again = format!("arc build: {name} again: exiting now without cleanup");
        assert!(arc.stderr().contains(&again), "{}", arc.stderr());
        let orphan = "a running guest build may keep going in the background, bounded by its CPU \
                      limit";
        assert!(arc.stderr().contains(orphan), "{}", arc.stderr());
        held.release();
    }
}

/// `arc build` itself stops the build on the first signal (D53): with the candidate build
/// waiting on a lock the test holds, SIGINT arrives while the build waits; once the lock is
/// released the dropped build future never reaches the save, the cleanup runs and `arc` exits
/// 130 with no manifest. (Without the stop path the replayed build would go on to the save
/// and exit 0.) Extends C1's replayed build.
#[test]
fn c1_the_first_signal_stops_the_build_and_exits_130() {
    let sandbox = Sandbox::new();
    let fixtures = committed_fixtures();
    let mut held = HeldStore::new(&sandbox);
    let store = held.store.clone();
    let mut arc = Running::spawn(&mut build_command(&sandbox, &fixtures, &store));
    held.wait_until_blocked(&mut arc);
    arc.signal(rustix::process::Signal::INT);
    arc.wait_for("stopping: cleaning up the build");
    held.release();
    let status = arc.wait_exit(TIMEOUT);
    let stderr = arc.stderr();
    assert_eq!(status.code(), Some(130), "{stderr}");
    assert!(
        stderr.contains(
            "arc build: interrupted (SIGINT); the build was stopped and its new components \
             removed"
        ),
        "{stderr}"
    );
    assert!(!store.join("manifest.json").exists());
    assert!(!arc.stdout().contains("cache built"), "{}", arc.stdout());
}
