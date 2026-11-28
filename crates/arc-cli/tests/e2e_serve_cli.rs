//! `arc serve` through the binary on a built cache (M5/08g G4, and G5's logging with a served
//! answer). Each test builds the seed cache at test time with `arc build --replay` on the
//! committed build fixtures under a private `HOME` (the store is signed with that run's key, so
//! no store is committed), then serves with `--replay tests/fixtures/serve`: scripted T and S
//! replies recorded by `regenerate_embeddings`'s ignored `g4_write_serve_llm_fixtures`, the
//! real vectors of each question (`g4_record_serve_question_vectors`, local weights) and the
//! committed calibration `tests/data/serve-calibration.json`. No `ARC_LIVE`, key or budget
//! variable: nothing is sent. Scripted T replies show the flow, not Haiku's judgement (E2's
//! residual). Test binaries named `e2e*` run in `scripts/gate full`.

// A test binary: its helpers may unwrap and panic.
#![allow(clippy::unwrap_used, clippy::panic, clippy::too_many_lines)]

#[path = "support/serve.rs"]
mod serve_support;

use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::process::Output;

use serde_json::Value;
use serve_support::{
    CASES, CHANGED_UNKNOWN, COMBINED, EXTRA_QUANTITY, NEW_NUMBERS, REWORDED, Sandbox, UNRELATED,
};

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// The value after `label ` on the first stdout line that starts with it.
fn field<'a>(stdout: &'a str, label: &str) -> Option<&'a str> {
    let prefix = format!("{label} ");
    stdout.lines().find_map(|l| l.strip_prefix(prefix.as_str()))
}

/// A printed amount (`$0.000350`) in micro-USD.
fn micro(amount: &str) -> u64 {
    let digits = amount.strip_prefix('$').unwrap().replace('.', "");
    digits.parse().unwrap()
}

/// The `cost` line's `total`, `target` and `source` (micro-USD; `None` without `source`).
fn costs(stdout: &str) -> (u64, u64, Option<u64>) {
    let line = field(stdout, "cost").unwrap();
    let get = |key: &str| {
        line.split(' ')
            .find_map(|part| part.strip_prefix(&format!("{key}=")))
            .map(micro)
    };
    (get("total").unwrap(), get("target").unwrap(), get("source"))
}

/// The `scores` line's best score.
fn best_score(stdout: &str) -> f32 {
    let line = field(stdout, "scores").unwrap();
    let best = line.strip_prefix("best=").unwrap();
    best.split(' ').next().unwrap().parse().unwrap()
}

/// The committed calibration's threshold.
fn min_score() -> f32 {
    let file: Value =
        serde_json::from_slice(&std::fs::read(serve_support::calibration()).unwrap()).unwrap();
    #[allow(clippy::cast_possible_truncation, reason = "IS1 compares in f32")]
    let score = file["min_score"].as_f64().unwrap() as f32;
    score
}

