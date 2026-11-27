//! `arc serve` and `arc build` through the binary (M5/08g): usage errors, G3's
//! `--source-model` refusal, G1's live calibration trust and G5's serve-log store-path rule
//! (`e2e_serve_cli` serves built caches).
//! Every run has a private `HOME`, `XDG_STATE_HOME` and `XDG_DATA_HOME` (never the user's), no
//! `ARC_LIVE`, key or budget variable, and stops before any client: no network, no weights.
//! (Not an `e2e*` binary: it runs in `scripts/gate test`.)

#![allow(clippy::unwrap_used, clippy::panic)]

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// Kills a run that does not finish (a blocked open must not hang the suite).
const TIMEOUT: Duration = Duration::from_secs(120);

/// Where a replay serve that passed its input and store-path checks stops in this sandbox:
/// its embedder (the replay directory has no `embeddings/`), after the store-path checks.
const NOT_YET: &str = "--embedder recorded";

fn private_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

/// A private `HOME` and a private files directory (inputs, replay directory, aliases).
struct Sandbox {
    home: tempfile::TempDir,
    files: tempfile::TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let files = private_tempdir();
        for (name, text) in [
            ("query", "What is 1/2 + 1/3?"),
            ("transcript", "1/2 + 1/3 = 5/6.\nAnswer: 5/6"),
            ("golden", "5/6"),
            ("question", "What is 1/4 + 1/3?"),
        ] {
            std::fs::write(files.path().join(name), text).unwrap();
        }
        let calibration = files.path().join("calibration");
        std::fs::write(&calibration, b"{}").unwrap();
        std::fs::set_permissions(&calibration, std::fs::Permissions::from_mode(0o600)).unwrap();
        // No `embeddings/`: a build that gets past G5 stops at its embedder (D63 g), before
        // the client, the toolchain or the key.
        std::fs::create_dir(files.path().join("replay")).unwrap();
        Self {
            home: private_tempdir(),
            files,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.files.path().join(name)
    }

