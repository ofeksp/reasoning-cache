//! A record to one line: the input checks, F2's secret gate and F3's cut (D67 e).

use serde_json::Value;

use super::SecretDropped;
use super::{LogError, LogRecord, MAX_FIELDS, MAX_NAME_BYTES, MAX_RECORD_BYTES, SCORES_FIELD};

/// Keys the writer owns: the record's reserved keys and its marks.
const RESERVED: [&str; 6] = ["time", "outcome", "reason", "raw", "secret_dropped", "cut"];
/// Fields at most this long (serialized) are left alone until every longer string and array
/// and the scores were cut.
const SHORT_BYTES: usize = 64;
/// Fewest characters after `hf_` for a Hugging Face token (theirs have 34).
const HF_MIN_TAIL: usize = 20;
/// Deepest nesting of arrays and objects in a value.
const MAX_DEPTH: usize = 32;

/// A rendered line, newline included, at most [`MAX_RECORD_BYTES`].
pub(super) struct Line {
    pub(super) bytes: Vec<u8>,
    pub(super) secret_dropped: Option<SecretDropped>,
    pub(super) cut: Vec<String>,
}

/// The writer's input rules (module docs of `log`): kebab-case codes, `[a-z0-9_]` names, no
/// reserved key among the non-raw fields, at most [`MAX_FIELDS`] in each part, values nested
/// at most [`MAX_DEPTH`] deep. Errors never echo a code, a name or a value (one could hold a
/// secret, and the error is printed on stderr).
pub(super) fn validate(record: &LogRecord) -> Result<(), LogError> {
    let invalid = |what: &str| Err(LogError::InvalidRecord(what.to_owned()));
    let code_ok = |c: &str| {
        (1..=MAX_NAME_BYTES).contains(&c.len())
            && c.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    let name_ok = |n: &str| {
        (1..=MAX_NAME_BYTES).contains(&n.len())
            && n.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    if !code_ok(&record.outcome) {
        return invalid("the outcome is not a kebab-case code of 1-64 bytes");
    }
    if record.reason.as_deref().is_some_and(|r| !code_ok(r)) {
        return invalid("the reason is not a kebab-case code of 1-64 bytes");
    }
    for fields in [&record.fields, &record.raw] {
        if fields.len() > MAX_FIELDS {
            return invalid("more than 256 fields in one part");
        }
        if fields.iter().any(|(k, _)| !name_ok(k)) {
            return invalid("a field name is not 1-64 bytes of [a-z0-9_]");
        }
        if fields.iter().any(|(_, v)| too_deep(v)) {
            return invalid("a value is nested more than 32 deep");
        }
    }
    if (record.fields.iter()).any(|(k, _)| RESERVED.contains(&k.as_str())) {
        return invalid("a non-raw field uses a reserved name");
    }
    Ok(())
}

/// Whether `value` nests arrays or objects more than [`MAX_DEPTH`] deep, checked without
/// recursion (so the later recursive walks and serialization stay within the stack).
fn too_deep(value: &Value) -> bool {
    let mut stack = vec![(value, 0usize)];
    while let Some((v, depth)) = stack.pop() {
        let children: Box<dyn Iterator<Item = &Value>> = match v {
            Value::Array(items) => Box::new(items.iter()),
            Value::Object(map) => Box::new(map.values()),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => continue,
        };
        if depth >= MAX_DEPTH {
            return true;
        }
        stack.extend(children.map(|c| (c, depth + 1)));
    }
    false
}

/// Whether `text` may hold a secret (F2): `arc-llm`'s markers, a Hugging Face token, or the
/// caller's scan.
pub(super) fn is_secret(text: &str, extra: Option<&(dyn Fn(&str) -> bool + Send + Sync)>) -> bool {
    arc_llm::has_secret_marker(text) || has_hf_token(text) || extra.is_some_and(|scan| scan(text))
}

/// `hf_` (any case) followed by at least [`HF_MIN_TAIL`] ASCII letters or digits.
fn has_hf_token(text: &str) -> bool {
    let bytes = text.as_bytes();
    (0..bytes.len()).any(|i| {
        bytes
            .get(i..i + 3)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"hf_"))
            && (bytes.get(i + 3..i + 3 + HF_MIN_TAIL))
                .is_some_and(|t| t.iter().all(u8::is_ascii_alphanumeric))
    })
}