/// Every record of this `HOME`'s serve log, in order.
fn log_records(sandbox: &Sandbox) -> Vec<Value> {
    let log = sandbox.log_dir().join("serve.jsonl");
    let Ok(text) = std::fs::read_to_string(log) else {
        return Vec::new();
    };
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[track_caller]
fn assert_served(out: &Output, name: &str) -> String {
    let (stdout, stderr) = (text(&out.stdout), text(&out.stderr));
    assert_eq!(out.status.code(), Some(0), "{name}: {stderr}\n{stdout}");
    stdout
}

/// G4 (Codex spec M6): a hit with the right answer and coverage for the reworded, the
/// new-numbers and the combined variant; a fallback for the unrelated question
/// (`below-threshold`, no T call) and both near misses (`unexplained-number` after the
/// extraction alone, `not-equivalent` after the equivalence call), each with S's answer. Every
/// question but the unrelated one selects the seed entry above the committed threshold. The
/// calls per role are counted from the printed costs (each scripted T reply has the same
/// usage, as each S reply) and checked against the log records.
#[test]
fn g4_replayed_serves_hit_and_fall_back_as_scripted() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let threshold = min_score();
    let mut stdouts = std::collections::BTreeMap::new();
    for case in CASES {
        let out = sandbox.serve(&store, case.name, &[]);
        let stdout = assert_served(&out, case.name);
        let stderr = text(&out.stderr);
        assert!(
            stderr.contains("embedder: recorded vectors from"),
            "{}: {stderr}",
            case.name
        );
        let best = best_score(&stdout);
        if case.name == UNRELATED.name {
            assert!(best < threshold, "{}: {best} >= {threshold}", case.name);
        } else {
            assert!(best >= threshold, "{}: {best} < {threshold}", case.name);
            assert!(
                field(&stdout, "scores").unwrap().contains("(entry 0)"),
                "{}: {stdout}",
                case.name
            );
        }
        stdouts.insert(case.name, stdout);
    }

    // One T call (the new-numbers extraction, fast accept): 100 input and 50 output tokens of
    // T's default model (Haiku) at the bundled prices, $0.10 and $0.50 per MTok (Codex r4 M5).
    let (_, one_t, none) = costs(&stdouts[NEW_NUMBERS.name]);
    assert_eq!((one_t, none), (35, None), "{}", stdouts[NEW_NUMBERS.name]);
    for (case, answer, values, coverage, t_calls) in [
        (REWORDED, "36", "[24,0.5]", "witnessed", 2),
        (NEW_NUMBERS, "45", "[30,0.5]", "extrapolated", 1),
        (COMBINED, "50", "[40,0.25]", "extrapolated", 2),
    ] {
        let stdout = &stdouts[case.name];
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(lines[0], "outcome hit", "{}: {stdout}", case.name);
        assert_eq!(
            field(stdout, "entry"),
            Some(serve_support::ROOT),
            "{stdout}"
        );
        assert_eq!(
            field(stdout, "template"),
            Some(serve_support::TEMPLATE),
            "{stdout}"
        );
        assert_eq!(field(stdout, "values"), Some(values), "{stdout}");
        assert_eq!(
            field(stdout, "answer"),
            Some(format!("total apples picked = {answer}").as_str()),
            "{}: {stdout}",
            case.name
        );
        assert_eq!(field(stdout, "coverage"), Some(coverage), "{stdout}");
        // The seed guest's named result and narration reach stdout (08g Codex r4 C8).
        assert_eq!(
            field(stdout, "result"),
            Some(format!("total apples picked = {answer}.0").as_str()),
            "{}: {stdout}",
            case.name
        );
        let narration = format!("narration In total she picks {answer} apples.");
        assert!(
            lines.contains(&narration.as_str()),
            "{}: {stdout}",
            case.name
        );
        let (total, target, source) = costs(stdout);
        assert_eq!(source, None, "{}: S was not asked", case.name);
        assert_eq!(target, t_calls * one_t, "{}: T calls", case.name);
        assert_eq!(total, target, "{stdout}");
    }

    // S's calls: the unrelated question asks S alone: 1000 input and 500 output tokens of S's
    // default model (Opus) at the bundled prices, $4 and $20 per MTok.
    let (_, unrelated_t, one_s) = costs(&stdouts[UNRELATED.name]);
    assert_eq!(unrelated_t, 0, "below-threshold: no T call");
    let one_s = one_s.unwrap();
    assert_eq!(one_s, 14_000);
    for (case, reason, answer, t_calls, last_text) in [
        (
            UNRELATED,
            "below-threshold",
            "Paris",
            0,
            "The answer is Paris.",
        ),
        (
            EXTRA_QUANTITY,
            "unexplained-number",
            "42",
            1,
            "The answer is 42.",
        ),
        (
            CHANGED_UNKNOWN,
            "not-equivalent",
            "12",
            2,
            "The answer is 12.",
        ),
    ] {
        let stdout = &stdouts[case.name];
        let lines: Vec<&str> = stdout.lines().collect();
        assert_eq!(
            lines[0],
            format!("outcome fallback reason={reason}"),
            "{}: {stdout}",
            case.name
        );
        assert_eq!(field(stdout, "answer"), Some(answer), "{stdout}");
        // M5/13c C1: T's differences follow the outcome line, on `not-equivalent` only here.
        let differences: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("difference "))
            .collect();
        if reason == "not-equivalent" {
            assert_eq!(
                lines[1],
                "difference asks for the afternoon amount, not the total"
            );
            assert_eq!(differences.len(), 1, "{stdout}");
        } else {
            assert!(differences.is_empty(), "{}: {stdout}", case.name);
        }
        let texts: Vec<&str> = lines
            .iter()
            .filter_map(|l| l.strip_prefix("text "))
            .collect();
        assert_eq!(texts.last(), Some(&last_text), "{stdout}");
        let (total, target, source) = costs(stdout);
        assert_eq!(target, t_calls * one_t, "{}: T calls", case.name);
        assert_eq!(source, Some(one_s), "{}: one S call", case.name);
        assert_eq!(total, target + one_s, "{stdout}");
    }

    // The log (F1): one record per serve, no raw part without `--log-raw-question`; the
    // equivalence call ran for the reworded, combined and changed-unknown questions only.
    let records = log_records(&sandbox);
    assert_eq!(records.len(), CASES.len(), "{records:?}");
    for (case, record) in CASES.iter().zip(&records) {
        assert!(record.get("raw").is_none(), "{}: {record}", case.name);
        let asked = [REWORDED.name, COMBINED.name, CHANGED_UNKNOWN.name].contains(&case.name);
        assert_eq!(
            record.get("equivalence").is_some(),
            asked,
            "{}: {record}",
            case.name
        );
        let reason = record.get("reason").and_then(Value::as_str);
        let expected = match case.name {
            "unrelated" => Some("below-threshold"),
            "extra-quantity" => Some("unexplained-number"),
            "changed-unknown" => Some("not-equivalent"),
            _ => None,
        };
        assert_eq!(reason, expected, "{}: {record}", case.name);
    }
    assert_eq!(
        records[1]["fast_accept"],
        Value::Bool(true),
        "{}",
        records[1]
    );
}

