//! A record to one line: the input checks, F2's secret gate and F3's cut (D67 e).

use std::borrow::Cow;

use serde_json::Value;

use super::SecretDropped;
use super::{
    LogError, LogRecord, MAX_FIELDS, MAX_MEMBERS, MAX_NAME_BYTES, MAX_RECORD_BYTES,
    MAX_STRING_BYTES, SCORES_FIELD,
};

/// Keys the writer owns: the record's reserved keys and its marks.
const RESERVED: [&str; 6] = ["time", "outcome", "reason", "raw", "secret_dropped", "cut"];
/// The value a scanned name without a value is paired with (`render`, `cut_to_fit`).
static NO_VALUE: Value = Value::Null;
/// Fewest characters after `hf_` for a Hugging Face token (theirs have 34).
const HF_MIN_TAIL: usize = 20;
/// Deepest nesting of arrays and objects in a value.
const MAX_DEPTH: usize = 32;
/// A measured size past this is "too big for one line" (the exact size is never needed).
const SIZE_LIMIT: usize = MAX_RECORD_BYTES + 1;

/// A rendered line, newline included, at most [`MAX_RECORD_BYTES`].
pub(super) struct Line {
    pub(super) bytes: Vec<u8>,
    pub(super) secret_dropped: Option<SecretDropped>,
    pub(super) cut: Vec<String>,
}

/// Which fields the bounded-input rule drops whole (`validate`): per non-raw field, and the
/// raw part as one.
pub(super) struct Bounds {
    /// Per non-raw field, in order: whether it holds a value past the bounds.
    fields: Vec<bool>,
    /// Whether some raw field does (the raw part is only ever dropped whole).
    raw: bool,
}

/// The writer's input rules (module docs of `log`): kebab-case codes, `[a-z0-9_]` names, no
/// reserved key among the non-raw fields, at most [`MAX_FIELDS`] in each part, values nested
/// at most [`MAX_DEPTH`] deep (inside what is kept). Returns which fields hold a value past
/// the input bounds (`bounds`). Errors never echo a code, a name or a value (one could hold a
/// secret, and the error is printed on stderr).
pub(super) fn validate(record: &LogRecord) -> Result<Bounds, LogError> {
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
    }
    if (record.fields.iter()).any(|(k, _)| RESERVED.contains(&k.as_str())) {
        return invalid("a non-raw field uses a reserved name");
    }
    let too_deep = || LogError::InvalidRecord("a value is nested more than 32 deep".to_owned());
    let fields = (record.fields.iter())
        .map(|(_, v)| bounds(v).ok_or_else(too_deep))
        .collect::<Result<Vec<_>, _>>()?;
    let mut raw = false;
    for (_, v) in &record.raw {
        raw |= bounds(v).ok_or_else(too_deep)?;
    }
    Ok(Bounds { fields, raw })
}

