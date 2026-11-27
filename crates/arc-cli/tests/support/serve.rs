//! What `e2e_serve_cli` (G4) and the fixture writers in `regenerate_embeddings` share: the
//! seed build (the committed `tests/fixtures/build` replay), the serve questions with the
//! replies their scripted T and S calls get, the committed serve fixtures and calibration, and
//! a sandbox that builds the cache with `arc build --replay` under a private `HOME`.
//!
//! Each binary that includes this file uses only part of it.
#![allow(
    dead_code,
    reason = "shared by several test binaries; each uses part of it"
)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

/// The seed build's query, transcript and golden label (as `e2e_build_cli`'s).
pub(crate) const QUERY: &str = "Maya picks 24 apples in the morning and 0.5 times as many in the \
                         afternoon. How many apples does she pick in total?";
pub(crate) const TRANSCRIPT: &str = "In the afternoon she picks 24 * 0.5 = 12 apples. In total she \
                              picks 24 + 12 = 36 apples. The answer is 36.";
pub(crate) const GOLDEN: &str = "36";
/// The seed entry's template and root, as the replayed build saves them.
pub(crate) const TEMPLATE: &str = "Maya picks {{1}} apples in the morning and {{2}} times as many in \
                            the afternoon. How many apples does she pick in total?";
pub(crate) const ROOT: &str =
    "compute the total picked when the afternoon amount is a fraction of the morning amount";

/// One scripted model reply of a serve, in call order.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Reply {
    /// T's IS2 extraction (`{"values": [...]}`).
    Extract(&'static str),
    /// T's equivalence verdict (`{"same_question": .., "differences": [..]}`).
    Equivalence(&'static str),
    /// S's text (a fallback).
    Source(&'static str),
}

impl Reply {
    /// The reply's text block.
    pub(crate) fn text(self) -> &'static str {
        match self {
            Self::Extract(t) | Self::Equivalence(t) | Self::Source(t) => t,
        }
    }

    /// Its usage: T replies 100 input and 50 output tokens, S replies 1000 and 500, so the
    /// printed costs count the calls per role.
    pub(crate) fn usage(self) -> (u32, u32) {
        match self {
            Self::Extract(_) | Self::Equivalence(_) => (100, 50),
            Self::Source(_) => (1000, 500),
        }
    }

    /// The model that answers it: T's and S's default roles (`claude-haiku-5-5`,
    /// `claude-opus-5-5`), which price the call (Codex r4 M5).
    pub(crate) fn model(self) -> &'static str {
        match self {
            Self::Extract(_) | Self::Equivalence(_) => "claude-haiku-5-5",
            Self::Source(_) => "claude-opus-5-5",
        }
    }

    /// The raw Messages API body the fixture replays.
    pub(crate) fn body(self) -> String {
        let (input, output) = self.usage();
        serde_json::json!({
            "id": "msg_test", "type": "message", "role": "assistant",
            "model": self.model(),
            "content": [{"type": "text", "text": self.text()}], "stop_reason": "end_turn",
            "usage": {"input_tokens": input, "output_tokens": output},
        })
        .to_string()
    }
}

/// One G4 question: its name (also its file name in the sandbox), its text and the replies its
/// serve gets, in order.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Case {
    pub(crate) name: &'static str,
    pub(crate) question: &'static str,
    pub(crate) replies: &'static [Reply],
}

