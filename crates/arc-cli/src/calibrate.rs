//! `arc calibrate` (M5/10b2 B6, D69 b): IS1's threshold (§2.2.2 IS1 searches the entry points
//! "with a threshold"; the paper gives no value, D8) for a one-entry cache, from labelled dev
//! questions, written as D67 c's calibration file.
//!
//! Order: the dev file (D53 a's bounded read, then its rows), `--out` must not exist, the store
//! read by [`CacheStore::inspect`] (D69 a: no component read, nothing compiled), exactly one
//! entry point, the embedder (D63, as `arc build`'s, recording included), the store's recorded
//! embedder identity equal to it (serve would refuse the pair, D67 b), and only then the
//! entry's keys and the questions are embedded and scored by [`InspectedKeys`], the code IS1's
//! `score_keys` runs. The rule: `min_score` is the midpoint of the lowest `pass` score and the
//! highest `miss` score, `min_margin` 0 (one entry has no runner-up, user E3). The file is
//! parsed back with [`Calibration::parse`] and its threshold checked with IS1's own rule
//! ([`meets_threshold`]) against every question before it is written. Free: no client exists.

use std::fmt::Write as _;
use std::io::{self, Write};

use arc_build::{BuilderConfig, CacheStore, StoreKey, display_safe};
use arc_core::meets_threshold;
use arc_host::SourceGate;
use arc_llm::escape::escape_untrusted;
use arc_serve::{CALIBRATION_FORMAT, CALIBRATION_VERSION, Calibration, InspectedKeys};

use crate::args::CalibrateArgs;
use crate::build::{RunError, safe_chain, safe_path};
use crate::embedder::{CalibrateSetup, Choice};
use crate::input::read_bounded;
use crate::note;
use crate::solve::write_new;

/// Most bytes of a dev file (B6, Bounds).
pub(crate) const MAX_DEV_BYTES: usize = 64 * 1024;
/// Most dev questions (B6, Bounds).
pub(crate) const MAX_DEV_ROWS: usize = 64;
/// The dev file's header line.
const HEADER: &str = "label\tquestion";

/// A dev question's label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Label {
    /// Serve should match the entry.
    Pass,
    /// It should not.
    Miss,
}

impl Label {
    fn name(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Miss => "miss",
        }
    }
}

/// One dev row: its line number (1-based, the header is line 1), label and question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) line: usize,
    pub(crate) label: Label,
    pub(crate) question: String,
}

/// What [`run_with`] runs with besides the arguments: the store key and the embedder setup.
pub(crate) struct Hooks<'a> {
    pub(crate) key: &'a dyn Fn() -> Result<StoreKey, String>,
    pub(crate) embedder: CalibrateSetup<'a>,
}