/// Whether `value` holds a string or object key longer than [`MAX_STRING_BYTES`], or an
/// array or object with more than [`MAX_MEMBERS`] members (bounded input, F3); `None` when it
/// nests arrays and objects more than [`MAX_DEPTH`] deep. Walked without recursion with one
/// iterator per level, and a container past the bound is never entered, so the scratch is
/// bounded by the depth limit however wide or long the value.
fn bounds(value: &Value) -> Option<bool> {
    enum Level<'v> {
        Array(std::slice::Iter<'v, Value>),
        Object(serde_json::map::Iter<'v>),
    }
    let mut oversized = false;
    let mut stack: Vec<Level<'_>> = Vec::with_capacity(MAX_DEPTH);
    let mut next = Some(value);
    loop {
        let level = match next.take() {
            Some(Value::String(s)) => {
                oversized |= s.len() > MAX_STRING_BYTES;
                None
            }
            Some(Value::Array(items)) if items.len() > MAX_MEMBERS => {
                oversized = true;
                None
            }
            Some(Value::Object(map)) if map.len() > MAX_MEMBERS => {
                oversized = true;
                None
            }
            Some(Value::Array(items)) => Some(Level::Array(items.iter())),
            Some(Value::Object(map)) => Some(Level::Object(map.iter())),
            Some(Value::Null | Value::Bool(_) | Value::Number(_)) | None => None,
        };
        if let Some(level) = level {
            if stack.len() >= MAX_DEPTH {
                return None;
            }
            stack.push(level);
        }
        let Some(level) = stack.last_mut() else {
            return Some(oversized);
        };
        next = match level {
            Level::Array(items) => items.next(),
            Level::Object(members) => members.next().map(|(k, v)| {
                oversized |= k.len() > MAX_STRING_BYTES;
                v
            }),
        };
        if next.is_none() {
            stack.pop();
        }
    }
}

/// Drops `value` without recursion (`Value`'s own drop recurses, so a deeply nested value a
/// caller handed in could overflow the stack when its record is dropped or a field replaced).
/// The scratch is one iterator per nesting level, however wide the value.
pub(super) fn dispose(value: Value) {
    enum Level {
        Array(std::vec::IntoIter<Value>),
        Object(serde_json::map::IntoIter),
    }
    let open = |v: Value| match v {
        Value::Array(items) => Some(Level::Array(items.into_iter())),
        Value::Object(map) => Some(Level::Object(map.into_iter())),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
    };
    let mut stack: Vec<Level> = open(value).into_iter().collect();
    while let Some(level) = stack.last_mut() {
        let next = match level {
            Level::Array(items) => items.next(),
            Level::Object(members) => members.next().map(|(_, v)| v),
        };
        match next {
            Some(child) => stack.extend(open(child)),
            None => {
                stack.pop();
            }
        }
    }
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

/// One sequence of a part's strings, joined for the secret scan (`PartScan`): each string
/// with the (non-empty) strings just before it, so a secret split across neighbours is seen
/// whole. Before the cut each string is joined with the two before it (every split into at
/// most three consecutive strings is seen; at most three strings of [`MAX_STRING_BYTES`] at
/// once); for what the cut kept, which fits one line, all of them at once (`whole`).
struct Joined<'v> {
    whole: bool,
    recent: [&'v str; 2],
    count: usize,
    buf: String,
}

impl<'v> Joined<'v> {
    fn new(whole: bool) -> Self {
        Self {
            whole,
            recent: [""; 2],
            count: 0,
            buf: String::new(),
        }
    }

    /// Adds `text`; whether the join it closes holds a secret.
    fn push(&mut self, text: &'v str, secret: &dyn Fn(&str) -> bool) -> bool {
        if text.is_empty() {
            return false;
        }
        if self.whole {
            self.buf.push_str(text);
            return false;
        }
        let [before, last] = self.recent;
        self.recent = [last, text];
        self.count += 1;
        if self.count == 1 {
            return false;
        }
        self.buf.clear();
        for part in [before, last, text] {
            self.buf.push_str(part);
        }
        secret(&self.buf)
    }

    /// For `whole`: whether all the strings joined hold a secret.
    fn finish(&self, secret: &dyn Fn(&str) -> bool) -> bool {
        self.whole && !self.buf.is_empty() && secret(&self.buf)
    }
}

/// Whether a part holds a secret (F2): every string and key alone (each whole: longer ones
/// were dropped by the input bounds), and joined with its neighbours in two sequences (all
/// keys and strings in order, and the string values alone in order), so a key split across
/// array elements or object values is caught (as `arc-llm`'s recorder does). `whole` joins
/// all of a sequence at once (`Joined`), for what the cut kept.
fn part_has_secret<'v>(
    fields: impl IntoIterator<Item = (&'v str, &'v Value)>,
    secret: &dyn Fn(&str) -> bool,
    whole: bool,
) -> bool {
    let mut scan = PartScan {
        all: Joined::new(whole),
        values: Joined::new(whole),
        secret,
        hit: false,
    };
    for (k, v) in fields {
        scan.key(k);
        scan.walk(v);
        if scan.hit {
            return true;
        }
    }
    scan.all.finish(secret) || scan.values.finish(secret)
}

/// The scans of one part (`part_has_secret`).
struct PartScan<'s, 'v> {
    all: Joined<'v>,
    values: Joined<'v>,
    secret: &'s dyn Fn(&str) -> bool,
    hit: bool,
}

impl<'v> PartScan<'_, 'v> {
    fn key(&mut self, key: &'v str) {
        self.hit = self.hit || (self.secret)(key) || self.all.push(key, self.secret);
    }

    /// Feeds `value`'s keys and strings (depth checked by `validate`).
    fn walk(&mut self, value: &'v Value) {
        if self.hit {
            return;
        }
        match value {
            Value::String(s) => {
                self.hit = (self.secret)(s)
                    || self.all.push(s, self.secret)
                    || self.values.push(s, self.secret);
            }
            Value::Array(items) => items.iter().for_each(|v| self.walk(v)),
            Value::Object(map) => map.iter().for_each(|(k, v)| {
                self.key(k);
                self.walk(v);
            }),
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

/// Counts bytes written, failing once past [`SIZE_LIMIT`] so a big value is never serialized
/// whole only to be measured.
struct Counter(usize);

impl std::io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        if self.0 > SIZE_LIMIT {
            return Err(std::io::Error::other("past the line limit"));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `value`'s exact serialized length, counted without storing it (the cut's order between
/// fields longer than one line). Unlike [`json_len`] it never stops early: the time grows
/// with the value, the memory does not.
fn exact_len(value: &Value) -> Result<usize, LogError> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(buf.len());
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_err(|e| LogError::InvalidRecord(e.to_string()))?;
    Ok(count.0)
}

/// `value`'s serialized length, or [`SIZE_LIMIT`] when it is longer than one line.
fn json_len(value: &Value) -> Result<usize, LogError> {
    let mut counter = Counter(0);
    match serde_json::to_writer(&mut counter, value) {
        Ok(()) => Ok(counter.0),
        Err(_) if counter.0 > MAX_RECORD_BYTES => Ok(SIZE_LIMIT),
        Err(e) => Err(LogError::InvalidRecord(e.to_string())),
    }
}

/// A field on its way to the line: borrowed from the record until the cut shortens it (the
/// shortened copy fits one line), with its serialized length (capped at [`SIZE_LIMIT`]).
struct Field<'a> {
    key: &'a str,
    value: Cow<'a, Value>,
    size: usize,
    /// The exact length, for the cut's order (`size` is capped).
    rank: usize,
}

impl<'a> Field<'a> {
    fn new(key: &'a str, value: &'a Value) -> Result<Self, LogError> {
        let size = json_len(value)?;
        let rank = if size < SIZE_LIMIT {
            size
        } else {
            exact_len(value)?
        };
        Ok(Self {
            key,
            value: Cow::Borrowed(value),
            size,
            rank,
        })
    }

    /// `,"key":value`.
    fn entry_len(&self) -> usize {
        self.key.len() + 4 + self.size
    }
}

/// The raw part, written as one object in insertion order and only ever dropped whole, with
/// the serialized length of `,"raw":{…}` (capped).
struct Raw<'a> {
    fields: &'a [(String, Value)],
    entry: usize,
}

impl<'a> Raw<'a> {
    fn new(fields: &'a [(String, Value)]) -> Result<Option<Self>, LogError> {
        if fields.is_empty() {
            return Ok(None);
        }
        // `,"raw":{` + `}`, then `"key":value` per field and the commas between.
        let mut entry = ",\"raw\":{}".len() + fields.len() - 1;
        for (k, v) in fields {
            entry = entry.saturating_add(k.len() + 3 + json_len(v)?);
            if entry > SIZE_LIMIT {
                entry = SIZE_LIMIT;
                break;
            }
        }
        Ok(Some(Self { fields, entry }))
    }
}

/// Bytes of `,"cut":[…]` for `cut` plus `extra` (when not already listed); the names need no
/// escaping (`[a-z0-9_]`, or `raw`).
fn cut_len(cut: &[&str], extra: Option<&str>) -> usize {
    let extra = extra.filter(|e| !cut.contains(e));
    let names = cut.iter().copied().chain(extra);
    let (count, bytes) = names.fold((0, 0), |(n, b), name| (n + 1, b + name.len() + 2));
    if count == 0 {
        0
    } else {
        ",\"cut\":[]".len() + bytes + count - 1
    }
}

/// The record as one line after the bounded-input drop, the secret gate (F2) and the cut
/// (F3). `bounds` is what `validate` returned for `record`.
pub(super) fn render(
    record: &LogRecord,
    bounds: &Bounds,
    secret: &dyn Fn(&str) -> bool,
) -> Result<Line, LogError> {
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
    // Bounded input: a field holding a value past the bounds, and the raw part when one of
    // its fields does, are dropped whole and listed before anything scans or measures them.
    let mut oversized: Vec<&str> = Vec::new();
    if bounds.raw {
        oversized.push("raw");
    }
    let raw: &[(String, Value)] = if bounds.raw { &[] } else { &record.raw };
    let mut fields = Vec::with_capacity(record.fields.len());
    // What the scan sees of the non-raw part: the retained fields, and the names of those
    // dropped whole (written in `cut`), with no value.
    let mut scanned = Vec::with_capacity(record.fields.len());
    for ((k, v), &over) in record.fields.iter().zip(&bounds.fields) {
        if over {
            oversized.push(k);
            scanned.push((k.as_str(), &NO_VALUE));
        } else {
            fields.push((k.as_str(), v));
            scanned.push((k.as_str(), v));
        }
    }
    // The non-raw part first: a secret in both parts drops the fields (the stronger drop).
    let mut dropped = if part_has_secret(scanned, secret, false) {
        Some(SecretDropped::Fields)
    } else if part_has_secret(pairs(raw), secret, false) {
        Some(SecretDropped::Raw)
    } else {
        None
    };
    loop {
        let parts = Parts {
            prefix: &prefix,
            fields: &fields,
            raw,
            oversized: &oversized,
        };
        let (line, kept) = cut_to_fit(&parts, dropped, secret)?;
        // What is kept fits one line, so it is scanned whole (each string alone and all of
        // them joined): a secret the cut made (a shortened string joined with the next one) or
        // split across more than three strings is caught here.
        let escalate = match kept {
            Kept::Fields if dropped != Some(SecretDropped::Fields) => Some(SecretDropped::Fields),
            Kept::Raw if dropped.is_none() => Some(SecretDropped::Raw),
            _ => None,
        };
        match escalate {
            Some(more) => dropped = Some(more),
            None => return Ok(line),
        }
    }
}

/// A record's parts after the bounded-input drop: what the cut works on.
struct Parts<'a> {
    prefix: &'a str,
    fields: &'a [(&'a str, &'a Value)],
    raw: &'a [(String, Value)],
    /// The parts dropped whole for the input bounds (`raw` first), listed first in `cut`.
    oversized: &'a [&'a str],
}