const EXTRACT_SEED: Reply = Reply::Extract(r#"{"values":[24,0.5]}"#);
const SAME: Reply = Reply::Equivalence(r#"{"same_question":true,"differences":[]}"#);

/// The reworded seed (24, 0.5): T's extraction, then its equivalence verdict `same` (the
/// question is not the rendering): a hit, 36, `witnessed`.
pub(crate) const REWORDED: Case = Case {
    name: "reworded",
    question: "In the morning Maya picks 24 apples, and in the afternoon she picks 0.5 times \
               as many. What is the total number of apples she picks?",
    replies: &[EXTRACT_SEED, SAME],
};

/// The template with new numbers (30, 0.5): the question is the rendering, so D5's fast
/// accept serves it after the extraction alone: a hit, 45, `extrapolated`.
pub(crate) const NEW_NUMBERS: Case = Case {
    name: "new-numbers",
    question: "Maya picks 30 apples in the morning and 0.5 times as many in the afternoon. How \
               many apples does she pick in total?",
    replies: &[Reply::Extract(r#"{"values":[30,0.5]}"#)],
};

/// Reworded with new numbers (40, 0.25): extraction and equivalence: a hit, 50,
/// `extrapolated`.
pub(crate) const COMBINED: Case = Case {
    name: "combined",
    question: "In the morning Maya picks 40 apples, and in the afternoon she picks 0.25 times \
               as many. What is the total number of apples she picks?",
    replies: &[Reply::Extract(r#"{"values":[40,0.25]}"#), SAME],
};

/// An unrelated question: `below-threshold` at IS1, no T call, S answers.
pub(crate) const UNRELATED: Case = Case {
    name: "unrelated",
    question: "What is the capital of France?",
    replies: &[Reply::Source(
        "France's capital and largest city is Paris.\nThe answer is Paris.",
    )],
};

/// The extra-quantity near miss: T extracts the seed's values, D4 finds the question's `6`
/// unexplained (`unexplained-number`, no equivalence call), S answers.
pub(crate) const EXTRA_QUANTITY: Case = Case {
    name: "extra-quantity",
    question: "Maya picks 24 apples in the morning and 0.5 times as many in the afternoon, then \
               picks 6 more in the evening. How many apples does she pick in total?",
    replies: &[
        EXTRACT_SEED,
        Reply::Source(
            "Afternoon: 24 * 0.5 = 12. Evening: 6. Total: 24 + 12 + 6 = 42.\nThe answer is 42.",
        ),
    ],
};

/// The changed-unknown near miss: every number is explained, T's equivalence verdict is
/// `false` (`not-equivalent`), S answers.
pub(crate) const CHANGED_UNKNOWN: Case = Case {
    name: "changed-unknown",
    question: "Maya picks 24 apples in the morning and 0.5 times as many in the afternoon. How \
               many apples does she pick in the afternoon?",
    replies: &[
        EXTRACT_SEED,
        Reply::Equivalence(
            r#"{"same_question":false,"differences":["asks for the afternoon amount, not the total"]}"#,
        ),
        Reply::Source("In the afternoon she picks 24 * 0.5 = 12 apples.\nThe answer is 12."),
    ],
};

/// Every G4 question, in the order the writer and the test serve them.
pub(crate) const CASES: [Case; 6] = [
    REWORDED,
    NEW_NUMBERS,
    COMBINED,
    UNRELATED,
    EXTRA_QUANTITY,
    CHANGED_UNKNOWN,
];

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The committed replay fixtures of the seed build.
pub(crate) fn build_fixtures() -> PathBuf {
    manifest().join("tests/fixtures/build")
}

/// The committed replay fixtures of the serves: the LLM fixtures of [`CASES`] and
/// `embeddings/` (the build's records plus one per question).
pub(crate) fn serve_fixtures() -> PathBuf {
    manifest().join("tests/fixtures/serve")
}

/// The committed calibration (the pinned 768-d profile; `min_score` between the unrelated
/// question's score and the lowest of the others).
pub(crate) fn calibration() -> PathBuf {
    manifest().join("tests/data/serve-calibration.json")
}

/// A temp directory only its owner can use, whatever the umask.
pub(crate) fn private_tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap()
}

fn real_var(name: &str, default: &str) -> PathBuf {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map_or_else(
            || PathBuf::from(std::env::var_os("HOME").unwrap()).join(default),
            PathBuf::from,
        )
}

/// Kills an `arc` run that does not finish (a replayed build compiles its guest).
pub(crate) const TIMEOUT: Duration = Duration::from_secs(170);

/// A private `HOME` and files directory (the seed inputs and one file per question).
#[derive(Debug)]
pub(crate) struct Sandbox {
    pub(crate) home: tempfile::TempDir,
    pub(crate) files: tempfile::TempDir,
}

impl Sandbox {
    pub(crate) fn new() -> Self {
        let files = private_tempdir();
        for (name, text) in [
            ("query", QUERY),
            ("transcript", TRANSCRIPT),
            ("golden", GOLDEN),
        ] {
            std::fs::write(files.path().join(name), text).unwrap();
        }
        for case in CASES {
            std::fs::write(files.path().join(case.name), case.question).unwrap();
        }
        Self {
            home: private_tempdir(),
            files,
        }
    }

    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.files.path().join(name)
    }

    /// `<state dir>` as `dirs` resolves it under this `HOME` (macOS has no state dir).
    pub(crate) fn state_base(&self) -> PathBuf {
        if cfg!(target_os = "macos") {
            self.home.path().join("Library/Application Support")
        } else {
            self.home.path().join("state")
        }
    }

    /// The store key `arc build` created under this `HOME`.
    pub(crate) fn key_path(&self) -> PathBuf {
        self.state_base().join("reasoning-cache/store.key")
    }

    /// `ServeLog::user`'s directory under this `HOME`.
    pub(crate) fn log_dir(&self) -> PathBuf {
        self.state_base().join("reasoning-cache/serve-log")
    }

    /// `arc` with only `PATH`, this `HOME` and its XDG directories, and the real `CARGO_HOME`
    /// and `RUSTUP_HOME` (the guest build): no `ARC_LIVE`, key, budget or weights.
    pub(crate) fn arc(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_arc"));
        cmd.env_clear()
            .current_dir(self.files.path())
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", self.home.path())
            .env("XDG_STATE_HOME", self.home.path().join("state"))
            .env("XDG_DATA_HOME", self.home.path().join("data"))
            .env("CARGO_HOME", real_var("CARGO_HOME", ".cargo"))
            .env("RUSTUP_HOME", real_var("RUSTUP_HOME", ".rustup"))
            .stdin(Stdio::null());
        cmd
    }

    /// Builds the seed cache into `<files>/store` with `arc build --replay` on the committed
    /// build fixtures and returns the store.
    pub(crate) fn build_store(&self) -> PathBuf {
        self.build_store_with(&[], "store")
    }

    /// [`Self::build_store`] into `<files>/<name>` with `extra` appended to the build.
    pub(crate) fn build_store_with(&self, extra: &[&str], name: &str) -> PathBuf {
        let store = self.file(name);
        let mut cmd = self.arc();
        cmd.arg("build");
        for name in ["query", "transcript", "golden"] {
            cmd.arg(format!("--{name}")).arg(self.file(name));
        }
        cmd.arg("--replay")
            .arg(build_fixtures())
            .arg("--store")
            .arg(&store)
            .args(extra);
        let out = run(&mut cmd);
        assert!(
            out.status.success(),
            "the seed build failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        store
    }

    /// `arc serve --replay <committed serve fixtures>` of `question` (a file name in the
    /// sandbox) on `store` with the committed calibration, `extra` appended.
    pub(crate) fn serve(&self, store: &Path, question: &str, extra: &[&str]) -> Output {
        let mut cmd = self.arc();
        cmd.arg("serve")
            .arg("--question")
            .arg(self.file(question))
            .arg("--store")
            .arg(store)
            .arg("--calibration")
            .arg(calibration())
            .arg("--replay")
            .arg(serve_fixtures())
            .args(extra);
        run(&mut cmd)
    }
}

/// Runs `cmd` with piped output; kills it (by its own PID) and fails after [`TIMEOUT`].
pub(crate) fn run(cmd: &mut Command) -> Output {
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