/// `arc calibrate` with this user's store key and the embedder `args` select.
pub(crate) fn run(
    args: &CalibrateArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<(), RunError> {
    let key = || StoreKey::user().map_err(|e| format!("store key: {}", safe_chain(&e)));
    let hooks = Hooks {
        key: &key,
        embedder: &crate::embedder::setup_calibrate,
    };
    run_with(args, lookup, &hooks, &mut io::stdout().lock())
}

/// [`run`] with its hooks injected and the score lines written to `out`.
pub(crate) fn run_with(
    args: &CalibrateArgs,
    lookup: &dyn Fn(&str) -> Option<String>,
    hooks: &Hooks<'_>,
    out: &mut dyn Write,
) -> Result<(), RunError> {
    let config = BuilderConfig::default();
    let text = read_bounded(&args.dev, MAX_DEV_BYTES)
        .map_err(|e| format!("--dev {}: {e}", safe_path(&args.dev)))?;
    let rows = parse_dev(&text, config.max_query_bytes)
        .map_err(|e| format!("--dev {}: {e}", safe_path(&args.dev)))?;
    if std::fs::symlink_metadata(&args.out).is_ok() {
        return Err(RunError::from(format!(
            "--out {}: it already exists; it is never overwritten",
            safe_path(&args.out)
        )));
    }
    let key = (hooks.key)()?;
    let cache = CacheStore::new(&args.store, key)
        .inspect(&SourceGate::default(), &config)
        .map_err(|e| format!("--store {}: {}", safe_path(&args.store), safe_chain(&e)))?;
    match cache.entry_points.len() {
        1 => {}
        0 => {
            return Err(RunError::from(format!(
                "--store {}: the cache has no entry point; there is nothing to calibrate",
                safe_path(&args.store)
            )));
        }
        n => {
            return Err(RunError::from(format!(
                "--store {}: the cache has {n} entry points; calibrating more than one (per-entry \
                 thresholds) is not supported",
                safe_path(&args.store)
            )));
        }
    }
    let choice = Choice {
        source: args.embedder,
        replay: args.replay.as_deref(),
        dim: args.embedding_dim,
        record: args.record_embeddings.as_deref(),
    };
    let selected = (hooks.embedder)(&choice, &args.store, lookup)?;
    note(&selected.line);
    // D67 b: serve refuses a store of another embedder, so its scores would calibrate nothing.
    let stored = cache.provenance.embedder();
    if stored != selected.identity {
        return Err(RunError::from(format!(
            "--store {}: the cache was built with embedder profile {} (dim {}), not this \
             embedder's {} (dim {}); serve would refuse the pair",
            safe_path(&args.store),
            display_safe(stored.profile()),
            stored.dim(),
            selected.identity.profile(),
            selected.identity.dim(),
        )));
    }
    let keys = InspectedKeys::new(selected.embedder, &cache.entry_points)
        .map_err(|e| format!("embedding the entry's keys: {}", safe_chain(&e)))?;
    let mut by_row = Vec::with_capacity(rows.len());
    for row in &rows {
        let best = keys
            .best(&row.question)
            .map_err(|e| format!("embedding line {}: {}", row.line, safe_chain(&e)))?;
        let score = best.map_or(f32::NAN, |b| b.score);
        if !score.is_finite() {
            return Err(RunError::from(format!(
                "line {}: the question's score is not a number; nothing was written",
                row.line
            )));
        }
        by_row.push((row, score));
    }
    let lines = score_lines(&by_row);
    write_out(out, &lines)?;
    let calibration = threshold(&by_row, selected.identity.profile())?;
    write_new(&args.out, &calibration.bytes)
        .map_err(|e| format!("--out {}: {}", safe_path(&args.out), safe_chain(&e)))?;
    let done = format!(
        "min_score {}\nmin_margin 0\ncalibration: {}\n",
        calibration.min_score,
        safe_path(&args.out)
    );
    // Exit 1 leaves no file behind (B6), so a retry is not refused by `--out`.
    write_out(out, &done).inspect_err(|_| {
        let _ = std::fs::remove_file(&args.out);
    })
}

/// Each question's `LABEL SCORE QUESTION` line, in file order (the score as `arc serve`'s
/// `scores` line prints it; the question escaped with D46 g's rule).
fn score_lines(scored: &[(&Row, f32)]) -> String {
    let mut text = String::new();
    for (row, score) in scored {
        let question = escape_untrusted(&row.question);
        let _ = writeln!(text, "{} {score} {question}", row.label.name());
    }
    text
}

/// Writes `text`; a closed stdout is ignored (as `arc show`), another error is one.
fn write_out(out: &mut dyn Write, text: &str) -> Result<(), RunError> {
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => Err(RunError::from(format!(
            "writing the scores failed: {}",
            safe_chain(&e)
        ))),
        _ => Ok(()),
    }
}

/// The calibration a rule accepted: the file's bytes and the threshold serve will read.
#[derive(Debug)]
pub(crate) struct Calibrated {
    pub(crate) bytes: Vec<u8>,
    pub(crate) min_score: f32,
}