/// G2 (08g review T-m1): the "source differs" note is on stderr when the manifest declares no
/// S model (a store built without `--source-model`) or another one, and not when it declares
/// the serve's own S (`claude-opus-5-5`, the S default).
#[test]
fn source_differs_note_only_when_the_manifest_does_not_declare_s() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let out = sandbox.serve(&store, REWORDED.name, &[]);
    assert_served(&out, REWORDED.name);
    let note = "arc serve: note: the source model (or its fallback chain) differs from the one \
                the cache's manifest declares (or the manifest declares none)";
    assert!(text(&out.stderr).contains(note), "{}", text(&out.stderr));
    let declared = sandbox.build_store_with(&["--source-model", "claude-opus-5-5"], "declared");
    let out = sandbox.serve(&declared, REWORDED.name, &[]);
    assert_served(&out, REWORDED.name);
    assert!(
        !text(&out.stderr).contains("differs"),
        "{}",
        text(&out.stderr)
    );
    // A declared S other than the serve's: the note again (r5 Codex 4).
    let other = sandbox.build_store_with(&["--source-model", "claude-other-1"], "other");
    let out = sandbox.serve(&other, REWORDED.name, &[]);
    assert_served(&out, REWORDED.name);
    assert!(text(&out.stderr).contains(note), "{}", text(&out.stderr));
}

/// The path `scripts/lib/showcase_report.py`'s own `path_of` reads from a `--trace info`
/// stderr and an outcome (M5/10b2 B3'): the script runs under `python3 -I -B` with the stderr on
/// its stdin, so this test and the script cannot drift apart.
fn script_path_of(stderr: &str, outcome: &str) -> String {
    use std::io::Write as _;
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/lib/showcase_report.py");
    let program = "import importlib.util, sys\n\
        spec = importlib.util.spec_from_file_location('showcase_report', sys.argv[1])\n\
        mod = importlib.util.module_from_spec(spec)\n\
        spec.loader.exec_module(mod)\n\
        sys.stdout.write(mod.path_of(sys.stdin.read(), sys.argv[2]))\n";
    let mut child = std::process::Command::new("python3")
        .arg("-I")
        .arg("-B")
        .arg("-c")
        .arg(program)
        .arg(&script)
        .arg(outcome)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stderr.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    text(&out.stdout)
}

