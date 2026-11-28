//! `arc serve`'s stdout (M5/08g G2, D67 f): one labelled line per item, every model, guest,
//! cache and path string escaped with arc-llm's character rule (the one `display_safe` uses),
//! never `Debug`. A [`Report`] is the printable view of an [`arc_serve::Served`]: it borrows
//! only what G2 prints, so [`arc_serve::Serving::trace`] and a fallback's raw `detail` (A16,
//! 08f2 security i1) never reach it. T's equivalence differences do (M5/13c C1, D72 c): model
//! text about the user's own question, like S's reply, printed on stdout only, escaped and
//! capped; the trace (stderr) and the serve record are unchanged.
//!
//! The paper (§2.2.2 IS4) returns the root's named results and narration; how they are shown,
//! and the caps, are this project's (G2).

use std::fmt::Write as _;
use std::io::{self, Write};

use arc_build::CUT_MARKER;
use arc_llm::MicroUsd;
use arc_llm::escape::push_escaped;
use arc_serve::{Coverage, Fallback, Matching, Outcome, Reason, RoleCost, ServeError, Served};
use serde_json::Value;

/// Most `result` lines (G2); a line then counts the rest.
pub(crate) const MAX_RESULTS: usize = 64;

/// Most escaped bytes of one printed item (a result, a narration line, a chunk of S's text).
pub(crate) const MAX_LINE_BYTES: usize = 1024;

/// Most `narration` lines, and most `text` lines of S's reply (G2).
pub(crate) const MAX_LINES: usize = 64;

/// Most `difference` lines (M5/13c C1): the host's E4 cap on T's list; a line then counts the
/// rest.
pub(crate) const MAX_DIFFERENCES: usize = arc_serve::MAX_DIFFERENCES;

/// Most escaped bytes of one `difference` line (M5/13c C1, Codex r1 M2): the host's E4
/// raw-byte cap per difference (256) times the longest escape per raw byte (a C0 control or
/// DEL, one byte, escapes to the six bytes `\u{1b}`), so a difference within the host's cap is
/// never cut (review r1: derived from arc-serve's cap, not copied).
pub(crate) const MAX_DIFFERENCE_LINE_BYTES: usize = arc_serve::MAX_DIFFERENCE_BYTES * 6;

/// Most escaped bytes of the narration lines together, and of S's `text` lines together.
pub(crate) const MAX_BLOCK_BYTES: usize = 16 * 1024;

/// What G2 prints of one answered serve.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Report<'a> {
    /// The cache's answer or S's.
    pub(crate) outcome: Shown<'a>,
    /// IS1's numbers, when IS1 ran.
    pub(crate) matching: Option<Matching>,
    /// The serve's total cost.
    pub(crate) cost: MicroUsd,
    /// The same per role.
    pub(crate) role_cost: RoleCost,
}

/// The printable part of a hit or a fallback.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Shown<'a> {
    /// A cache answer (IS4).
    Hit {
        /// The entry's root description.
        root: &'a str,
        /// The entry's template.
        template: &'a str,
        /// T's values, in slot order.
        values: &'a [Value],
        /// The root's named results.
        outputs: &'a Value,
        /// The answer output's description.
        answer_output: &'a str,
        /// Its value.
        answer: &'a Value,
        /// The root's narration.
        narration: &'a [String],
        /// D6's label.
        coverage: Coverage,
    },
    /// S's answer.
    Fallback {
        /// Why the cache did not serve.
        reason: Reason,
        /// S's answer line's `X`, if its reply had one.
        answer: Option<&'a str>,
        /// S's visible text.
        text: &'a str,
        /// T's differences (M5/13c C1): printed only for `not-equivalent` and
        /// `equivalence-uncertain`.
        differences: &'a [String],
    },
}

impl<'a> Shown<'a> {
    /// The printable part of a fallback: its reason and T's differences, beside S's answer
    /// line's `X` and S's visible text. Nothing else of `fallback` (its raw `detail`, the value
    /// checks) is borrowed.
    pub(crate) fn fallback(fallback: &'a Fallback, answer: Option<&'a str>, text: &'a str) -> Self {
        Self::Fallback {
            reason: fallback.reason,
            answer,
            text,
            differences: &fallback.differences,
        }
    }
}

impl<'a> From<&'a Served> for Report<'a> {
    fn from(served: &'a Served) -> Self {
        let outcome = match &served.outcome {
            Outcome::Hit(hit) => Shown::Hit {
                root: &hit.root,
                template: &hit.template,
                values: &hit.values,
                outputs: &hit.outputs,
                answer_output: &hit.answer_output,
                answer: &hit.answer,
                narration: &hit.narration,
                coverage: hit.coverage,
            },
            Outcome::Source(s) => {
                Shown::fallback(&s.fallback, s.source.answer.as_deref(), &s.source.text)
            }
        };
        Self {
            outcome,
            matching: served.matching,
            cost: served.cost,
            role_cost: served.role_cost,
        }
    }
}