/// Which retained part, if any, held a secret after the cut.
enum Kept {
    Clean,
    Fields,
    Raw,
}

/// The line for `parts` with the part `dropped` left out, cut to fit (F3), and whether what
/// it kept still holds a secret. A secret in the fields writes only the reserved keys and the
/// mark (no `cut`).
fn cut_to_fit<'a>(
    parts: &Parts<'a>,
    dropped: Option<SecretDropped>,
    secret: &dyn Fn(&str) -> bool,
) -> Result<(Line, Kept), LogError> {
    let secret_dropped = dropped;
    let prefix = parts.prefix;
    let (fields, raw, mut cut): (_, _, Vec<&str>) = match dropped {
        Some(SecretDropped::Fields) => (&[][..], &[][..], Vec::new()),
        Some(SecretDropped::Raw) => (parts.fields, &[][..], parts.oversized.to_vec()),
        None => (parts.fields, parts.raw, parts.oversized.to_vec()),
    };
    let mut fields = (fields.iter())
        .map(|&(k, v)| Field::new(k, v))
        .collect::<Result<Vec<Field<'a>>, _>>()?;
    let mut raw = Raw::new(raw)?;
    let mark = secret_dropped.map(|m| format!(",\"secret_dropped\":\"{}\"", m.code()));
    loop {
        let base = prefix.len()
            + fields.iter().map(Field::entry_len).sum::<usize>()
            + raw.as_ref().map_or(0, |r| r.entry)
            + mark.as_ref().map_or(0, String::len)
            + 2; // `}` and the newline.
        if base + cut_len(&cut, None) <= MAX_RECORD_BYTES {
            break;
        }
        if raw.take().is_some() {
            if !cut.contains(&"raw") {
                cut.push("raw");
            }
            continue;
        }
        // F3's order: the longest other string, array (or object, which can only be dropped)
        // first, short ones included; then the scores; numbers, booleans and nulls only when
        // nothing else is left.
        let pick = |want: &dyn Fn(&Field<'_>) -> bool| {
            (fields.iter().enumerate())
                .filter(|(_, f)| want(f))
                .max_by(|(i, a), (j, b)| a.rank.cmp(&b.rank).then(j.cmp(i)))
                .map(|(i, _)| i)
        };
        let content = |f: &Field<'_>| {
            matches!(
                f.value.as_ref(),
                Value::String(_) | Value::Array(_) | Value::Object(_)
            )
        };
        let index = pick(&|f| f.key != SCORES_FIELD && content(f))
            .or_else(|| pick(&|f| f.key == SCORES_FIELD))
            .or_else(|| pick(&|_| true))
            .ok_or_else(|| LogError::InvalidRecord("cannot fit in one line".to_owned()))?;
        let Some(field) = fields.get_mut(index) else {
            return Err(LogError::InvalidRecord("cannot fit in one line".to_owned()));
        };
        let key = field.key;
        // The excess counts this field's name in the cut list, so the list has room.
        let excess = (base + cut_len(&cut, Some(key))).saturating_sub(MAX_RECORD_BYTES);
        if !shorten(field, excess)? {
            fields.remove(index);
        }
        if !cut.contains(&key) {
            cut.push(key);
        }
    }
    // The kept fields and every name the `cut` list writes (`raw` included, harmlessly).
    let written = (fields.iter().map(|f| (f.key, f.value.as_ref())))
        .chain(cut.iter().map(|&name| (name, &NO_VALUE)));
    let kept = if part_has_secret(written, secret, true) {
        Kept::Fields
    } else if (raw.as_ref()).is_some_and(|r| part_has_secret(pairs(r.fields), secret, true)) {
        Kept::Raw
    } else {
        Kept::Clean
    };
    let bytes = write_line(
        prefix.to_owned(),
        &fields,
        raw.as_ref(),
        mark.as_deref(),
        &cut,
    )?;
    let line = Line {
        bytes,
        secret_dropped,
        cut: cut.into_iter().map(str::to_owned).collect(),
    };
    Ok((line, kept))
}