/// B6's rule on `scored` for `profile`: the midpoint of the lowest `pass` and the highest
/// `miss` score, refused unless the first is above the second and the threshold, read back as
/// serve reads the file, meets every `pass` and no `miss` by IS1's [`meets_threshold`]. The
/// refusal names the counts and both scores, never a question.
pub(crate) fn threshold(scored: &[(&Row, f32)], profile: &str) -> Result<Calibrated, String> {
    let of = |label| scored.iter().filter(move |(r, _)| r.label == label);
    let (passes, misses) = (of(Label::Pass).count(), of(Label::Miss).count());
    let lowest_pass = of(Label::Pass).map(|(_, s)| *s).reduce(f32::min);
    let highest_miss = of(Label::Miss).map(|(_, s)| *s).reduce(f32::max);
    let (Some(pass), Some(miss)) = (lowest_pass, highest_miss) else {
        return Err("the dev file needs at least one pass and one miss".to_owned());
    };
    let counts = format!(
        "the lowest pass score {pass} (of {passes} pass) and the highest miss score {miss} (of \
         {misses} miss)"
    );
    if pass <= miss {
        return Err(format!(
            "the scores do not separate the labels: {counts}; the lowest pass must be above the \
             highest miss; nothing was written"
        ));
    }
    let mid = f64::midpoint(f64::from(pass), f64::from(miss));
    let file = serde_json::json!({
        "format": CALIBRATION_FORMAT,
        "version": CALIBRATION_VERSION,
        "profile": profile,
        "min_score": mid,
        "min_margin": 0.0,
    });
    let mut bytes = serde_json::to_vec_pretty(&file).map_err(|e| safe_chain(&e))?;
    bytes.push(b'\n');
    let calibration = Calibration::parse(&bytes, profile).map_err(|e| safe_chain(&e))?;
    let min_score = calibration.min_score();
    let separates = scored
        .iter()
        .all(|(row, score)| meets_threshold(*score, min_score) == (row.label == Label::Pass));
    if !separates {
        return Err(format!(
            "the threshold {min_score} does not separate the labels by serve's rule (its \
             tolerance included): {counts}; nothing was written"
        ));
    }
    Ok(Calibrated { bytes, min_score })
}

/// The dev file's rows (B6): the header `label<TAB>question`, then 1 to [`MAX_DEV_ROWS`] rows
/// `pass|miss<TAB>QUESTION`, at least one of each label; a question is not blank, at most
/// `max_query_bytes`, with no tab or CR. One final newline is allowed. An error names the
/// line, never its text.
pub(crate) fn parse_dev(text: &str, max_query_bytes: usize) -> Result<Vec<Row>, String> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    let mut lines = body.split('\n').enumerate().map(|(i, l)| (i + 1, l));
    match lines.next() {
        Some((_, HEADER)) => {}
        _ => return Err("line 1: the header must be `label<TAB>question`".to_owned()),
    }
    let mut rows = Vec::new();
    for (line, text) in lines {
        if rows.len() == MAX_DEV_ROWS {
            return Err(format!("line {line}: more than {MAX_DEV_ROWS} questions"));
        }
        if text.contains('\r') {
            return Err(format!("line {line}: it holds a carriage return (CR)"));
        }
        let Some((label, question)) = text.split_once('\t') else {
            return Err(format!(
                "line {line}: it is not `pass<TAB>QUESTION` or `miss<TAB>QUESTION`"
            ));
        };
        let label = match label {
            "pass" => Label::Pass,
            "miss" => Label::Miss,
            _ => return Err(format!("line {line}: the label is not pass or miss")),
        };
        if question.contains('\t') {
            return Err(format!("line {line}: the question holds a tab"));
        }
        if question.trim().is_empty() {
            return Err(format!("line {line}: the question is blank"));
        }
        if question.len() > max_query_bytes {
            return Err(format!(
                "line {line}: the question is {} bytes, over max_query_bytes ({max_query_bytes})",
                question.len()
            ));
        }
        rows.push(Row {
            line,
            label,
            question: question.to_owned(),
        });
    }
    let has = |label| rows.iter().any(|r: &Row| r.label == label);
    if !has(Label::Pass) || !has(Label::Miss) {
        return Err("the dev file needs at least one pass and one miss question".to_owned());
    }
    Ok(rows)
}

#[cfg(test)]
mod tests;
