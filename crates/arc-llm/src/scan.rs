//! The bounded JSON string scan behind the recorder's secret check and the live client's
//! kept-body redaction (D50 b, d): every decoded string, the concatenations the check runs
//! on, the text readers rebuild from a response body, and a leniently unescaped view, in
//! work and depth bounded by the fixture size.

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
/// (broken JSON is partly decoded and also unescaped, at every level): 7 per level.
/// The rebuilt text of a body (a top-level level-0 view) holds at most the bytes of its
/// block members, which are values, not keys: such a byte costs 4 as a string, 1 to copy
/// into the rebuilt text and 1 to unescape each (the string and the rebuilt text), so level 0
/// stays at 7, plus 1 per byte for locating where a cut-off body stops (once per body).
/// The rebuilt text is then decoded as JSON like any string, so levels 1 to
/// [`MAX_NESTED_JSON`] may be decoded twice (14 per byte); so no fixture can need more
/// than 8 + 14 × [`MAX_NESTED_JSON`] = 64 per byte.
pub(crate) const SCAN_WORK_PER_BYTE: usize = 8 + 14 * MAX_NESTED_JSON as usize;
/// Scan work allowed on top of [`SCAN_WORK_PER_BYTE`] (D50 b).
pub(crate) const SCAN_WORK_BASE: usize = 64 * 1024;

/// Whether `text` may hold `secret` (the live client's key, D50 d): literally, in any
/// string the recorder's scan decodes or concatenates (the text readers rebuild from the
/// body included, even from a body cut off mid-string), or (conservatively) when the scan
/// cannot see all of `text` (not valid JSON but containing a backslash, too deep, or over
/// the scan bound).
pub(crate) fn may_contain(text: &str, secret: &str) -> bool {
    may_contain_within(text, secret, scan_limit(text.len()))
}

/// [`may_contain`] with the scan bound `limit`.
fn may_contain_within(text: &str, secret: &str, limit: usize) -> bool {
    let mut scan = Scan::new(limit);
    let failed = scan.body(text).is_err();
    (failed && (scan.incomplete || text.contains('\\')))
        || scan.texts().chain([text]).any(|s| s.contains(secret))
}

/// Whether caller prose `text` (a build's query, transcript or golden label) may hold what
/// `found` finds (D67 b, amended by M5/08g): `found` on the text as it stands, on its leniently
/// unescaped form ([`unescape`], so a key written with a JSON escape in prose is decoded), and on
/// every string the response-body scan decodes, concatenates or rebuilds (a JSON-shaped or
/// cut-off body included, as [`may_contain`]); and `true` when that scan stops at its work or
/// depth bound. Unlike [`may_contain`], a text is not refused merely because it is not JSON and
/// holds a backslash: prose such as LaTeX (`\frac{1}{2}`) is read, not refused. A text that
/// starts like a JSON object with a member (`{` then `"`, whitespace allowed around the `{`, as
/// a response body does) but does not parse and holds a backslash keeps [`may_contain`]'s
/// verdict: the scan's reconstruction of a cut-off member cannot follow an escaped quote inside
/// it (08g Codex r1a 3), so such a text is refused. Brace-led LaTeX (`{\frac{1}{2}}`,
/// `{\bf Step 1} …`) has no `"` after its `{` and is read as prose (08g review S-m1/R-m1).
/// The unescaped form, when it differs, gets the same whole verdict (the body scan included),
/// so a response body copied out of a JSON string with its quotes still escaped (`{\"id\":…`)
/// is scanned as the body it decodes to (08g r5 Codex 1). The cut-off-body verdict applies to
/// the unescaped form only when `text` itself does not parse as JSON: a valid JSON text holding
/// LaTeX (`{"work":"\\sqrt{2}"}`) decodes to a text that no longer parses, and is read, not
/// refused (08g Codex round 2, C2-2); its decoded form is still scanned with `found`.
pub(crate) fn prose_may_contain(text: &str, found: &dyn Fn(&str) -> bool) -> bool {
    let (verdict, parsed) = prose_verdict(text, found, true);
    if verdict {
        return true;
    }
    let decoded = unescape(text);
    decoded != text && prose_verdict(&decoded, found, !parsed).0
}

/// [`prose_may_contain`] on `text` as it stands: `found` on it and on every string the
/// bounded response-body scan finds, or the scan stopped at its bound, or (when `cut_check`)
/// a cut-off body: `text` itself, or any string the scan decodes from it (a cut-off body held
/// in a string of a valid JSON text, 08g r6 Codex 1). Also returns whether `text` parsed (the
/// scan did not fail).
fn prose_verdict(text: &str, found: &dyn Fn(&str) -> bool, cut_check: bool) -> (bool, bool) {
    let mut scan = Scan::new(scan_limit(text.len()));
    let failed = scan.body(text).is_err();
    let cut_body = cut_check && cut_shaped(text);
    let cut_view = cut_check
        && scan
            .texts()
            .any(|s| cut_shaped(s) && serde_json::from_str::<de::IgnoredAny>(s).is_err());
    let verdict = (failed && (scan.incomplete || cut_body))
        || cut_view
        || found(text)
        || scan.texts().any(found);
    (verdict, !failed)
}