/// The line itself: `prefix`, the fields, the raw part, the secret mark, the cut list, `}`
/// and a newline, measured once more against [`MAX_RECORD_BYTES`].
fn write_line(
    prefix: String,
    fields: &[Field<'_>],
    raw: Option<&Raw<'_>>,
    mark: Option<&str>,
    cut: &[&str],
) -> Result<Vec<u8>, LogError> {
    let mut out = prefix.into_bytes();
    let value = |out: &mut Vec<u8>, v: &Value| {
        serde_json::to_writer(out, v).map_err(|e| LogError::InvalidRecord(e.to_string()))
    };
    for f in fields {
        out.extend_from_slice(b",\"");
        out.extend_from_slice(f.key.as_bytes());
        out.extend_from_slice(b"\":");
        value(&mut out, &f.value)?;
    }
    if let Some(raw) = raw {
        out.extend_from_slice(b",\"raw\":{");
        for (i, (k, v)) in raw.fields.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.push(b'"');
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(b"\":");
            value(&mut out, v)?;
        }
        out.push(b'}');
    }
    if let Some(mark) = mark {
        out.extend_from_slice(mark.as_bytes());
    }
    if !cut.is_empty() {
        out.extend_from_slice(b",\"cut\":[");
        for (i, name) in cut.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            out.push(b'"');
            out.extend_from_slice(name.as_bytes());
            out.push(b'"');
        }
        out.push(b']');
    }
    out.extend_from_slice(b"}\n");
    if out.len() > MAX_RECORD_BYTES {
        return Err(LogError::InvalidRecord("cannot fit in one line".to_owned()));
    }
    Ok(out)
}

