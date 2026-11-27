//! `arc calibrate` (B6): the rule, its refusals (no file left), the store and embedder checks
//! before any embedding, the strict D67 c file and the dev file's line rules.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use arc_build::EmbedderIdentity;
use arc_embed::{EmbedError, Embedder, Embedding};
use serde_json::{Value, json};

use super::*;
use crate::embedder::Selected;
use crate::show::tests::{Store, manifest};

/// A dev question `q:S` scores `S` against every key (keys embed as `[1, 0]`); every call to
/// [`Embedder::embed`] is counted.
#[derive(Debug, Default)]
struct ScoreEmbedder {
    calls: Arc<AtomicUsize>,
}

impl Embedder for ScoreEmbedder {
    fn dim(&self) -> usize {
        2
    }

    fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        (texts.iter())
            .map(|t| {
                let v = match t.strip_prefix("q:") {
                    Some(s) => {
                        let s: f64 = s.split(' ').next().unwrap().parse().unwrap();
                        #[allow(clippy::cast_possible_truncation, reason = "test vectors")]
                        let v = vec![s as f32, (1.0 - s * s).sqrt() as f32];
                        v
                    }
                    None => vec![1.0, 0.0],
                };
                Embedding::from_unit(v)
            })
            .collect()
    }
}

/// The identity the tests' manifests record (the hook's unless a test changes it).
fn identity() -> EmbedderIdentity {
    EmbedderIdentity::for_tests(2)
}

/// A store of `entries` entry points (0, 1 or 2) recording [`identity`].
fn store(entries: usize) -> Store {
    let store = Store::new();
    let mut m = manifest();
    let id = identity();
    m["provenance"]["embedder"] = json!({"profile": id.profile(), "dim": id.dim()});
    m["entry_points"].as_array_mut().unwrap().truncate(entries);
    store.write(&m);
    store
}

/// One calibrate run: its result, stdout and the embedder's call count.
struct Run {
    result: Result<(), RunError>,
    out: String,
    calls: usize,
}

/// A private directory for the dev file and `--out`.
struct Files {
    dir: tempfile::TempDir,
}

impl Files {
    fn new(dev: &str) -> Self {
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        std::fs::write(dir.path().join("dev.tsv"), dev).unwrap();
        Self { dir }
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("calibration.json")
    }

    fn args(&self, store: &Path) -> CalibrateArgs {
        CalibrateArgs {
            store: store.to_path_buf(),
            dev: self.dir.path().join("dev.tsv"),
            out: self.out(),
            replay: None,
            embedder: crate::args::EmbedderSource::Recorded,
            embedding_dim: 2,
            record_embeddings: None,
        }
    }

    /// `arc calibrate` on `store` with a [`ScoreEmbedder`] whose identity is `id`.
    fn run(&self, store: &Store, id: &EmbedderIdentity) -> Run {
        let mut out = Vec::new();
        let (result, calls) = self.run_to(store, id, &mut out);
        Run {
            result,
            out: String::from_utf8(out).unwrap(),
            calls,
        }
    }

    /// [`Self::run`] writing stdout to `out`: the result and the embed call count.
    fn run_to(
        &self,
        store: &Store,
        id: &EmbedderIdentity,
        out: &mut dyn Write,
    ) -> (Result<(), RunError>, usize) {
        let calls = Arc::new(AtomicUsize::new(0));
        let embedder = ScoreEmbedder {
            calls: Arc::clone(&calls),
        };
        let shared: Arc<dyn Embedder> = Arc::new(embedder);
        let id = id.clone();
        let setup = move |_: &Choice<'_>, _: &Path, _: &dyn Fn(&str) -> Option<String>| {
            Ok(Selected {
                embedder: Arc::clone(&shared),
                identity: id.clone(),
                line: "embedder: test".to_owned(),
            })
        };
        let key = store.key.clone();
        let key = move || Ok(key.clone());
        let hooks = Hooks {
            key: &key,
            embedder: &setup,
        };
        let result = run_with(&self.args(&store.dir), &|_| None, &hooks, out);
        (result, calls.load(Ordering::SeqCst))
    }
}

fn dev(rows: &[(&str, &str)]) -> String {
    let mut text = String::from("label\tquestion\n");
    for (label, question) in rows {
        writeln!(text, "{label}\t{question}").unwrap();
    }
    text
}

