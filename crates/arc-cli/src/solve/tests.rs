//! `arc solve` (B8): a replayed S reply written `0600` with its escaped `answer` line, an
//! existing `--out` refused, and S's checks (E5: `end_turn`, at most 64 KiB) refusing with no
//! file. Replies are the committed serve fixtures or written here at S's request key.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use arc_llm::replay::request_key;
use arc_serve::MAX_SOURCE_TEXT;

use super::*;
use crate::args::MAX_SOLVE_COST_USD;

/// The committed serve fixtures (08g): they hold S's reply to [`UNRELATED`].
fn serve_fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/serve")
}

/// The serve fixtures' S question (`tests/support/serve.rs`'s `UNRELATED`).
const UNRELATED: &str = "What is the capital of France?";

/// A private directory with the question file; `--out` and a replay directory go in it.
struct Files {
    dir: tempfile::TempDir,
}

impl Files {
    fn new(question: &str) -> Self {
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        std::fs::write(dir.path().join("question"), question).unwrap();
        std::fs::create_dir(dir.path().join("replay")).unwrap();
        Self { dir }
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("transcript.txt")
    }

    fn replay(&self) -> PathBuf {
        self.dir.path().join("replay")
    }

    /// Writes S's reply to this question into [`Self::replay`] at its request key: `text`,
    /// with `stop_reason`.
    fn script(&self, text: &str, stop_reason: &str) {
        let question = std::fs::read_to_string(self.dir.path().join("question")).unwrap();
        let client = crate::build::client(Some(&self.replay()), &|_| None).unwrap();
        let cap = MaxServeCost::from_usd(REPLAY_CAP_USD).unwrap();
        let budget = ServeBudget::new(cap, &question, &client, &BuilderConfig::default()).unwrap();
        let request = budget.source_request();
        let body = serde_json::json!({
            "id": "msg_test", "type": "message", "role": "assistant",
            "model": request.model,
            "content": [{"type": "text", "text": text}], "stop_reason": stop_reason,
            "usage": {"input_tokens": 1000, "output_tokens": 500},
        })
        .to_string();
        let fixture = serde_json::json!({
            "v": 2,
            "request": request,
            "responses": [{"status": 200, "body": body}],
        });
        let key = request_key(request).unwrap();
        let path = self.replay().join(format!("{key}.json"));
        std::fs::write(path, serde_json::to_vec_pretty(&fixture).unwrap()).unwrap();
    }

    /// `arc solve --replay DIR`: the result and stdout.
    fn solve(&self, replay: &Path) -> (Result<(), RunError>, String) {
        let mut out = Vec::new();
        let result = self.solve_to(replay, &mut out);
        (result, String::from_utf8(out).unwrap())
    }

    /// [`Self::solve`] writing stdout to `out`.
    fn solve_to(&self, replay: &Path, out: &mut dyn Write) -> Result<(), RunError> {
        let args = SolveArgs {
            question: self.dir.path().join("question"),
            out: self.out(),
            replay: Some(replay.to_path_buf()),
            max_cost: MaxServeCost::from_usd(MAX_SOLVE_COST_USD).unwrap(),
        };
        run_with(&args, &|_| None, out)
    }
}

/// A stdout whose writes fail (not a closed pipe) after `ok` successful ones.
pub(crate) struct FailingOut {
    pub(crate) ok: usize,
}