    /// `<state dir>` as `dirs` resolves it under this `HOME` (macOS has no state dir).
    fn state_base(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.path().join("Library/Application Support")
        } else {
            self.home.path().join("state")
        }
    }

    /// `<state dir>/reasoning-cache` (the key's directory; the log's parent).
    fn app_dir(&self) -> PathBuf {
        self.state_base().join("reasoning-cache")
    }

    /// `ServeLog::user`'s directory under this `HOME`.
    fn log_dir(&self) -> PathBuf {
        self.app_dir().join("serve-log")
    }

    fn arc(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_arc"));
        cmd.env_clear()
            .current_dir(self.files.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .stdin(Stdio::null());
        cmd
    }

    /// `arc build --replay <replay>` on the three files, `extra` appended.
    fn build(&self, extra: &[&str]) -> Output {
        let mut cmd = self.arc();
        cmd.arg("build");
        for name in ["query", "transcript", "golden"] {
            cmd.arg(format!("--{name}")).arg(self.file(name));
        }
        cmd.arg("--replay").arg(self.file("replay")).args(extra);
        run(&mut cmd)
    }

    /// `arc serve` with the question and calibration, `extra` appended.
    fn serve(&self, extra: &[&str]) -> Output {
        let mut cmd = self.arc();
        cmd.arg("serve")
            .arg("--question")
            .arg(self.file("question"))
            .arg("--calibration")
            .arg(self.file("calibration"))
            .args(extra);
        run(&mut cmd)
    }

    /// Every path under `HOME` with its bytes (`None` for a directory) and mode.
    fn snapshot(&self) -> BTreeMap<PathBuf, (Option<Vec<u8>>, u32)> {
        let mut found = BTreeMap::new();
        let mut stack = vec![self.home.path().to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                let bytes = if meta.is_dir() {
                    stack.push(path.clone());
                    None
                } else {
                    Some(std::fs::read(&path).unwrap_or_default())
                };
                found.insert(path, (bytes, meta.permissions().mode()));
            }
        }
        found
    }

    /// Creates `<state dir>/reasoning-cache` (`0700`) and, with `log`, the log directory with
    /// two log files in it.
    fn make_state(&self, log: bool) {
        std::fs::create_dir_all(self.app_dir()).unwrap();
        std::fs::set_permissions(self.app_dir(), std::fs::Permissions::from_mode(0o700)).unwrap();
        if log {
            std::fs::create_dir(self.log_dir()).unwrap();
            std::fs::set_permissions(self.log_dir(), std::fs::Permissions::from_mode(0o700))
                .unwrap();
            std::fs::write(self.log_dir().join("serve.jsonl"), b"{\"v\":1}\n").unwrap();
            std::fs::write(self.log_dir().join("serve.1.jsonl"), b"{\"v\":0}\n").unwrap();
            // Explicit modes, whatever the umask: a test relies on the writer refusing a log
            // file other users can read (Codex r4 minor 2).
            for name in ["serve.jsonl", "serve.1.jsonl"] {
                let file = self.log_dir().join(name);
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
    }
}

fn run(cmd: &mut Command) -> Output {
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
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

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

fn path_str(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// G3, Codex spec M5: a refused `--source-model` is a usage error (exit 2) before anything is
/// created, the store key and the default store included; the value is never echoed.
#[test]
fn invalid_source_model_leaves_fresh_state_directory_untouched() {
    let hf = format!("hf_{}", "Ab1".repeat(12));
    for bad in ["sk-ant-api03-abcdef", hf.as_str(), "has space", "x-api-key"] {
        let s = Sandbox::new();
        let out = s.build(&["--source-model", bad]);
        assert_eq!(out.status.code(), Some(2), "{bad}: {}", stderr(&out));
        let err = stderr(&out);
        assert!(
            err.contains("--source-model: the value (not shown)"),
            "{err}"
        );
        assert!(!err.contains(bad), "{bad} echoed: {err}");
        assert!(s.snapshot().is_empty(), "{bad}: {:?}", s.snapshot());
    }
    // Before the subcommand, separated (08g Codex r4 C1): the value is not taken as the
    // subcommand and named.
    let s = Sandbox::new();
    let out = run(s
        .arc()
        .args(["--source-model", "SYNTHETIC_SENTINEL", "build"]));
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(
        !stderr(&out).contains("SYNTHETIC_SENTINEL"),
        "{}",
        stderr(&out)
    );
    assert!(s.snapshot().is_empty());
}

/// G1: missing flags and `--embedder recorded` without `--replay` are usage errors (exit 2),
/// nothing created under `HOME`.
#[test]
fn serve_usage_errors() {
    let s = Sandbox::new();
    let store = path_str(&s.file("store")).to_owned();
    let question = path_str(&s.file("question")).to_owned();
    let calibration = path_str(&s.file("calibration")).to_owned();
    let cases: [(&[&str], &str); 4] = [
        (
            &["serve", "--store", &store, "--calibration", &calibration],
            "missing --question FILE",
        ),
        (
            &[
                "serve",
                "--question",
                &question,
                "--calibration",
                &calibration,
            ],
            "missing --store DIR",
        ),
        (
            &["serve", "--question", &question, "--store", &store],
            "missing --calibration FILE",
        ),
        (
            &[
                "serve",
                "--question",
                &question,
                "--store",
                &store,
                "--calibration",
                &calibration,
                "--embedder",
                "recorded",
            ],
            "--replay",
        ),
    ];
    for (args, needle) in cases {
        let out = run(s.arc().args(args));
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains(needle), "{needle}: {}", stderr(&out));
        assert!(stderr(&out).contains("usage:"), "{}", stderr(&out));
    }
    let out = s.serve(&["--store", &store, "--max-serve-cost", "1e9"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(s.snapshot().is_empty());
    let out = run(s.arc().args(["serve", "--help"]));
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("--calibration FILE")
    );
}

/// G1 calibration trust through the binary: a group-writable calibration on a live serve is
/// refused (exit 1) before the client, with no live variable set and nothing created; the
/// same file on a replay serve is read and the serve reaches its next step.
#[test]
fn live_group_writable_calibration_refused_before_client() {
    let s = Sandbox::new();
    std::fs::set_permissions(
        s.file("calibration"),
        std::fs::Permissions::from_mode(0o620),
    )
    .unwrap();
    let store = path_str(&s.file("store")).to_owned();
    let out = s.serve(&["--store", &store]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("--calibration"), "{err}");
    assert!(err.contains("group or world writable"), "{err}");
    assert!(!err.contains("ARC_LIVE"), "{err}");
    assert!(s.snapshot().is_empty());
    let replay = path_str(&s.file("replay")).to_owned();
    let out = s.serve(&["--store", &store, "--replay", &replay]);
    assert!(stderr(&out).contains(NOT_YET), "{}", stderr(&out));
}

/// `base` then `extra`.
fn joined<'a>(base: &[&'a str], extra: &[&'a str]) -> Vec<&'a str> {
    [base, extra].concat()
}

/// M5/10b2 B1 (`serve_trace_flag_and_env`): `--trace` and `ARC_TRACE` on serve as on build. A
/// bad level is a usage error (exit 2) and a bad `ARC_TRACE` an environment error naming only
/// the variable (exit 1), both before anything is read or created; the flag wins over a bad
/// variable, and a valid flag or variable lets the serve reach its next step.
#[test]
fn serve_trace_flag_and_env() {
    let s = Sandbox::new();
    let store = path_str(&s.file("store")).to_owned();
    let replay = path_str(&s.file("replay")).to_owned();
    let base = ["--store", store.as_str(), "--replay", replay.as_str()];
    let with = |extra: &[&'static str]| joined(&base, extra);
    for bad in ["loud", "INFO", ""] {
        let out = s.serve(&with(&["--trace", bad]));
        assert_eq!(out.status.code(), Some(2), "{bad:?}: {}", stderr(&out));
        assert!(stderr(&out).contains("--trace"), "{}", stderr(&out));
    }
    let out = s.serve(&with(&["--trace", "info", "--trace", "debug"]));
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("--trace given more than once"));
    let mut cmd = s.arc();
    cmd.env("ARC_TRACE", "loud-SECRET")
        .arg("serve")
        .arg("--question")
        .arg(s.file("question"))
        .arg("--calibration")
        .arg(s.file("calibration"))
        .args(base);
    let out = run(&mut cmd);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("ARC_TRACE") && !err.contains("SECRET"),
        "{err}"
    );
    assert!(!err.contains(NOT_YET), "{err}");
    assert!(s.snapshot().is_empty());
    // The flag wins over the bad variable; a valid variable alone is accepted.
    let mut cmd = s.arc();
    cmd.env("ARC_TRACE", "loud")
        .arg("serve")
        .arg("--question")
        .arg(s.file("question"))
        .arg("--calibration")
        .arg(s.file("calibration"))
        .args(with(&["--trace", "info"]));
    let out = run(&mut cmd);
    assert!(stderr(&out).contains(NOT_YET), "{}", stderr(&out));
    let mut cmd = s.arc();
    cmd.env("ARC_TRACE", "debug")
        .arg("serve")
        .arg("--question")
        .arg(s.file("question"))
        .arg("--calibration")
        .arg(s.file("calibration"))
        .args(base);
    let out = run(&mut cmd);
    assert!(stderr(&out).contains(NOT_YET), "{}", stderr(&out));
}

/// The store paths G5 must refuse for a log directory at `log` (present or not) under
/// `app` (`<state dir>/reasoning-cache`, present): equal, inside and containing, each as
/// written, through a symlink to `app` and as a case variant.
fn overlapping_stores(s: &Sandbox) -> Vec<PathBuf> {
    let alias = s.file("alias");
    if !alias.exists() {
        std::os::unix::fs::symlink(s.app_dir(), &alias).unwrap();
    }
    let upper = s.state_base().join("REASONING-CACHE").join("Serve-Log");
    vec![
        s.log_dir(),
        s.log_dir().join("store"),
        s.app_dir(),
        alias.join("serve-log"),
        alias.join("serve-log").join("store"),
        alias.clone(),
        upper.clone(),
        upper.join("store"),
        s.state_base().join("REASONING-CACHE"),
    ]
}

/// G5 (D67 e, f): both commands refuse a store that is, lies inside or contains the serve
/// log directory, through a symlink and a case variant, with the log directory present and
/// absent; exit 1, both paths named, and nothing under `HOME` created or changed (the log
/// files included, byte for byte).
#[test]
fn serve_log_directory_cannot_be_used_as_store() {
    for log_present in [true, false] {
        let s = Sandbox::new();
        s.make_state(log_present);
        let before = s.snapshot();
        let replay = path_str(&s.file("replay")).to_owned();
        for store in overlapping_stores(&s) {
            let store = path_str(&store).to_owned();
            for (command, out) in [
                ("build", s.build(&["--store", &store])),
                ("serve", s.serve(&["--store", &store, "--replay", &replay])),
                ("live serve", s.serve(&["--store", &store])),
            ] {
                let err = stderr(&out);
                let what = format!("{command} {store} (log present: {log_present})");
                assert_eq!(out.status.code(), Some(1), "{what}: {err}");
                assert!(
                    err.contains("serve log directory") && err.contains(&store),
                    "{what}: {err}"
                );
                assert!(err.contains(path_str(&s.log_dir())), "{what}: {err}");
                assert!(!err.contains(NOT_YET), "{what}: {err}");
                assert_eq!(s.snapshot(), before, "{what}: HOME changed");
            }
        }
        // A store beside the log directory is not refused by G5: the serve and the build
        // reach their embedder (no `embeddings/` in the replay directory). The serve's
        // embedder error is logged (one error record, G5), so the snapshot is taken again.
        let beside = path_str(&s.state_base().join("other-store")).to_owned();
        let out = s.serve(&["--store", &beside, "--replay", &replay]);
        assert!(stderr(&out).contains(NOT_YET), "{}", stderr(&out));
        let log = std::fs::read_to_string(s.log_dir().join("serve.jsonl")).unwrap();
        if log_present {
            // The test's log files are `0644`, which the writer refuses: a log failure,
            // printed, the exit code unchanged (F4).
            assert!(
                stderr(&out).contains("the serve log was not written"),
                "{}",
                stderr(&out)
            );
            assert_eq!(log, "{\"v\":1}\n");
        } else {
            let last: serde_json::Value = serde_json::from_str(&log).unwrap();
            assert_eq!(last["reason"], "embedder", "{log}");
        }
        assert_eq!(out.status.code(), Some(1));
        let before = s.snapshot();
        let out = s.build(&["--store", &beside]);
        assert!(!stderr(&out).contains("serve log"), "{}", stderr(&out));
        assert!(stderr(&out).contains("embed"), "{}", stderr(&out));
        assert_eq!(s.snapshot(), before);
    }
}

/// G5, Codex spec M2: a log path that cannot be resolved (a dangling symlink at the log
/// directory) is a log failure, not a refusal: the serve notes it and goes on (to the stub),
/// the build goes on to its embedder. A store path that cannot be resolved is refused.
#[test]
fn an_unresolvable_log_directory_is_not_a_refusal_but_an_unresolvable_store_is() {
    let s = Sandbox::new();
    s.make_state(false);
    std::os::unix::fs::symlink(s.file("nowhere"), s.log_dir()).unwrap();
    let replay = path_str(&s.file("replay")).to_owned();
    let store = path_str(&s.file("store")).to_owned();
    let out = s.serve(&["--store", &store, "--replay", &replay]);
    let err = stderr(&out);
    assert!(err.contains("the serve log is not written"), "{err}");
    assert!(err.contains(NOT_YET), "{err}");
    let out = s.build(&["--store", &store]);
    let err = stderr(&out);
    assert!(err.contains("note: the serve log directory"), "{err}");
    assert!(err.contains("embed"), "{err}");
    assert!(!s.file("store").exists());
    // 08g Codex r1a 5: a dangling log link whose target is the missing store (or lies inside
    // it, through a relative target and a second dangling link) is refused: creating the
    // store would make it the log directory.
    std::fs::remove_file(s.log_dir()).unwrap();
    std::os::unix::fs::symlink(s.file("store"), s.log_dir()).unwrap();
    let hop = s.file("hop");
    let relative_hop = s.app_dir().join("hop");
    std::os::unix::fs::symlink(s.file("store").join("log"), &hop).unwrap();
    for (link_target, label) in [(None, "direct"), (Some(&hop), "two hops, relative")] {
        if let Some(target) = link_target {
            std::fs::remove_file(s.log_dir()).unwrap();
            std::os::unix::fs::symlink(target, &relative_hop).unwrap();
            std::os::unix::fs::symlink("hop", s.log_dir()).unwrap();
        }
        for (command, out) in [
            ("build", s.build(&["--store", &store])),
            ("serve", s.serve(&["--store", &store, "--replay", &replay])),
        ] {
            let err = stderr(&out);
            assert_eq!(out.status.code(), Some(1), "{label}, {command}: {err}");
            assert!(
                err.contains("leads through a dangling link"),
                "{label}: {err}"
            );
            assert!(!s.file("store").exists(), "{label}, {command}");
        }
    }
    std::fs::remove_file(&relative_hop).unwrap();
    // A dangling symlink as the store: refused by both.
    std::fs::remove_file(s.log_dir()).unwrap();
    let dangling = s.file("dangling-store");
    std::os::unix::fs::symlink(s.file("nowhere"), &dangling).unwrap();
    let dangling = path_str(&dangling).to_owned();
    for out in [
        s.build(&["--store", &dangling]),
        s.serve(&["--store", &dangling, "--replay", &replay]),
    ] {
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(1), "{err}");
        assert!(err.contains("cannot resolve"), "{err}");
        assert!(!err.contains(NOT_YET), "{err}");
    }
}

/// B8 through the binary: `arc solve --replay` on the committed serve fixtures' S reply (the
/// `unrelated` question) exits 0 with one `answer` line and the transcript written `0600`; the
/// same `--out` again is refused (exit 1, one `arc solve:` line, the file kept); `--max-cost`
/// over $0.50 is a usage error (exit 2). Replay: no network, no key.
#[test]
fn solve_replayed_through_the_binary() {
    let s = Sandbox::new();
    std::fs::write(s.file("unrelated"), "What is the capital of France?").unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/serve");
    let solve = |extra: &[&str]| {
        let mut cmd = s.arc();
        cmd.arg("solve")
            .arg("--question")
            .arg(s.file("unrelated"))
            .arg("--out")
            .arg(s.file("transcript.txt"))
            .arg("--replay")
            .arg(&fixtures)
            .args(extra);
        run(&mut cmd)
    };
    let out = solve(&[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "answer Paris\n");
    let transcript = s.file("transcript.txt");
    let text = std::fs::read_to_string(&transcript).unwrap();
    assert!(text.ends_with("The answer is Paris."), "{text}");
    let mode = std::fs::metadata(&transcript).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    let out = solve(&[]);
    let err = stderr(&out);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.starts_with("arc solve: --out "), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
    assert_eq!(out.stdout, b"");
    assert_eq!(std::fs::read_to_string(&transcript).unwrap(), text);

    std::fs::remove_file(&transcript).unwrap();
    let out = solve(&["--max-cost", "0.51"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(!transcript.exists());
}

/// The committed showcase variant `01-same.txt` (B7's set holds every `variants/*.txt`).
const DEMO_VARIANT: &[u8] = include_bytes!("../../../demo/showcase/variants/01-same.txt");

/// B7's warning line (printed once when `--record-fixtures` is accepted).
const RECORD_WARNING: &str = "arc serve: warning: --record-fixtures:";

/// `arc serve --record-fixtures` with a paid, recording environment (a test key that is never
/// used: every run here stops before the client), `extra` appended.
fn serve_recording(s: &Sandbox, extra: &[&str]) -> Output {
    let mut cmd = s.arc();
    cmd.env("ARC_LIVE", "1")
        .env("ANTHROPIC_API_KEY", "sk-ant-test-not-a-real-key")
        .env("ARC_BUDGET_USD", "1")
        .env("ARC_RECORD", "1")
        .env("ARC_FIXTURES_DIR", s.file("fixtures"))
        .arg("serve")
        .arg("--question")
        .arg(s.file("question"))
        .arg("--calibration")
        .arg(s.file("calibration"))
        .arg("--store")
        .arg(s.file("store"))
        .arg("--record-fixtures")
        .args(extra);
    run(&mut cmd)
}

/// M5/10b2 B7 (`serve_record_fixtures_*`): refused with `--replay` (usage, exit 2); a question
/// that is not a committed variant is refused (exit 1, nothing created, the question never
/// echoed, no warning); a committed variant gets the warning once and goes on (here to the
/// embedder, which has no weights: nothing is sent).
#[test]
fn serve_record_fixtures_through_the_binary() {
    let s = Sandbox::new();
    let replay = path_str(&s.file("replay")).to_owned();
    let out = serve_recording(&s, &["--replay", &replay]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("--replay"), "{}", stderr(&out));
    assert!(s.snapshot().is_empty());

    let out = serve_recording(&s, &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("--record-fixtures records only the committed showcase questions"),
        "{err}"
    );
    assert!(!err.contains("1/4 + 1/3"), "{err}");
    assert!(!err.contains(RECORD_WARNING), "{err}");
    assert_eq!(out.stdout, b"");
    assert!(s.snapshot().is_empty());
    assert!(!s.file("fixtures").exists() && !s.file("store").exists());

    std::fs::write(s.file("question"), DEMO_VARIANT).unwrap();
    let out = serve_recording(&s, &[]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let err = stderr(&out);
    assert_eq!(err.matches(RECORD_WARNING).count(), 1, "{err}");
    assert!(err.contains("raw question included"), "{err}");
    assert!(err.contains("nothing was sent"), "{err}");
    assert!(!s.file("fixtures").exists(), "{err}");
}