/// The score printed for the question on `out`'s line `n` (0-based).
fn printed(out: &str, n: usize) -> f32 {
    out.lines()
        .nth(n)
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn calibrate_rule_writes_the_midpoint_as_strict_json() {
    let store = store(1);
    let files = Files::new(&dev(&[
        ("pass", "q:0.9 first"),
        ("miss", "q:0.2 second"),
        ("pass", "q:0.75 third\u{202e}"),
        ("miss", "q:0.45 fourth"),
    ]));
    let run = files.run(&store, &identity());
    run.result.unwrap();
    let lines: Vec<&str> = run.out.lines().collect();
    assert_eq!(lines.len(), 7, "{}", run.out);
    assert!(lines[0].starts_with("pass 0.9") && lines[0].ends_with(" q:0.9 first"));
    assert!(lines[1].starts_with("miss 0.2"));
    assert!(lines[2].ends_with(" q:0.75 third\\u{202e}"), "{}", lines[2]);
    assert!(lines[3].starts_with("miss 0.45"));
    // The midpoint of the lowest pass (line 3) and the highest miss (line 4), as printed.
    let (pass, miss) = (printed(&run.out, 2), printed(&run.out, 3));
    #[allow(clippy::cast_possible_truncation, reason = "serve reads f32")]
    let mid = f64::midpoint(f64::from(pass), f64::from(miss)) as f32;
    assert_eq!(lines[4], format!("min_score {mid}"));
    assert_eq!(
        &lines[5..],
        [
            "min_margin 0",
            &format!("calibration: {}", files.out().display())
        ]
    );

    let bytes = std::fs::read(files.out()).unwrap();
    let parsed = Calibration::parse(&bytes, identity().profile()).unwrap();
    assert_eq!(parsed.min_score(), mid);
    let file: Value = serde_json::from_slice(&bytes).unwrap();
    let mut keys: Vec<&str> = file
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["format", "min_margin", "min_score", "profile", "version"]
    );
    assert_eq!(file["format"], CALIBRATION_FORMAT);
    assert_eq!(file["version"], 1);
    assert_eq!(file["profile"], identity().profile());
    assert_eq!(file["min_margin"], 0.0);
    // Another profile's serve refuses the file (D67 c).
    assert!(Calibration::parse(&bytes, EmbedderIdentity::for_tests(3).profile()).is_err());
    let mode = std::fs::metadata(files.out()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn calibrate_refuses_labels_that_do_not_separate_and_writes_nothing() {
    let store = store(1);
    for rows in [
        // The lowest pass below the highest miss.
        [
            ("pass", "q:0.3 secret-a"),
            ("miss", "q:0.6 secret-b"),
            ("pass", "q:0.9 c"),
        ],
        // Equal: the lowest pass must be above the highest miss.
        [
            ("pass", "q:0.5 secret-a"),
            ("miss", "q:0.5 secret-b"),
            ("pass", "q:0.9 c"),
        ],
    ] {
        let files = Files::new(&dev(&rows));
        let run = files.run(&store, &identity());
        let e = run.result.unwrap_err();
        assert_eq!(e.code, 1);
        assert!(e.message.contains("(of 2 pass)"), "{}", e.message);
        assert!(e.message.contains("(of 1 miss)"), "{}", e.message);
        assert!(e.message.contains("pass score 0."), "{}", e.message);
        assert!(e.message.contains("miss score 0."), "{}", e.message);
        assert!(!e.message.contains("secret"), "{}", e.message);
        assert!(!files.out().exists());
        // Every score is still printed, so the user sees why.
        assert_eq!(run.out.lines().count(), 3, "{}", run.out);
    }
}

#[test]
fn threshold_refuses_a_miss_within_serves_tolerance() {
    let row = |label| Row {
        line: 2,
        label,
        question: "q".to_owned(),
    };
    let (pass, miss) = (row(Label::Pass), row(Label::Miss));
    let profile = identity().profile().to_owned();
    // Above the miss by less than IS1's tolerance: the midpoint would admit the miss.
    let high = 0.5_f32;
    let low = high - 2.0 * f32::EPSILON;
    assert!(low < high);
    let e = threshold(&[(&pass, high), (&miss, low)], &profile).unwrap_err();
    assert!(
        e.contains("does not separate the labels by serve's rule"),
        "{e}"
    );
    assert!(
        e.contains("(of 1 pass)") && e.contains("(of 1 miss)"),
        "{e}"
    );
    // Well apart: accepted, and the threshold meets the pass and not the miss.
    let ok = threshold(&[(&pass, 0.8), (&miss, 0.4)], &profile).unwrap();
    assert!(meets_threshold(0.8, ok.min_score) && !meets_threshold(0.4, ok.min_score));
    assert!((ok.min_score - 0.6).abs() < 1e-6, "{}", ok.min_score);
}

#[test]
fn calibrate_refuses_zero_or_several_entries_before_embedding() {
    for (entries, needle) in [(0, "no entry point"), (2, "2 entry points")] {
        let store = store(entries);
        let files = Files::new(&dev(&[("pass", "q:0.9 a"), ("miss", "q:0.1 b")]));
        let run = files.run(&store, &identity());
        let e = run.result.unwrap_err();
        assert_eq!(e.code, 1);
        assert!(e.message.contains(needle), "{}", e.message);
        assert_eq!(run.calls, 0, "nothing is embedded");
        assert_eq!(run.out, "");
        assert!(!files.out().exists());
    }
}

#[test]
fn calibrate_refuses_another_embedder_before_embedding() {
    let store = store(1);
    let files = Files::new(&dev(&[("pass", "q:0.9 a"), ("miss", "q:0.1 b")]));
    let other = EmbedderIdentity::for_tests(3);
    let run = files.run(&store, &other);
    let e = run.result.unwrap_err();
    assert_eq!(e.code, 1);
    assert!(
        e.message.contains("serve would refuse the pair"),
        "{}",
        e.message
    );
    assert!(e.message.contains(identity().profile()), "{}", e.message);
    assert!(e.message.contains(other.profile()), "{}", e.message);
    assert_eq!(run.calls, 0, "nothing is embedded");
    assert!(!files.out().exists());
}

#[test]
fn calibrate_never_overwrites_out() {
    let store = store(1);
    let files = Files::new(&dev(&[("pass", "q:0.9 a"), ("miss", "q:0.1 b")]));
    std::fs::write(files.out(), "keep").unwrap();
    let run = files.run(&store, &identity());
    let e = run.result.unwrap_err();
    assert!(e.message.contains("already exists"), "{}", e.message);
    assert_eq!(run.calls, 0);
    assert_eq!(std::fs::read_to_string(files.out()).unwrap(), "keep");
    // A dangling link is refused too, never followed.
    std::fs::remove_file(files.out()).unwrap();
    let target = files.dir.path().join("elsewhere");
    std::os::unix::fs::symlink(&target, files.out()).unwrap();
    let run = files.run(&store, &identity());
    assert!(run.result.unwrap_err().message.contains("already exists"));
    assert!(!target.exists());
}

#[test]
fn parse_dev_names_the_line_never_the_text() {
    const MAX: usize = 32;
    let ok = parse_dev("label\tquestion\npass\ta b\nmiss\tc\n", MAX).unwrap();
    assert_eq!(
        ok,
        [
            Row {
                line: 2,
                label: Label::Pass,
                question: "a b".to_owned()
            },
            Row {
                line: 3,
                label: Label::Miss,
                question: "c".to_owned()
            },
        ]
    );
    // No final newline is fine too.
    assert_eq!(
        parse_dev("label\tquestion\npass\ta\nmiss\tc", MAX)
            .unwrap()
            .len(),
        2
    );
    let long = "s".repeat(MAX + 1);
    let mut many = String::from("label\tquestion\nmiss\tsecret\n");
    for _ in 0..MAX_DEV_ROWS {
        many.push_str("pass\tsecret\n");
    }
    let at_cap = format!("label\tquestion\nmiss\tsecret\npass\t{}\n", "s".repeat(MAX));
    assert_eq!(parse_dev(&at_cap, MAX).unwrap().len(), 2);
    let cases: [(String, &str); 12] = [
        ("label\tsecret\npass\ta\nmiss\tb\n".into(), "line 1:"),
        ("\nlabel\tquestion\npass\ta\nmiss\tb\n".into(), "line 1:"),
        ("label\tquestion\r\npass\ta\nmiss\tb\n".into(), "line 1:"),
        (
            "label\tquestion\npass\tsecret\r\nmiss\tb\n".into(),
            "line 2: it holds a carriage return",
        ),
        (
            "label\tquestion\npass\tsecret\tx\nmiss\tb\n".into(),
            "line 2: the question holds a tab",
        ),
        (
            "label\tquestion\npass\ta\n\nmiss\tb\n".into(),
            "line 3: it is not",
        ),
        (
            "label\tquestion\npass\ta\nmiss\t  \n".into(),
            "line 3: the question is blank",
        ),
        (
            "label\tquestion\npass\ta\nsecret\tb\n".into(),
            "line 3: the label is not",
        ),
        (
            format!("label\tquestion\npass\ta\nmiss\t{long}\n"),
            "line 3: the question is 33 bytes",
        ),
        (many, "line 66: more than 64 questions"),
        (
            "label\tquestion\npass\tsecret\npass\tb\n".into(),
            "at least one pass and one miss",
        ),
        ("label\tquestion\n".into(), "at least one pass and one miss"),
    ];
    for (text, needle) in cases {
        let e = parse_dev(&text, MAX).unwrap_err();
        assert!(e.contains(needle), "{text:?}: {e}");
        assert!(!e.contains("secret") && !e.contains("sss"), "{e}");
    }
}

#[test]
fn calibrate_refuses_a_bad_dev_file_before_the_store() {
    let files = Files::new("label\tquestion\npass\ta\n");
    // A store directory that does not exist: the dev file is refused first.
    let missing = Store::new();
    std::fs::remove_dir(&missing.dir).unwrap();
    let run = files.run(&missing, &identity());
    let e = run.result.unwrap_err();
    assert!(e.message.starts_with("--dev "), "{}", e.message);
    assert!(
        e.message.contains("at least one pass and one miss"),
        "{}",
        e.message
    );
    // Over 64 KiB is refused by the bounded read.
    let big = format!("label\tquestion\npass\t{}\n", "a".repeat(MAX_DEV_BYTES));
    let files = Files::new(&big);
    let e = files.run(&store(1), &identity()).result.unwrap_err();
    assert!(e.message.starts_with("--dev "), "{}", e.message);
    assert!(!files.out().exists());
}

#[test]
fn calibrate_stdout_error_leaves_no_file() {
    let store = store(1);
    let files = Files::new(&dev(&[("pass", "q:0.9 a"), ("miss", "q:0.1 b")]));
    // The score lines are written; the final lines fail after the file was created.
    let mut out = crate::solve::tests::FailingOut { ok: 1 };
    let (result, _) = files.run_to(&store, &identity(), &mut out);
    let e = result.unwrap_err();
    assert_eq!(e.code, 1);
    assert!(
        e.message.contains("writing the scores failed"),
        "{}",
        e.message
    );
    assert!(!files.out().exists(), "nothing is left behind");
    files.run(&store, &identity()).result.unwrap();
    assert!(files.out().exists());
}

/// B6 Bounds: a dev file just under 64 KiB is read whole and calibrated.
#[test]
fn calibrate_accepts_a_dev_file_near_64_kib() {
    let store = store(1);
    let long = "a".repeat(1000);
    let mut rows = vec![("miss", String::from("q:0.1 m"))];
    rows.extend(std::iter::repeat_n(
        ("pass", String::from("q:0.9 ") + &long),
        58,
    ));
    // The last row decides the threshold, so a read that drops the tail is caught (Codex r3 3).
    rows.push(("pass", String::from("q:0.5 ") + &long));
    let refs: Vec<(&str, &str)> = rows.iter().map(|(l, q)| (*l, q.as_str())).collect();
    let text = dev(&refs);
    assert!(text.len() > 50 * 1024, "{}", text.len());
    assert!(text.len() <= MAX_DEV_BYTES, "{}", text.len());
    let files = Files::new(&text);
    let run = files.run(&store, &identity());
    run.result.unwrap();
    let lines: Vec<&str> = run.out.lines().collect();
    assert_eq!(lines.len(), 60 + 3, "{}", run.out);
    assert!(lines[59].starts_with("pass 0.5"), "{}", lines[59]);
    let bytes = std::fs::read(files.out()).unwrap();
    let parsed = Calibration::parse(&bytes, identity().profile()).unwrap();
    assert!(
        (parsed.min_score() - 0.3).abs() < 1e-4,
        "{}",
        parsed.min_score()
    );
}

/// B6 (tests r1 m3): the committed showcase dev set fits the read cap and parses whole with
/// the default question cap: 6 pass and 4 miss rows, lines 2 to 11.
#[test]
fn committed_showcase_dev_set_parses() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = root.parent().unwrap().parent().unwrap();
    let text = std::fs::read_to_string(path.join("demo/showcase/dev.tsv")).unwrap();
    assert!(text.len() <= MAX_DEV_BYTES, "{}", text.len());
    let rows = parse_dev(&text, BuilderConfig::default().max_query_bytes).unwrap();
    let count = |l: Label| rows.iter().filter(|r| r.label == l).count();
    assert_eq!((count(Label::Pass), count(Label::Miss)), (6, 4), "{rows:?}");
    let lines: Vec<usize> = rows.iter().map(|r| r.line).collect();
    assert_eq!(lines, (2..=11).collect::<Vec<_>>());
}