/// `text` escaped (arc-llm's [`push_escaped`]), cut before the first character whose escape
/// would pass `cap` bytes (never inside an escape or a UTF-8 character), then [`CUT_MARKER`]
/// when cut.
pub(crate) fn escaped_cut(text: &str, cap: usize) -> String {
    let mut out = String::new();
    let mut one = String::new();
    for c in text.chars() {
        one.clear();
        push_escaped(&mut one, c);
        if out.len().saturating_add(one.len()) > cap {
            out.push_str(CUT_MARKER);
            break;
        }
        out.push_str(&one);
    }
    out
}

/// `line` escaped and split into chunks of at most `cap` escaped bytes, each boundary between
/// two escaped characters (never inside an escape or a UTF-8 character); nothing is dropped.
/// An empty line is one empty chunk. `cap` must hold the longest escape (`\u{10ffff}`, 10
/// bytes); a smaller cap still never loops: each chunk takes at least one character.
pub(crate) fn escaped_chunks(line: &str, cap: usize) -> Vec<String> {
    let mut chunks = vec![String::new()];
    let mut one = String::new();
    for c in line.chars() {
        one.clear();
        push_escaped(&mut one, c);
        let full = chunks
            .last()
            .is_some_and(|last| !last.is_empty() && last.len().saturating_add(one.len()) > cap);
        if full {
            chunks.push(String::new());
        }
        if let Some(last) = chunks.last_mut() {
            last.push_str(&one);
        }
    }
    chunks
}

/// A JSON value as compact JSON text (never `Debug`); escaping is the caller's.
fn json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

/// The `scores` line: IS1's best and runner-up (score and entry), and the margin or `n/a`.
fn scores_line(m: &Matching) -> String {
    let score = |s: Option<arc_serve::Score>| {
        s.map_or_else(
            || "none".to_owned(),
            |s| format!("{} (entry {})", s.score, s.entry),
        )
    };
    let margin = m.margin.map_or_else(|| "n/a".to_owned(), |m| m.to_string());
    format!(
        "scores best={} runner-up={} margin={margin}",
        score(m.best),
        score(m.runner_up)
    )
}

/// Writes `report` (G2): `outcome hit` or `outcome fallback reason=<code>` first, then the
/// labelled lines; on a fallback T's `difference` lines (only for `not-equivalent` and
/// `equivalence-uncertain`, M5/13c C1) and S's `answer` and `text` lines (Codex M8, spec B3).
///
/// # Errors
/// A write error of `out`.
pub(crate) fn write_report(report: &Report<'_>, out: &mut dyn Write) -> io::Result<()> {
    match &report.outcome {
        Shown::Hit { .. } => writeln!(out, "outcome hit")?,
        Shown::Fallback {
            reason,
            differences,
            ..
        } => {
            writeln!(out, "outcome fallback reason={reason}")?;
            if matches!(reason, Reason::NotEquivalent | Reason::EquivalenceUncertain) {
                write_differences(differences, out)?;
            }
        }
    }
    match &report.outcome {
        Shown::Hit {
            root,
            template,
            values,
            outputs,
            answer_output,
            answer,
            narration,
            coverage,
        } => {
            writeln!(out, "entry {}", escaped_cut(root, MAX_LINE_BYTES))?;
            writeln!(out, "template {}", escaped_cut(template, MAX_LINE_BYTES))?;
            if let Some(m) = &report.matching {
                writeln!(out, "{}", scores_line(m))?;
            }
            let values = json(&Value::Array(values.to_vec()));
            writeln!(out, "values {}", escaped_cut(&values, MAX_LINE_BYTES))?;
            let answer = format!("{answer_output} = {}", json(answer));
            writeln!(out, "answer {}", escaped_cut(&answer, MAX_LINE_BYTES))?;
            let coverage = match coverage {
                Coverage::Witnessed => "witnessed",
                Coverage::Extrapolated => "extrapolated",
            };
            writeln!(out, "coverage {coverage}")?;
            write_results(outputs, out)?;
            write_narration(narration, out)?;
        }
        Shown::Fallback { answer, text, .. } => {
            if let Some(m) = &report.matching {
                writeln!(out, "{}", scores_line(m))?;
            }
            match answer {
                Some(x) => writeln!(out, "answer {}", escaped_cut(x, MAX_LINE_BYTES))?,
                None => writeln!(out, "answer none")?,
            }
            write_text(text, out)?;
        }
    }
    let mut cost = format!(
        "cost total={} target={}",
        report.cost, report.role_cost.target
    );
    if let Some(source) = report.role_cost.source {
        let _ = write!(cost, " source={source}");
    }
    writeln!(out, "{cost}")?;
    out.flush()
}