/// Shortens `field` by at least `excess` serialized bytes, if it is a string or an array
/// that keeps something; `false` means drop it. Only the kept prefix is copied, so the work
/// and memory are bounded by one line however long the value.
fn shorten(field: &mut Field<'_>, excess: usize) -> Result<bool, LogError> {
    // The new size: what is left of one line for this field (`size` may be capped, `excess`
    // was computed with the same `size`, so their difference is exact).
    let budget = field.size.saturating_sub(excess);
    let shortened = match field.value.as_ref() {
        Value::String(s) => {
            // The longest prefix whose escaped form, quotes included, fits the budget.
            let room = budget.saturating_sub(2);
            let mut used = 0;
            let mut keep = 0;
            for (i, c) in s.char_indices() {
                used += escaped_len(c);
                if used > room {
                    break;
                }
                keep = i + c.len_utf8();
            }
            if keep == 0 {
                return Ok(false);
            }
            Value::String(s.get(..keep).unwrap_or_default().to_owned())
        }
        Value::Array(items) => {
            // The longest prefix of elements that fits, brackets and commas counted.
            let mut used = 2;
            let mut keep = 0;
            for item in items {
                let add = json_len(item)? + usize::from(keep > 0);
                if used + add > budget {
                    break;
                }
                used += add;
                keep += 1;
            }
            if keep == 0 {
                return Ok(false);
            }
            Value::Array(items.get(..keep).unwrap_or_default().to_vec())
        }
        _ => return Ok(false),
    };
    field.size = json_len(&shortened)?;
    field.rank = field.size;
    field.value = Cow::Owned(shortened);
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

/// A part's fields as `(name, value)` pairs.
fn pairs(part: &[(String, Value)]) -> impl Iterator<Item = (&str, &Value)> {
    part.iter().map(|(k, v)| (k.as_str(), v))
}
