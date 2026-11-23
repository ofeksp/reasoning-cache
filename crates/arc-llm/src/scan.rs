//! The bounded JSON string scan behind the recorder's secret check and the live client's
//! kept-body redaction (D50 b, d): every decoded string, the concatenations the check runs
//! on, and a leniently unescaped view, in work and depth bounded by the fixture size.

use std::collections::HashMap;
use std::fmt;

use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

/// How deep the scan follows strings that are themselves JSON.
const MAX_NESTED_JSON: u8 = 4;

/// Deepest nesting of arrays and objects the scan follows in one JSON text (below
/// `serde_json`'s reader limit of 128, so a fixture the scan accepts can be read back, and
/// the scan never silently stops at that limit). Deeper is incomplete (D50 b).
const MAX_JSON_DEPTH: usize = 100;

/// Scan work allowed per byte of fixture text (D50 b): each nesting level decodes at most
/// the bytes of the level above, and each decoded byte costs at most 6 (visited, appended
/// to three concatenations, and for an object key also looked up and copied once as a field
/// name), plus 1 for a leniently unescaped copy when a string is not decoded completely
/// (broken JSON is partly decoded and also unescaped, at every level); so no fixture can
/// need more than 7 × (1 + [`MAX_NESTED_JSON`]) per byte.
pub(crate) const SCAN_WORK_PER_BYTE: usize = 7 * (1 + MAX_NESTED_JSON as usize);
/// Scan work allowed on top of [`SCAN_WORK_PER_BYTE`] (D50 b).
pub(crate) const SCAN_WORK_BASE: usize = 64 * 1024;

/// Whether `text` may hold `secret` (the live client's key, D50 d): literally, in any
/// string the recorder's scan decodes or concatenates, or (conservatively) when the scan
/// cannot see all of `text` (not valid JSON but containing a backslash, too deep, or over
/// the scan bound).
pub(crate) fn may_contain(text: &str, secret: &str) -> bool {
    may_contain_within(text, secret, scan_limit(text.len()))
}

/// [`may_contain`] with the scan bound `limit`.
fn may_contain_within(text: &str, secret: &str, limit: usize) -> bool {
    let mut scan = Scan::new(limit);
    let failed = scan.text(text).is_err();
    (failed && (scan.incomplete || text.contains('\\')))
        || scan.texts().chain([text]).any(|s| s.contains(secret))
}

/// The scan work bound for a fixture of `len` bytes (D50 b).
pub(crate) fn scan_limit(len: usize) -> usize {
    len.saturating_mul(SCAN_WORK_PER_BYTE)
        .saturating_add(SCAN_WORK_BASE)
}