/// T's `difference <text>` lines (M5/13c C1, D72 c), in T's order: at most
/// [`MAX_DIFFERENCES`], each escaped and cut at [`MAX_DIFFERENCE_LINE_BYTES`] (so a difference
/// within the host's 256-raw-byte cap is never cut), then `differences omitted <n>`. Stdout only: the
/// trace and the serve record are unchanged (A16).
fn write_differences(differences: &[String], out: &mut dyn Write) -> io::Result<()> {
    for difference in differences.iter().take(MAX_DIFFERENCES) {
        writeln!(
            out,
            "difference {}",
            escaped_cut(difference, MAX_DIFFERENCE_LINE_BYTES)
        )?;
    }
    let rest = differences.len().saturating_sub(MAX_DIFFERENCES);
    if rest > 0 {
        writeln!(out, "differences omitted {rest}")?;
    }
    Ok(())
}

/// The `result <name> = <value>` lines: at most [`MAX_RESULTS`], each cut at
/// [`MAX_LINE_BYTES`] escaped, then `results omitted <n>`.
fn write_results(outputs: &Value, out: &mut dyn Write) -> io::Result<()> {
    let items: Vec<String> = match outputs {
        Value::Object(map) => map
            .iter()
            .map(|(name, value)| format!("{name} = {}", json(value)))
            .collect(),
        Value::Null => Vec::new(),
        other => vec![json(other)],
    };
    for item in items.iter().take(MAX_RESULTS) {
        writeln!(out, "result {}", escaped_cut(item, MAX_LINE_BYTES))?;
    }
    let rest = items.len().saturating_sub(MAX_RESULTS);
    if rest > 0 {
        writeln!(out, "results omitted {rest}")?;
    }
    Ok(())
}

/// The `narration <line>` lines: the first lines while at most [`MAX_LINES`] and
/// [`MAX_BLOCK_BYTES`] escaped bytes in all (each cut at [`MAX_LINE_BYTES`]), then
/// `narration omitted <n>`.
fn write_narration(narration: &[String], out: &mut dyn Write) -> io::Result<()> {
    let mut used = 0usize;
    let mut shown = 0usize;
    for line in narration.iter().take(MAX_LINES) {
        let line = escaped_cut(line, MAX_LINE_BYTES);
        if used.saturating_add(line.len()) > MAX_BLOCK_BYTES {
            break;
        }
        used = used.saturating_add(line.len());
        shown = shown.saturating_add(1);
        writeln!(out, "narration {line}")?;
    }
    let rest = narration.len().saturating_sub(shown);
    if rest > 0 {
        writeln!(out, "narration omitted {rest}")?;
    }
    Ok(())
}

/// S's visible text as `text <chunk>` lines (Codex M8, spec B3): every source line escaped and
/// split into chunks of at most [`MAX_LINE_BYTES`] ([`escaped_chunks`]); the **last**
/// [`MAX_LINES`] chunks within [`MAX_BLOCK_BYTES`] are printed, after `text omitted <n>` when
/// earlier ones were left out, so the concluding text (a correction after the answer line
/// included) is always shown.
pub(crate) fn write_text(text: &str, out: &mut dyn Write) -> io::Result<()> {
    let chunks: Vec<String> = text
        .lines()
        .flat_map(|line| escaped_chunks(line, MAX_LINE_BYTES))
        .collect();
    let mut used = 0usize;
    let mut first = chunks.len();
    for chunk in chunks.iter().rev().take(MAX_LINES) {
        if used.saturating_add(chunk.len()) > MAX_BLOCK_BYTES {
            break;
        }
        used = used.saturating_add(chunk.len());
        first = first.saturating_sub(1);
    }
    if first > 0 {
        writeln!(out, "text omitted {first}")?;
    }
    for chunk in chunks.iter().skip(first) {
        writeln!(out, "text {chunk}")?;
    }
    Ok(())
}

/// A serve error for stderr (G2): `ServeError::Busy` has its own message; every other error
/// is its message and causes, each escaped.
pub(crate) fn serve_error_message(e: &ServeError) -> String {
    match e {
        ServeError::Busy => "the session is still running an earlier serve's guest (an \
            interrupted serve's guest ends on its own); nothing ran and nothing was sent: try \
            again"
            .to_owned(),
        e => crate::build::safe_chain(e),
    }
}

#[cfg(test)]
mod tests;