/// Whether `s` starts like a response body with a member (`{` then `"`, whitespace allowed
/// around the `{`) and holds a backslash: if it does not parse, the scan's reconstruction of
/// a cut-off member may have stopped at an escaped quote (08g Codex r1a 3).
fn cut_shaped(s: &str) -> bool {
    s.trim_start()
        .strip_prefix('{')
        .is_some_and(|rest| rest.trim_start().starts_with('"'))
        && s.contains('\\')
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
    /// What readers rebuild from each body, `[text, thinking]`, joined across bodies (D50 b).
    rebuilt: [String; 2],
    /// The open block: `rebuilt` lengths at its start, and which views its `type` names.
    block: Option<([usize; 2], [bool; 2])>,
    /// The view whose string member is being read (a string the input ends inside counts).
    member: Option<usize>,
    /// The views of each body's rebuilt texts (nested JSON, unescaped), joined across bodies
    /// but apart from the views above, so their strings never sit between halves those join.
    of_rebuilt: Option<Box<Scan>>,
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
            rebuilt: Default::default(),
            block: None,
            member: None,
            of_rebuilt: None,
            work: 0,
            limit,
            incomplete: false,
        }
    }

    /// Scan the response body `text`, top-level strings under field 0, and the text its
    /// readers rebuild (D50 b): the `text` members of the `content` blocks of type `text`
    /// in order, as `MessagesResponse::text()` joins them, and the same for `thinking`, from
    /// every block that can be read, including a string the readable input ends inside.
    /// Repeated members follow the reader: in a block, only the last `type`, `text` and
    /// `thinking` member counts (a non-string one contributes nothing).
    pub(crate) fn body(&mut self, text: &str) -> Result<(), serde_json::Error> {
        let starts = self.rebuilt.each_ref().map(String::len);
        let result = self.parse(text, 0, 0, Role::Body);
        let member = self.member.take();
        if let (Err(e), Some(view), false) = (&result, member, self.incomplete) {
            self.cut_member(text, e, view).map_err(de::Error::custom)?;
        }
        self.end_block();
        for (rebuilt, start) in self.rebuilt.iter().zip(starts) {
            let s = rebuilt.get(start..).unwrap_or_default();
            if s.is_empty() {
                continue;
            }
            // The views of any decoded string, in buffers of their own, on the same budget.
            let own = self
                .of_rebuilt
                .get_or_insert_with(|| Box::new(Scan::new(0)));
            (own.work, own.limit) = (0, self.limit.saturating_sub(self.work));
            let views = own.views(s, 0, 0);
            self.work = self.work.saturating_add(own.work);
            self.incomplete |= own.incomplete;
            views.map_err(de::Error::custom)?;
        }
        result
    }

    /// The prefix of the `view` member string that the input `text` ends inside (it fails
    /// with `e` there): from the last quote, if a `:` precedes it, up to where it fails. An
    /// escaped quote may cut it short, but a body that is not valid JSON and holds a
    /// backslash is refused anyway (D50 b, d).
    fn cut_member(
        &mut self,
        text: &str,
        e: &serde_json::Error,
        view: usize,
    ) -> Result<(), &'static str> {
        let lines = text.split_inclusive('\n').take(e.line().saturating_sub(1));
        let start: usize = lines.map(str::len).sum();
        self.charge(start)?;
        let mut end = start.saturating_add(e.column()).min(text.len());
        while !text.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        let head = text.get(..end).unwrap_or_default();
        let Some(quote) = head.rfind('"') else {
            return Ok(());
        };
        let (before, tail) = (head.get(..quote), head.get(quote + 1..));
        let (before, tail) = (before.unwrap_or_default(), tail.unwrap_or_default());
        let trimmed = before.trim_end();
        self.charge(before.len().saturating_sub(trimmed.len()))?;
        if trimmed.ends_with(':') {
            self.charge(tail.len().saturating_mul(2))?;
            self.set_member(view, &unescape(tail));
        }
        Ok(())
    }

    /// Make `s` the open block's `view` member (the last one wins, as in the reader).
    fn set_member(&mut self, view: usize, s: &str) {
        if let (Some(r), Some((marks, _))) = (self.rebuilt.get_mut(view), &self.block) {
            r.truncate(marks.get(view).copied().unwrap_or_default());
            r.push_str(s);
        }
    }

    /// Close the open content block: drop what it added to a view its `type` did not name.
    fn end_block(&mut self) {
        if let Some((marks, typed)) = self.block.take() {
            for ((r, mark), typed) in self.rebuilt.iter_mut().zip(marks).zip(typed) {
                if !typed {
                    r.truncate(mark);
                }
            }
        }
    }

    /// Take `s`, the string at `role` in a body, into the rebuilt text.
    fn rebuild(&mut self, role: Role, s: &str) -> Result<(), &'static str> {
        match (role, &mut self.block) {
            (Role::Type, Some((_, typed))) => {
                for (typed, name) in typed.iter_mut().zip(VIEWS) {
                    *typed = s == name;
                }
            }
            (Role::Member(view), _) => {
                self.charge(s.len())?;
                self.set_member(view, s);
            }
            _ => {}
        }
        Ok(())
    }

    fn parse(
        &mut self,
        text: &str,
        field: usize,
        depth: u8,
        role: Role,
    ) -> Result<(), serde_json::Error> {
        let mut de = serde_json::Deserializer::from_str(text);
        Strings {
            scan: self,
            field,
            depth,
            nest: 0,
            role,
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
        self.views(s, field, depth)
    }

    /// Scan `s` as JSON too, if it is, else check its unescaped copy if it has escapes.
    fn views(&mut self, s: &str, field: usize, depth: u8) -> Result<(), &'static str> {
        // Not JSON (or partly): what was visited stays, which only adds to the check. A scan
        // stopped by a bound is not "not JSON": it stops the whole scan.
        let decoded =
            depth < MAX_NESTED_JSON && self.parse(s, field, depth + 1, Role::Other).is_ok();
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
        let rebuilt = self.of_rebuilt.iter().flat_map(|s| s.own_texts());
        self.own_texts().chain(rebuilt)
    }

    /// The texts of this scan's own buffers (the one list of them).
    fn own_texts(&self) -> impl Iterator<Item = &str> {
        let fields = self.by_field.iter().chain(self.by_level.values());
        [&self.all, &self.unescaped]
            .into_iter()
            .chain(&self.rebuilt)
            .chain(fields)
            .map(String::as_str)
    }
}