impl Write for FailingOut {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.ok == 0 {
            return Err(io::Error::other("stdout failed"));
        }
        self.ok -= 1;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn solve_replayed_reply_is_written_0600_with_its_answer_line() {
    let files = Files::new(UNRELATED);
    let (result, stdout) = files.solve(&serve_fixtures());
    result.unwrap();
    assert_eq!(stdout, "answer Paris\n");
    assert_eq!(
        std::fs::read_to_string(files.out()).unwrap(),
        "France's capital and largest city is Paris.\nThe answer is Paris."
    );
    let mode = std::fs::metadata(files.out()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn solve_answer_line_is_escaped_and_none_without_one() {
    let files = Files::new("odd question");
    files.script("Working.\nThe answer is a\\b\u{202e}c\u{7f}.", "end_turn");
    let (result, stdout) = files.solve(&files.replay());
    result.unwrap();
    assert_eq!(stdout, "answer a\\\\b\\u{202e}c\\u{7f}\n");
    // S's text is written as S wrote it (the file is not a terminal).
    assert!(
        std::fs::read_to_string(files.out())
            .unwrap()
            .ends_with("c\u{7f}.")
    );

    let files = Files::new("no answer line");
    files.script("I cannot tell.", "end_turn");
    let (result, stdout) = files.solve(&files.replay());
    result.unwrap();
    assert_eq!(stdout, "answer none\n");
    assert_eq!(
        std::fs::read_to_string(files.out()).unwrap(),
        "I cannot tell."
    );
}

#[test]
fn solve_never_overwrites_out() {
    let files = Files::new(UNRELATED);
    std::fs::write(files.out(), "keep").unwrap();
    let (result, stdout) = files.solve(&serve_fixtures());
    let e = result.unwrap_err();
    assert_eq!(e.code, 1);
    assert!(e.message.contains("already exists"), "{}", e.message);
    assert!(e.message.contains("nothing was sent"), "{}", e.message);
    assert_eq!(stdout, "");
    assert_eq!(std::fs::read_to_string(files.out()).unwrap(), "keep");
}

#[test]
fn solve_refuses_a_reply_failing_s_checks_and_writes_nothing() {
    let over = format!(
        "{}\nThe answer is 1.",
        "x".repeat(MAX_SOURCE_TEXT + 1 - "\nThe answer is 1.".len())
    );
    assert_eq!(over.len(), MAX_SOURCE_TEXT + 1);
    let at_cap = &over[1..];
    for (text, stop, refused) in [
        (over.as_str(), "end_turn", true),
        ("The answer is 1.", "max_tokens", true),
        (at_cap, "end_turn", false),
    ] {
        let files = Files::new("checked question");
        files.script(text, stop);
        let (result, stdout) = files.solve(&files.replay());
        if refused {
            let e = result.unwrap_err();
            assert_eq!(e.code, 1);
            assert!(e.message.starts_with("the source model: "), "{}", e.message);
            assert_eq!(stdout, "");
            assert!(!files.out().exists(), "{stop}: nothing is written");
        } else {
            result.unwrap();
            assert_eq!(stdout, "answer 1\n");
            assert_eq!(std::fs::read(files.out()).unwrap().len(), MAX_SOURCE_TEXT);
        }
    }
}

#[test]
fn solve_refuses_a_blank_or_oversized_question_before_any_client() {
    let config = BuilderConfig::default();
    for question in ["  \n".to_owned(), "q".repeat(config.max_query_bytes + 1)] {
        let files = Files::new(&question);
        // No replay directory: a refusal after the question check would name it instead.
        let (result, _) = files.solve(&files.dir.path().join("missing"));
        let e = result.unwrap_err();
        assert!(e.message.starts_with("--question "), "{}", e.message);
        assert!(e.message.ends_with("nothing was sent"), "{}", e.message);
        assert!(!files.out().exists());
    }
}

#[test]
fn solve_replays_a_question_whose_live_estimate_is_over_the_cap() {
    let question = "q".repeat(BuilderConfig::default().max_query_bytes);
    let files = Files::new(&question);
    // Live, the worst case of this question is over B8's $0.50: refused before any call.
    let client = crate::build::client(Some(&files.replay()), &|_| None).unwrap();
    let live = MaxServeCost::from_usd(MAX_SOLVE_COST_USD).unwrap();
    assert!(ServeBudget::new(live, &question, &client, &BuilderConfig::default()).is_err());
    drop(client);
    // A replay is free: the cap's money does not apply.
    files.script("The answer is 7.", "end_turn");
    let (result, stdout) = files.solve(&files.replay());
    result.unwrap();
    assert_eq!(stdout, "answer 7\n");
}

#[test]
fn solve_stdout_error_leaves_no_transcript() {
    let files = Files::new(UNRELATED);
    let e = files
        .solve_to(&serve_fixtures(), &mut FailingOut { ok: 0 })
        .unwrap_err();
    assert_eq!(e.code, 1);
    assert!(
        e.message.contains("writing the answer failed"),
        "{}",
        e.message
    );
    assert!(!files.out().exists(), "nothing is left behind");
    // A retry is not refused by `--out`.
    let (result, stdout) = files.solve(&serve_fixtures());
    result.unwrap();
    assert_eq!(stdout, "answer Paris\n");
}

/// Codex r1 5 (money): an `--out` whose parent is not an existing directory (missing, or a
/// file) is refused before the client is built, so S is never asked: on the replay arm the
/// error says nothing was sent, and on the live arm (no `ARC_LIVE`) it is this refusal, not
/// the client's.
#[test]
fn solve_refuses_an_out_without_a_parent_directory_before_any_client() {
    let files = Files::new(UNRELATED);
    std::fs::write(files.dir.path().join("file"), "x").unwrap();
    for parent in ["missing", "file"] {
        let out_path = files.dir.path().join(parent).join("t.txt");
        for replay in [Some(serve_fixtures()), None] {
            let args = SolveArgs {
                question: files.dir.path().join("question"),
                out: out_path.clone(),
                replay: replay.clone(),
                max_cost: MaxServeCost::from_usd(MAX_SOLVE_COST_USD).unwrap(),
            };
            let mut out = Vec::new();
            let e = run_with(&args, &|_| None, &mut out).unwrap_err();
            assert_eq!(e.code, 1);
            assert!(e.message.starts_with("--out "), "{}", e.message);
            assert!(
                e.message.contains("not an existing directory"),
                "{}",
                e.message
            );
            assert!(e.message.ends_with("nothing was sent"), "{}", e.message);
            assert_eq!(out, b"");
            assert!(!out_path.exists());
        }
    }
}

/// Tests r2 minor: a bare relative `--out t.txt` has `Path::parent()` `""`, which `metadata`
/// rejects, so it must resolve to the current directory and pass the parent check; a nested
/// relative path keeps its own parent.
#[test]
fn solve_out_parent_of_a_bare_file_name_is_the_current_directory() {
    assert_eq!(Path::new("t.txt").parent(), Some(Path::new("")));
    assert_eq!(out_parent(Path::new("t.txt")), Path::new("."));
    assert!(std::fs::metadata(out_parent(Path::new("t.txt"))).is_ok_and(|m| m.is_dir()));
    assert_eq!(out_parent(Path::new("d/t.txt")), Path::new("d"));
    assert_eq!(out_parent(Path::new("/t.txt")), Path::new("/"));
}