/// `s` with its valid JSON string escapes decoded (`\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`,
/// `\t`, `\uXXXX` incl. surrogate pairs); anything else is kept as it is (D50 b).
fn unescape(s: &str) -> String {
    // The `\uXXXX` escape at the start of `s`, as a number.
    let hex = |s: &str| {
        let h = s.strip_prefix("\\u")?.get(..4)?;
        let ok = h.bytes().all(|b| b.is_ascii_hexdigit());
        ok.then(|| u32::from_str_radix(h, 16).ok())?
    };
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('\\') {
        out.push_str(rest.get(..i).unwrap_or_default());
        rest = rest.get(i..).unwrap_or_default();
        let (c, used) = match (rest.as_bytes().get(1), hex(rest)) {
            (Some(b'"'), _) => (Some('"'), 2),
            (Some(b'\\'), _) => (Some('\\'), 2),
            (Some(b'/'), _) => (Some('/'), 2),
            (Some(b'b'), _) => (Some('\u{8}'), 2),
            (Some(b'f'), _) => (Some('\u{c}'), 2),
            (Some(b'n'), _) => (Some('\n'), 2),
            (Some(b'r'), _) => (Some('\r'), 2),
            (Some(b't'), _) => (Some('\t'), 2),
            (_, Some(hi @ 0xD800..0xDC00)) => match rest.get(6..).and_then(hex) {
                Some(lo @ 0xDC00..0xE000) => {
                    let c = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                    (char::from_u32(c), 12)
                }
                _ => (None, 1),
            },
            (_, Some(u)) => (char::from_u32(u), 6),
            _ => (None, 1),
        };
        out.push(c.unwrap_or('\\'));
        rest = rest
            .get(if c.is_some() { used } else { 1 }..)
            .unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// Why the scan stopped before seeing everything.
const INCOMPLETE: &str = "scan incomplete (work or depth bound)";

/// Collects every decoded string of some JSON texts, and the concatenations the secret check
/// runs on, in bounded work (M2-triage M6, M7; D50 b).
#[derive(Debug)]
pub(crate) struct Scan {
    /// Every decoded string, in document order.
    all: String,
    /// Field name → index into `by_field`; each name is looked up once per object member.
    fields: HashMap<String, usize>,
    /// Per field, its decoded strings in order (index 0: keys and top-level strings),
    /// including the strings decoded from inside them.
    by_field: Vec<String>,
    /// Per field and nesting level, only the strings found at that level, so strings decoded
    /// from inside one value never split the next value of the field (D50 b).
    by_level: HashMap<(usize, u8), String>,
    /// Leniently unescaped copies of strings with a backslash that were not decoded.
    unescaped: String,
    bodies: Vec<String>,
    /// Bytes visited, appended, and field names looked up or copied.
    work: usize,
    limit: usize,
    /// Set when the scan stopped early: a string would have taken `work` past `limit`
    /// (it is not taken), or JSON nested deeper than [`MAX_JSON_DEPTH`].
    pub(crate) incomplete: bool,
}

impl Scan {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            all: String::new(),
            fields: HashMap::from([(String::new(), 0)]),
            by_field: vec![String::new()],
            by_level: HashMap::new(),
            unescaped: String::new(),
            bodies: Vec::new(),
            work: 0,
            limit,
            incomplete: false,
        }
    }

    /// Scan the JSON `text`, top-level strings under field 0.
    pub(crate) fn text(&mut self, text: &str) -> Result<(), serde_json::Error> {
        self.json(text, 0, 0)
    }

    fn json(&mut self, text: &str, field: usize, depth: u8) -> Result<(), serde_json::Error> {
        let mut de = serde_json::Deserializer::from_str(text);
        Strings {
            scan: self,
            field,
            depth,
            nest: 0,
        }
        .deserialize(&mut de)?;
        de.end()
    }

    fn charge(&mut self, n: usize) -> Result<(), &'static str> {
        match self.work.checked_add(n) {
            Some(w) if w <= self.limit => {
                self.work = w;
                Ok(())
            }
            _ => {
                self.incomplete = true;
                Err(INCOMPLETE)
            }
        }
    }

    /// The index of field `name` (one lookup, and one copy the first time).
    fn field(&mut self, name: &str) -> Result<usize, &'static str> {
        self.charge(name.len())?;
        if let Some(&i) = self.fields.get(name) {
            return Ok(i);
        }
        self.charge(name.len())?;
        let i = self.by_field.len();
        self.fields.insert(name.to_owned(), i);
        self.by_field.push(String::new());
        Ok(i)
    }

    /// Take the decoded string `s` found under `field`; scan it as JSON too, if it is.
    fn string(&mut self, s: &str, field: usize, depth: u8) -> Result<(), &'static str> {
        self.charge(s.len().saturating_mul(4))?;
        self.all.push_str(s);
        if let Some(v) = self.by_field.get_mut(field) {
            v.push_str(s);
        }
        self.by_level.entry((field, depth)).or_default().push_str(s);
        // Not JSON (or partly): what was visited stays, which only adds to the check. A scan
        // stopped by a bound is not "not JSON": it stops the whole scan.
        let decoded = depth < MAX_NESTED_JSON && self.json(s, field, depth + 1).is_ok();
        if self.incomplete {
            return Err(INCOMPLETE);
        }
        // Escaped text that is not decoded further (prose, broken JSON): also check a
        // leniently unescaped copy. It only adds a view, so code and LaTeX are not refused.
        if !decoded && s.contains('\\') {
            self.charge(s.len())?;
            self.unescaped.push_str(&unescape(s));
        }
        Ok(())
    }

    /// Every text the secret check runs on.
    pub(crate) fn texts(&self) -> impl Iterator<Item = &str> {
        [self.all.as_str(), self.unescaped.as_str()]
            .into_iter()
            .chain(self.bodies.iter().map(String::as_str))
            .chain(
                self.by_field
                    .iter()
                    .chain(self.by_level.values())
                    .map(String::as_str),
            )
    }
}

/// Visits every string of one JSON value: every member of every object (a repeated name
/// included, unlike a `Value`), object keys under field 0, array items under the array's
/// field. `nest` counts the arrays and objects around it.
pub(crate) struct Strings<'a> {
    scan: &'a mut Scan,
    field: usize,
    depth: u8,
    nest: usize,
}

impl<'a> Strings<'a> {
    pub(crate) fn new(scan: &'a mut Scan) -> Self {
        Self {
            scan,
            field: 0,
            depth: 0,
            nest: 0,
        }
    }

    /// The nesting of this array's or object's members, or an error past [`MAX_JSON_DEPTH`].
    fn enter<E: de::Error>(&mut self) -> Result<usize, E> {
        if self.nest >= MAX_JSON_DEPTH {
            self.scan.incomplete = true;
            return Err(E::custom(INCOMPLETE));
        }
        Ok(self.nest + 1)
    }
}

impl<'de> DeserializeSeed<'de> for Strings<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Strings<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E: de::Error>(self, s: &str) -> Result<(), E> {
        self.scan
            .string(s, self.field, self.depth)
            .map_err(E::custom)
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        let nest = self.enter()?;
        let (field, depth) = (self.field, self.depth);
        while seq
            .next_element_seed(Strings {
                scan: &mut *self.scan,
                field,
                depth,
                nest,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        let nest = self.enter()?;
        while let Some(key) = map.next_key::<String>()? {
            self.scan
                .string(&key, 0, self.depth)
                .map_err(de::Error::custom)?;
            let field = self.scan.field(&key).map_err(de::Error::custom)?;
            map.next_value_seed(Strings {
                scan: &mut *self.scan,
                field,
                depth: self.depth,
                nest,
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