/// Whether any string or key in `value` is a secret.
fn value_has_secret(value: &Value, secret: &dyn Fn(&str) -> bool) -> bool {
    match value {
        Value::String(s) => secret(s),
        Value::Array(items) => items.iter().any(|v| value_has_secret(v, secret)),
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| secret(k) || value_has_secret(v, secret)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

fn part_has_secret(fields: &[(String, Value)], secret: &dyn Fn(&str) -> bool) -> bool {
    (fields.iter()).any(|(k, v)| secret(k) || value_has_secret(v, secret))
}

/// A field on its way to the line, with its value's serialized length.
struct Field {
    key: String,
    value: Value,
    size: usize,
}

impl Field {
    fn new(key: String, value: Value) -> Result<Self, LogError> {
        let size = json_len(&value)?;
        Ok(Self { key, value, size })
    }

    /// `,"key":value`.
    fn entry_len(&self) -> usize {
        self.key.len() + 4 + self.size
    }
}

fn json_len(value: &Value) -> Result<usize, LogError> {
    serde_json::to_vec(value)
        .map(|v| v.len())
        .map_err(|e| LogError::InvalidRecord(e.to_string()))
}

/// The record as one line after the secret gate (F2) and the cut (F3). `validate` ran.
pub(super) fn render(record: &LogRecord, secret: &dyn Fn(&str) -> bool) -> Result<Line, LogError> {
    // The codes are written as they are, before any gate: one that may hold a secret (only a
    // caller's scan can match a kebab-case code) refuses the record.
    if secret(&record.outcome) || record.reason.as_deref().is_some_and(secret) {
        let what = "the outcome or reason may hold a secret".to_owned();
        return Err(LogError::InvalidRecord(what));
    }
    let mut prefix = format!(
        "{{\"time\":{},\"outcome\":\"{}\"",
        record.time, record.outcome
    );
    if let Some(reason) = &record.reason {
        prefix.push_str(",\"reason\":\"");
        prefix.push_str(reason);
        prefix.push('"');
    }
    let (secret_dropped, fields, raw) = if part_has_secret(&record.fields, secret) {
        (Some(SecretDropped::Fields), &[][..], &[][..])
    } else if part_has_secret(&record.raw, secret) {
        (Some(SecretDropped::Raw), &record.fields[..], &[][..])
    } else {
        (None, &record.fields[..], &record.raw[..])
    };
    let mut fields = (fields.iter())
        .map(|(k, v)| Field::new(k.clone(), v.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut raw = if raw.is_empty() {
        None
    } else {
        let map = raw.iter().map(|(k, v)| (k.clone(), v.clone()));
        let object = Value::Object(map.into_iter().collect());
        Some(Field::new("raw".to_owned(), object)?)
    };
    let mark = secret_dropped.map(|m| format!(",\"secret_dropped\":\"{}\"", m.code()));
    let mut cut: Vec<String> = Vec::new();
    loop {
        let cut_len = if cut.is_empty() {
            0
        } else {
            ",\"cut\":".len() + json_len(&serde_json::json!(cut))?
        };
        let total = prefix.len()
            + fields.iter().map(Field::entry_len).sum::<usize>()
            + raw.as_ref().map_or(0, Field::entry_len)
            + mark.as_ref().map_or(0, String::len)
            + cut_len
            + 2; // `}` and the newline.
        let Some(excess) = total.checked_sub(MAX_RECORD_BYTES).filter(|&e| e > 0) else {
            break;
        };
        let victim = if raw.take().is_some() {
            "raw".to_owned()
        } else {
            let pick = |want: &dyn Fn(&Field) -> bool| {
                (fields.iter().enumerate())
                    .filter(|(_, f)| want(f))
                    .max_by(|(i, a), (j, b)| a.size.cmp(&b.size).then(j.cmp(i)))
                    .map(|(i, _)| i)
            };
            let index = pick(&|f| f.key != SCORES_FIELD && f.size > SHORT_BYTES)
                .or_else(|| pick(&|f| f.key == SCORES_FIELD))
                .or_else(|| pick(&|_| true))
                .ok_or_else(|| LogError::InvalidRecord("cannot fit in one line".to_owned()))?;
            let key = fields
                .get(index)
                .map_or_else(String::new, |f| f.key.clone());
            let keep = fields
                .get_mut(index)
                .map(|f| shorten(f, excess))
                .transpose()?
                .unwrap_or(false);
            if !keep {
                fields.remove(index);
            }
            key
        };
        if !cut.contains(&victim) {
            cut.push(victim);
        }
    }
    let bytes = write_line(
        prefix,
        fields.iter().chain(raw.as_ref()),
        mark.as_deref(),
        &cut,
    )?;
    Ok(Line {
        bytes,
        secret_dropped,
        cut,
    })
}

/// The line itself: `prefix`, the fields, the secret mark, the cut list, `}` and a newline,
/// measured once more against [`MAX_RECORD_BYTES`].
fn write_line<'a>(
    mut out: String,
    fields: impl Iterator<Item = &'a Field>,
    mark: Option<&str>,
    cut: &[String],
) -> Result<Vec<u8>, LogError> {
    for f in fields {
        out.push_str(",\"");
        out.push_str(&f.key);
        out.push_str("\":");
        let value =
            serde_json::to_string(&f.value).map_err(|e| LogError::InvalidRecord(e.to_string()))?;
        out.push_str(&value);
    }
    if let Some(mark) = mark {
        out.push_str(mark);
    }
    if !cut.is_empty() {
        out.push_str(",\"cut\":");
        out.push_str(&serde_json::json!(cut).to_string());
    }
    out.push_str("}\n");
    if out.len() > MAX_RECORD_BYTES {
        return Err(LogError::InvalidRecord("cannot fit in one line".to_owned()));
    }
    Ok(out.into_bytes())
}

/// Shortens `field` by at least `excess` serialized bytes, if it is a string or an array
/// that keeps something; `false` means drop it.
fn shorten(field: &mut Field, excess: usize) -> Result<bool, LogError> {
    match &mut field.value {
        Value::String(s) => {
            // The longest prefix whose escaped form (quotes included) fits the new size.
            let budget = field.size.saturating_sub(excess).saturating_sub(2);
            let mut used = 0;
            let mut keep = 0;
            for (i, c) in s.char_indices() {
                used += escaped_len(c);
                if used > budget {
                    break;
                }
                keep = i + c.len_utf8();
            }
            if keep == 0 {
                return Ok(false);
            }
            s.truncate(keep);
        }
        Value::Array(items) => {
            let mut saved = 0;
            while saved < excess {
                let Some(last) = items.pop() else {
                    return Ok(false);
                };
                saved += json_len(&last)? + usize::from(!items.is_empty());
            }
            if items.is_empty() {
                return Ok(false);
            }
        }
        _ => return Ok(false),
    }
    field.size = json_len(&field.value)?;
    Ok(true)
}

/// Bytes `c` takes inside a JSON string as `serde_json` writes it.
fn escaped_len(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        c if u32::from(c) < 0x20 => 6,
        c => c.len_utf8(),
    }
}
