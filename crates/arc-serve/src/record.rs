//! The serve record (D67 e, part 2: M5/08f2; spec F1, F2): which fields one serve's log line
//! has. The paper (§2.2.2) logs nothing; the record is this project's, for calibration and
//! audit. Fields that need what the serve did not obtain are absent, never substituted; raw
//! text goes only in the raw part, written only with the setting (F2); the writer
//! ([`crate::ServeLog::append`]) scans, cuts and stores it.

use arc_build::{Kind, StoreKey};
use serde_json::{Map, Value, json};

use crate::flow::{Served, Trace, size_problem};
use crate::log::{LogRecord, MAX_MEMBERS, SCORES_FIELD};
use crate::{Coverage, Outcome, ServeError};

/// How many scores a record keeps above [`MAX_MEMBERS`] keys (F1).
const TOP_SCORES: usize = 64;

/// `x` rounded to 4 decimal places (08f1 review: 4,096 rounded scores fit one record); a NaN
/// or infinite score is `null`.
fn round4(x: f32) -> Value {
    if x.is_finite() {
        json!((f64::from(x) * 1e4).round() / 1e4)
    } else {
        Value::Null
    }
}

/// `x` as its shortest decimal that reads back as the same `f32` (`0.8`, not
/// `0.800000011920929`): the calibration and IS1's decision numbers (best, runner-up,
/// margin), so the record never shows a refused score meeting the logged threshold (08f2 r3).
fn short(x: f32) -> Value {
    x.to_string()
        .parse::<f64>()
        .map_or(Value::Null, |v| json!(v))
}