/// The block types whose members readers join, in view order (D50 b, D20).
const VIEWS: [&str; 2] = ["text", "thinking"];

/// Where a value sits in a response body, for the rebuilt text (D50 b): the body, a
/// top-level `content` member, an element of it (a block), a block's `type` member, a
/// block's `text` (0) or `thinking` (1) member, or anywhere else.
#[derive(Clone, Copy)]
enum Role {
    Body,
    Content,
    Block,
    Type,
    Member(usize),
    Other,
}

/// Visits every string of one JSON value: every member of every object (a repeated name
/// included, unlike a `Value`), object keys under field 0, array items under the array's
/// field. `nest` counts the arrays and objects around it.
pub(crate) struct Strings<'a> {
    scan: &'a mut Scan,
    field: usize,
    depth: u8,
    nest: usize,
    role: Role,
}

impl<'a> Strings<'a> {
    pub(crate) fn new(scan: &'a mut Scan) -> Self {
        Self {
            scan,
            field: 0,
            depth: 0,
            nest: 0,
            role: Role::Other,
        }
    }

    /// The nesting of this array's or object's members, or an error past [`MAX_JSON_DEPTH`].
    fn enter<E: de::Error>(&mut self) -> Result<usize, E> {
        if let Role::Member(_) = self.role {
            self.scan.member = None; // not a string: contributes nothing
        }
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
            .and_then(|()| self.scan.rebuild(self.role, s))
            .map_err(E::custom)
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<(), A::Error> {
        let nest = self.enter()?;
        let (field, depth) = (self.field, self.depth);
        let role = match self.role {
            Role::Content => Role::Block,
            _ => Role::Other,
        };
        while seq
            .next_element_seed(Strings {
                scan: &mut *self.scan,
                field,
                depth,
                nest,
                role,
            })?
            .is_some()
        {}
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<(), A::Error> {
        let nest = self.enter()?;
        if let Role::Block = self.role {
            let marks = self.scan.rebuilt.each_ref().map(String::len);
            self.scan.block = Some((marks, [false; 2]));
        }
        while let Some(key) = map.next_key::<String>()? {
            self.scan
                .string(&key, 0, self.depth)
                .map_err(de::Error::custom)?;
            let field = self.scan.field(&key).map_err(de::Error::custom)?;
            let role = match (self.role, key.as_str()) {
                (Role::Body, "content") => Role::Content,
                (Role::Block, "type") => Role::Type,
                (Role::Block, name) => match VIEWS.iter().position(|v| *v == name) {
                    Some(view) => Role::Member(view),
                    None => Role::Other,
                },
                _ => Role::Other,
            };
            // The last member decides, whatever its value (a non-string one: nothing).
            if let Role::Member(view) = role {
                self.scan.set_member(view, "");
                self.scan.member = Some(view);
            }
            if let (Role::Type, Some((_, typed))) = (role, &mut self.scan.block) {
                *typed = [false; 2];
            }
            map.next_value_seed(Strings {
                scan: &mut *self.scan,
                field,
                depth: self.depth,
                nest,
                role,
            })?;
            self.scan.member = None;
        }
        if let Role::Block = self.role {
            self.scan.end_block();
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
