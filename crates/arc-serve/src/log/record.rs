//! A record to one line: the input checks, F2's secret gate and F3's cut (D67 e).

use std::borrow::Cow;

use serde_json::Value;

use super::SecretDropped;
use super::{LogError, LogRecord, MAX_FIELDS, MAX_NAME_BYTES, MAX_RECORD_BYTES, SCORES_FIELD};

/// Keys the writer owns: the record's reserved keys and its marks.
const RESERVED: [&str; 6] = ["time", "outcome", "reason", "raw", "secret_dropped", "cut"];
/// Fewest characters after `hf_` for a Hugging Face token (theirs have 34).
const HF_MIN_TAIL: usize = 20;
/// Deepest nesting of arrays and objects in a value.
const MAX_DEPTH: usize = 32;
/// Bytes of concatenated text each secret scan sees at once.
const SCAN_WINDOW: usize = 64 * 1024;
/// Bytes each scan window repeats from the one before, so a secret up to this long is always
/// whole in some window.
const SCAN_OVERLAP: usize = 4 * 1024;
/// A measured size past this is "too big for one line" (the exact size is never needed).
const SIZE_LIMIT: usize = MAX_RECORD_BYTES + 1;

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

/// A secret scan over the concatenation of many strings, in windows of [`SCAN_WINDOW`] bytes
/// that overlap by [`SCAN_OVERLAP`], so its memory stays bounded however long the text, and
/// a secret split across strings (or up to the overlap long) is still seen whole.
struct Stream<'s> {
    secret: &'s dyn Fn(&str) -> bool,
    buf: String,
    /// Whether `buf` holds text no scan has seen yet.
    fresh: bool,
    hit: bool,
}

impl<'s> Stream<'s> {
    fn new(secret: &'s dyn Fn(&str) -> bool) -> Self {
        Self {
            secret,
            buf: String::new(),
            fresh: false,
            hit: false,
        }
    }

    fn push(&mut self, mut text: &str) {
        while !text.is_empty() && !self.hit {
            let mut take = SCAN_WINDOW.saturating_sub(self.buf.len()).min(text.len());
            while !text.is_char_boundary(take) {
                take -= 1;
            }
            if take == 0 {
                self.slide();
                continue;
            }
            let (head, rest) = text.split_at(take);
            self.buf.push_str(head);
            self.fresh = true;
            text = rest;
            if self.buf.len() + 4 > SCAN_WINDOW {
                self.slide();
            }
        }
    }

    /// Scans the window, then keeps only its last [`SCAN_OVERLAP`] bytes.
    fn slide(&mut self) {
        self.scan();
        let mut start = self.buf.len().saturating_sub(SCAN_OVERLAP);
        while !self.buf.is_char_boundary(start) {
            start += 1;
        }
        self.buf.drain(..start);
    }

    fn scan(&mut self) {
        if self.fresh && !self.hit {
            self.hit = (self.secret)(&self.buf);
        }
        self.fresh = false;
    }

    fn finish(mut self) -> bool {
        self.scan();
        self.hit
    }
}

/// Whether a part holds a secret: every string and key alone (one longer than a window in
/// windows of its own), and within two concatenations (all keys and strings in order, and
/// the string values alone in order), so a key split across array elements or object values
/// is caught (as `arc-llm`'s recorder does).
fn part_has_secret<'v>(
    fields: impl IntoIterator<Item = (&'v str, &'v Value)>,
    secret: &dyn Fn(&str) -> bool,
) -> bool {
    let mut scan = PartScan {
        all: Stream::new(secret),
        values: Stream::new(secret),
        secret,
        alone: false,
    };
    for (k, v) in fields {
        scan.key(k);
        scan.walk(v);
    }
    let PartScan {
        all, values, alone, ..
    } = scan;
    alone | all.finish() | values.finish()
}

/// The scans of one part (`part_has_secret`).
struct PartScan<'s> {
    all: Stream<'s>,
    values: Stream<'s>,
    secret: &'s dyn Fn(&str) -> bool,
    /// Whether some string or key alone was a hit.
    alone: bool,
}

impl PartScan<'_> {
    fn one(&mut self, text: &str) {
        if self.alone {
            return;
        }
        self.alone = if text.len() <= SCAN_WINDOW {
            (self.secret)(text)
        } else {
            let mut own = Stream::new(self.secret);
            own.push(text);
            own.finish()
        };
    }

    fn key(&mut self, key: &str) {
        self.one(key);
        self.all.push(key);
    }

    /// Feeds `value`'s keys and strings (depth checked by `validate`).
    fn walk(&mut self, value: &Value) {
        match value {
            Value::String(s) => {
                self.one(s);
                self.all.push(s);
                self.values.push(s);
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
/// fields longer than one line).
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
    // The non-raw part first: a secret in both parts drops the fields (the stronger drop).
    let mut dropped = if part_has_secret(pairs(&record.fields), secret) {
        Some(SecretDropped::Fields)
    } else if part_has_secret(pairs(&record.raw), secret) {
        Some(SecretDropped::Raw)
    } else {
        None
    };
    loop {
        let (line, kept) = cut_to_fit(record, &prefix, dropped, secret)?;
        // What is kept fits one line, so one scan window: a secret the windows of the whole
        // record missed (longer than their overlap, across a boundary) is seen whole here.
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

/// Which retained part, if any, held a secret after the cut.
enum Kept {
    Clean,
    Fields,
    Raw,
}

/// The line for `record` with the parts `dropped` left out, cut to fit (F3), and whether
/// what it kept still holds a secret.
fn cut_to_fit(
    record: &LogRecord,
    prefix: &str,
    dropped: Option<SecretDropped>,
    secret: &dyn Fn(&str) -> bool,
) -> Result<(Line, Kept), LogError> {
    let secret_dropped = dropped;
    let (fields, raw) = match dropped {
        Some(SecretDropped::Fields) => (&[][..], &[][..]),
        Some(SecretDropped::Raw) => (&record.fields[..], &[][..]),
        None => (&record.fields[..], &record.raw[..]),
    };
    let mut fields = (fields.iter())
        .map(|(k, v)| Field::new(k, v))
        .collect::<Result<Vec<_>, _>>()?;
    let mut raw = Raw::new(raw)?;
    let mark = secret_dropped.map(|m| format!(",\"secret_dropped\":\"{}\"", m.code()));
    let mut cut: Vec<&str> = Vec::new();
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
    let kept = if part_has_secret(fields.iter().map(|f| (f.key, f.value.as_ref())), secret) {
        Kept::Fields
    } else if (raw.as_ref()).is_some_and(|r| part_has_secret(pairs(r.fields), secret)) {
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