/// M5/10b2 B3': the token the showcase's path comparison reads, in a real
/// `arc serve --replay --trace info` stderr: no `equivalence` span on a fast accept (the new
/// numbers), one on an equivalence hit (the reworded question). Both close a `serve` span.
#[test]
fn trace_equivalence_token_for_the_showcase_path() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    for (case, equivalence) in [(NEW_NUMBERS, false), (REWORDED, true)] {
        let out = sandbox.serve(&store, case.name, &["--trace", "info"]);
        let stdout = assert_served(&out, case.name);
        assert_eq!(stdout.lines().next(), Some("outcome hit"), "{stdout}");
        let stderr = text(&out.stderr);
        assert!(
            stderr
                .lines()
                .any(|l| l.contains(" serve{") && l.contains(" close time.busy=")),
            "{}: {stderr}",
            case.name
        );
        assert_eq!(
            script_path_of(&stderr, "hit"),
            if equivalence { "equivalence" } else { "fast" },
            "{}: {stderr}",
            case.name
        );
    }
}

/// M5/13c C1: on the changed-unknown near miss (`not-equivalent`) T's difference is on stdout
/// and nowhere on stderr at `--trace info`, nor in the serve record without
/// `--log-raw-question`.
#[test]
fn differences_on_stdout_never_in_the_trace_or_the_record() {
    const DIFFERENCE: &str = "asks for the afternoon amount, not the total";
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let out = sandbox.serve(&store, CHANGED_UNKNOWN.name, &["--trace", "info"]);
    let stdout = assert_served(&out, CHANGED_UNKNOWN.name);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines[0], "outcome fallback reason=not-equivalent",
        "{stdout}"
    );
    assert_eq!(lines[1], format!("difference {DIFFERENCE}"), "{stdout}");
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains(":equivalence{verdict=different"),
        "the trace ran: {stderr}"
    );
    assert!(!stderr.contains(DIFFERENCE), "{stderr}");
    let log = std::fs::read_to_string(sandbox.log_dir().join("serve.jsonl")).unwrap();
    assert!(!log.contains(DIFFERENCE), "{log}");
}

/// G5 (F2): the record's raw part (here the question) is written only with
/// `--log-raw-question`; without it the question's text is nowhere in the log.
#[test]
fn log_raw_question_only_with_flag() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let out = sandbox.serve(&store, REWORDED.name, &[]);
    assert_served(&out, "without the flag");
    let log = sandbox.log_dir().join("serve.jsonl");
    let first = std::fs::read_to_string(&log).unwrap();
    assert!(!first.contains(REWORDED.question), "{first}");
    assert!(!first.contains("\"raw\""), "{first}");

    let out = sandbox.serve(&store, REWORDED.name, &["--log-raw-question"]);
    assert_served(&out, "with the flag");
    let records = log_records(&sandbox);
    assert_eq!(records.len(), 2, "{records:?}");
    assert!(records[0].get("raw").is_none(), "{}", records[0]);
    assert_eq!(
        records[1]["raw"]["question"],
        Value::from(REWORDED.question),
        "{}",
        records[1]
    );
}

/// F4: a log that cannot be written (here a log file another user could read, which the writer
/// refuses) is printed on stderr, and the answer and exit 0 stay.
#[test]
fn log_failure_keeps_answer_and_exit_zero() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let dir = sandbox.log_dir();
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let log = dir.join("serve.jsonl");
    std::fs::write(&log, b"").unwrap();
    std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o644)).unwrap();
    let out = sandbox.serve(&store, REWORDED.name, &[]);
    let stdout = assert_served(&out, "log failure");
    assert_eq!(stdout.lines().next(), Some("outcome hit"), "{stdout}");
    assert_eq!(
        field(&stdout, "answer"),
        Some("total apples picked = 36"),
        "{stdout}"
    );
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("arc serve: the serve log was not written:"),
        "{stderr}"
    );
    assert_eq!(std::fs::read(&log).unwrap(), b"", "nothing appended");
}