/// The per-key score fields (F1): every score in registration order, rounded, while there
/// are at most [`MAX_MEMBERS`] keys; above that the top 64 in descending order under
/// [`SCORES_FIELD`], their key indices under `score_keys`, and `truncated`.
pub(crate) fn scores_fields(scores: &[f32]) -> Vec<(&'static str, Value)> {
    if scores.len() <= MAX_MEMBERS {
        let all = scores.iter().map(|&s| round4(s)).collect();
        return vec![(SCORES_FIELD, Value::Array(all))];
    }
    let mut order: Vec<usize> = (0..scores.len()).collect();
    let key = |i: &usize| scores.get(*i).copied().filter(|s| !s.is_nan());
    order.sort_by(|a, b| {
        key(b)
            .partial_cmp(&key(a))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    order.truncate(TOP_SCORES);
    let top = (order.iter()).map(|&i| scores.get(i).map_or(Value::Null, |&s| round4(s)));
    vec![
        (SCORES_FIELD, Value::Array(top.collect())),
        ("score_keys", json!(order)),
        ("truncated", Value::Bool(true)),
    ]
}

/// The record of an error outside [`crate::ServeSession::serve`] (M5/08g: a refused open, a
/// store-path refusal): outcome `error`, `reason` (a kebab-case code such as
/// [`crate::OpenError::code`]), the question's byte length, and its keyed digest when `key`
/// (the store key) was read and the question is within the question checks (non-blank, at
/// most `max_query_bytes`): an oversized string is never hashed (Codex spec review M3).
///
/// `reason` is a fixed code (`&'static str`), never formatted error text: the record's
/// non-raw part holds no free text (08f2 r3).
pub fn error_record(
    reason: &'static str,
    question: &str,
    key: Option<&StoreKey>,
    max_query_bytes: usize,
) -> LogRecord {
    let mut record = LogRecord::new("error", Some(reason));
    record.insert("question_bytes", json!(question.len()));
    let askable = size_problem(question, max_query_bytes).is_none();
    if let Some(key) = key.filter(|_| askable) {
        record.insert(
            "question_digest",
            json!(key.question_digest(question.as_bytes())),
        );
    }
    record
}

/// The kind of a value T extracted, as F1 logs it per value (08f2 r3: the value's kind, not
/// its slot's; the slot's kind is in the entry): `integer` for a number with no fractional
/// part within ±2^53, else `number`; `text`; `boolean`; a list, table or record by its
/// leaves: their one kind, `number` for integers beside other numbers, else `mixed`; an empty
/// container inside contributes no leaves (08f2 r4, C3: `[[1], []]` is `integer`). `None`
/// (the field is absent) for `null`, a container with no leaves or one with a `null` leaf.
/// Money and percent leaves are plain numbers in JSON: `number` or `integer`.
pub(crate) fn observed_kind(value: &Value) -> Option<Kind> {
    observed(value).ok().flatten()
}

/// A `null` leaf: the observed kind is absent ([`observed_kind`]).
struct NullLeaf;

/// [`observed_kind`], telling a value with no leaves (`Ok(None)`, an empty container) from
/// one with a `null` leaf (`Err`).
fn observed(value: &Value) -> Result<Option<Kind>, NullLeaf> {
    Ok(Some(match value {
        Value::Null => return Err(NullLeaf),
        Value::Bool(_) => Kind::Boolean,
        Value::String(_) => Kind::Text,
        Value::Number(n) => {
            // Exact for JSON integers (an `f64` would round 2^53 + 1 down to 2^53).
            let whole = match (n.as_i64(), n.as_u64(), n.as_f64()) {
                (Some(i), _, _) => i.unsigned_abs() <= MAX_SAFE_INTEGER,
                (None, Some(u), _) => u <= MAX_SAFE_INTEGER,
                (None, None, Some(f)) => f.fract() == 0.0 && f.abs() <= SAFE_F64,
                (None, None, None) => false,
            };
            if whole { Kind::Integer } else { Kind::Number }
        }
        Value::Array(items) => return leaves_kind(items.iter()),
        Value::Object(fields) => return leaves_kind(fields.values()),
    }))
}

/// 2^53: the largest magnitude an `integer` value may have (D67 a).
const MAX_SAFE_INTEGER: u64 = 1 << 53;

/// [`MAX_SAFE_INTEGER`] as an `f64` (exact).
const SAFE_F64: f64 = 9_007_199_254_740_992.0;

/// The one kind of `leaves` ([`observed`]); a leaf with no leaves of its own adds nothing.
fn leaves_kind<'a>(leaves: impl Iterator<Item = &'a Value>) -> Result<Option<Kind>, NullLeaf> {
    let mut kind = None;
    for leaf in leaves {
        let Some(k) = observed(leaf)? else {
            continue;
        };
        kind = Some(match (kind, k) {
            (None, k) => k,
            (Some(a), b) if a == b => a,
            (Some(Kind::Integer | Kind::Number), Kind::Integer | Kind::Number) => Kind::Number,
            _ => Kind::Mixed,
        });
    }
    Ok(kind)
}

/// What the session contributes to a record.
pub(crate) struct Context<'a> {
    pub(crate) key: Option<&'a StoreKey>,
    pub(crate) profile: &'a str,
    pub(crate) min_score: f32,
    pub(crate) min_margin: f32,
    pub(crate) t_model: &'a str,
    pub(crate) raw: bool,
}