/// G5 (Codex spec M2): a dangling symlink at the log directory is a log destination that
/// cannot be resolved, not a store-path refusal: the replayed answer is served with exit 0,
/// the log failure printed, and nothing is created at the link's target.
#[test]
fn dangling_log_directory_keeps_replayed_answer_and_exit_zero() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let nowhere = sandbox.file("nowhere");
    std::os::unix::fs::symlink(&nowhere, sandbox.log_dir()).unwrap();
    let out = sandbox.serve(&store, NEW_NUMBERS.name, &[]);
    let stdout = assert_served(&out, "dangling log directory");
    assert_eq!(stdout.lines().next(), Some("outcome hit"), "{stdout}");
    assert_eq!(
        field(&stdout, "answer"),
        Some("total apples picked = 45"),
        "{stdout}"
    );
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("arc serve: the serve log is not written:"),
        "{stderr}"
    );
    assert!(
        std::fs::symlink_metadata(&nowhere).is_err(),
        "nothing created"
    );
}

/// B6 (score parity): `arc calibrate --replay` on the committed serve fixtures scores each G4
/// question exactly as `arc serve --replay` does: every printed score is the token on serve's
/// `scores best=` for the same question on the same recorded vectors. The unrelated question
/// is the one `miss`, so the labels separate and the file is written (`0600`) and its threshold
/// lies between the unrelated question's score and the others'.
#[test]
fn calibrate_scores_equal_serves_best() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let mut dev = String::from("label\tquestion\n");
    for case in CASES {
        let label = if case.name == UNRELATED.name {
            "miss"
        } else {
            "pass"
        };
        writeln!(dev, "{label}\t{}", case.question).unwrap();
    }
    std::fs::write(sandbox.file("dev.tsv"), dev).unwrap();
    let out_file = sandbox.file("calibration.json");
    let mut cmd = sandbox.arc();
    cmd.arg("calibrate")
        .arg("--store")
        .arg(&store)
        .arg("--dev")
        .arg(sandbox.file("dev.tsv"))
        .arg("--out")
        .arg(&out_file)
        .arg("--replay")
        .arg(serve_support::serve_fixtures());
    let out = serve_support::run(&mut cmd);
    let stdout = assert_served(&out, "calibrate");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), CASES.len() + 3, "{stdout}");
    for (case, line) in CASES.iter().zip(&lines) {
        let printed = line.split(' ').nth(1).unwrap();
        let served = sandbox.serve(&store, case.name, &[]);
        let served = assert_served(&served, case.name);
        let best = field(&served, "scores")
            .unwrap()
            .strip_prefix("best=")
            .unwrap();
        assert_eq!(printed, best.split(' ').next().unwrap(), "{}", case.name);
        assert!(line.ends_with(case.question), "{line}");
    }
    let threshold: f32 = field(&stdout, "min_score").unwrap().parse().unwrap();
    for (case, line) in CASES.iter().zip(&lines) {
        let printed: f32 = line.split(' ').nth(1).unwrap().parse().unwrap();
        assert_eq!(
            printed >= threshold,
            case.name != UNRELATED.name,
            "{}: {printed} vs {threshold}",
            case.name
        );
    }
    let mode = std::fs::metadata(&out_file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// B1: `ARC_TRACE` alone turns serve's spans on, and the flag wins over it
/// (`ARC_TRACE=info` with `--trace error` prints no info span).
#[test]
fn arc_trace_env_on_serve_and_the_flag_wins() {
    let sandbox = Sandbox::new();
    let store = sandbox.build_store();
    let serve_with = |extra: &[&str]| {
        let mut cmd = sandbox.arc();
        cmd.env("ARC_TRACE", "info")
            .arg("serve")
            .arg("--question")
            .arg(sandbox.file(NEW_NUMBERS.name))
            .arg("--store")
            .arg(&store)
            .arg("--calibration")
            .arg(serve_support::calibration())
            .arg("--replay")
            .arg(serve_support::serve_fixtures())
            .args(extra);
        serve_support::run(&mut cmd)
    };
    let out = serve_with(&[]);
    assert_served(&out, "env");
    let err = text(&out.stderr);
    assert!(
        err.lines()
            .any(|l| l.contains(" serve{") && l.contains(" close time.busy=")),
        "{err}"
    );
    let out = serve_with(&["--trace", "error"]);
    assert_served(&out, "flag");
    let err = text(&out.stderr);
    assert!(!err.contains(" serve{"), "{err}");
}