/// One serve's record (F1): its outcome (`hit`, `fallback` or `error`), reason code and the
/// fields `trace` holds; for a question refused for its size only the byte length (no
/// digest, no raw text, M3).
#[allow(
    clippy::too_many_lines,
    reason = "a flat list of the record's fields, in F1's order"
)]
pub(crate) fn serve_record(
    cx: &Context<'_>,
    question: &str,
    trace: &Trace,
    result: &Result<Served, ServeError>,
) -> LogRecord {
    let fallback_reason = trace.fallback.as_ref().map(|f| f.reason.code());
    let (outcome, reason) = match result {
        Ok(served) => match &served.outcome {
            Outcome::Hit(_) => ("hit", None),
            Outcome::Source(s) => ("fallback", Some(s.fallback.reason.code())),
        },
        Err(e) => ("error", Some(e.code())),
    };
    let mut r = LogRecord::new(outcome, reason);
    r.insert("question_bytes", json!(question.len()));
    if trace.size_refused {
        return r;
    }
    if let Some(key) = cx.key {
        r.insert(
            "question_digest",
            json!(key.question_digest(question.as_bytes())),
        );
    }
    if let Err(e) = result {
        if let Some(call) = e.call() {
            r.insert("call", json!(call.code()));
        }
        if let ServeError::Source(problem) = e {
            r.insert("source_problem", json!(problem.code()));
        }
        if let Some(code) = fallback_reason {
            r.insert("fallback_reason", json!(code));
        }
    }
    r.insert("embedder_profile", json!(cx.profile));
    r.insert(
        "calibration",
        json!({"min_score": short(cx.min_score), "min_margin": short(cx.min_margin)}),
    );
    if let Some(m) = &trace.matching {
        for (name, value) in scores_fields(&trace.scores) {
            r.insert(name, value);
        }
        // Only the per-key scores are rounded; the decision numbers keep full precision.
        let score = |s: crate::Score| json!({"entry": s.entry, "score": short(s.score)});
        if let Some(best) = m.best {
            r.insert("best", score(best));
        }
        if let Some(runner_up) = m.runner_up {
            r.insert("runner_up", score(runner_up));
        }
        if let Some(margin) = m.margin {
            r.insert("margin", short(margin));
        }
    }
    if let (Some(root), Some(template)) = (&trace.root, &trace.template) {
        r.insert("root", json!(root));
        r.insert("template", json!(template));
    }
    if !trace.value_checks.is_empty() {
        let values = (trace.value_checks.iter().enumerate()).map(|(k, c)| {
            let mut v = Map::new();
            let value = (trace.values.as_ref()).and_then(|values| values.get(k));
            if let Some(kind) = value.and_then(observed_kind) {
                v.insert(
                    "kind".into(),
                    serde_json::to_value(kind).unwrap_or(Value::Null),
                );
            }
            v.insert("d3".into(), json!(c.d3));
            if let Some(d4) = c.d4 {
                v.insert("d4".into(), json!(d4));
            }
            Value::Object(v)
        });
        r.insert("values", Value::Array(values.collect()));
    }
    if let Some(a) = trace.accounting {
        r.insert("unexplained", json!(a.unexplained));
        r.insert("number_words", json!(a.number_words));
    }
    if let Some(fast) = trace.fast_accept {
        r.insert("fast_accept", json!(fast));
    }
    if let Some(verdict) = trace.equivalence {
        r.insert("equivalence", json!(verdict.code()));
    }
    if let Some(coverage) = trace.coverage {
        let label = match coverage {
            Coverage::Witnessed => "witnessed",
            Coverage::Extrapolated => "extrapolated",
        };
        r.insert("coverage", json!(label));
    }
    if let Some(check) = trace.answer_check {
        r.insert("answer_check", json!(check.code()));
    }
    if let Some(fault) = trace.fallback.as_ref().and_then(|f| f.fault) {
        r.insert("fault", json!(fault.code()));
    }
    r.insert("t_model", json!(cx.t_model));
    if let Some(s_model) = &trace.s_model {
        r.insert("s_model", json!(s_model));
    }
    if let Some(cost) = trace.cost {
        let mut c = Map::new();
        c.insert("target".into(), json!(cost.target.0));
        if let Some(source) = cost.source {
            c.insert("source".into(), json!(source.0));
        }
        r.insert("cost", Value::Object(c));
    }
    let ms: Map<String, Value> = (trace.ms.iter())
        .map(|(k, v)| ((*k).to_owned(), json!(v)))
        .collect();
    r.insert("ms", Value::Object(ms));
    if cx.raw {
        r.insert_raw("question", json!(question));
        if let Some(values) = &trace.values {
            r.insert_raw("values", values.clone());
        }
        if let Some(f) = &trace.fallback {
            if !f.differences.is_empty() {
                r.insert_raw("differences", json!(f.differences));
            }
            if let Some(detail) = &f.detail {
                r.insert_raw("fault", json!(detail));
            }
        }
        if let Some(answer) = &trace.s_answer {
            r.insert_raw("s_answer", json!(answer));
        }
    }
    r
}
