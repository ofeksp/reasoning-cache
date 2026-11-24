//! JSON schemas for structured outputs (`output_config.format`, D61 a and b; slice M5/03).
//!
//! [`SchemaValue`] is a JSON value whose object members keep the order they were built or
//! parsed in: the workspace's `serde_json` sorts map keys (D6), and the order of a schema's
//! properties steers what the model writes first (D61 a). [`JsonSchema`] is a
//! [`SchemaValue`] that passed the offline check of the API's supported subset (D61 b); it is
//! the only schema a request can carry ([`crate::wire::OutputFormat`]).
//!
//! Supported subset (platform.claude.com `build-with-claude/structured-outputs`, read
//! 2026-11-24): `type` (object, array, string, integer, number, boolean, null, or an array of
//! scalar types), `properties`, `required`, `additionalProperties: false`, `items`,
//! `minItems` 0 or 1, `anyOf`, `enum`, `const`, `description`, `$ref` to the root's own
//! `$defs`. Everything else (`oneOf`, `not`, `allOf`, numeric and string bounds, other array
//! constraints, external references, recursion) is refused here, before any request exists.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::Number;

use crate::pricing::json_len;

/// Largest serialised schema accepted, in bytes (D61 b). The largest schema the builder sends
/// (Phase 2 at depth 8) is far below it.
pub const MAX_SCHEMA_BYTES: u64 = 16 * 1024;
/// Most schema nodes with a union type (`anyOf` or a type array) per request (API limit).
pub const MAX_UNION_PROPERTIES: usize = 16;
/// Deepest nesting of a [`SchemaValue`] the check walks (keeps the walk's recursion bounded).
pub const MAX_SCHEMA_DEPTH: usize = 64;

/// Prefix of the only `$ref` form accepted: a member of the root's own `$defs`.
const DEFS_PREFIX: &str = "#/$defs/";
/// Values of `type` the subset allows.
const TYPES: [&str; 7] = [
    "object", "array", "string", "integer", "number", "boolean", "null",
];
/// Scalar types: the only ones a type array may name.
const SCALAR_TYPES: [&str; 5] = ["string", "integer", "number", "boolean", "null"];

/// A JSON value whose object members keep their order (D61 a). Serialises members in that
/// order; [`SchemaValue::parse`] keeps the text's order and refuses a repeated member name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchemaValue {
    /// `null`
    Null,
    /// `true` / `false`
    Bool(bool),
    /// A number, as `serde_json` reads it.
    Number(Number),
    /// A string.
    String(String),
    /// An array.
    Array(Vec<SchemaValue>),
    /// An object, members in order.
    Object(Vec<(String, SchemaValue)>),
}

impl SchemaValue {
    /// Parse JSON text, keeping member order. A repeated member name in any object is an
    /// error (it would be ambiguous which one the API reads).
    /// Text over [`MAX_SCHEMA_BYTES`] is refused before it is parsed.
    pub fn parse(text: &str) -> Result<Self, SchemaError> {
        let bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);
        if bytes > MAX_SCHEMA_BYTES {
            return Err(SchemaError::TooLarge {
                bytes,
                limit: MAX_SCHEMA_BYTES,
            });
        }
        serde_json::from_str(text).map_err(|e| SchemaError::Parse {
            reason: e.to_string(),
        })
    }

    /// The member `key` of an object; `None` for a non-object or a missing member.
    pub fn get(&self, key: &str) -> Option<&SchemaValue> {
        match self {
            SchemaValue::Object(members) => members.iter().find(|(k, _)| k == key).map(|m| &m.1),
            _ => None,
        }
    }

    /// `{"type": <name>}`.
    fn typed(name: &str) -> Self {
        SchemaValue::Object(vec![("type".into(), SchemaValue::String(name.into()))])
    }

    /// `{"type":"string"}`.
    pub fn string() -> Self {
        Self::typed("string")
    }

    /// `{"type":"number"}`.
    pub fn number() -> Self {
        Self::typed("number")
    }

    /// `{"type":"integer"}`.
    pub fn integer() -> Self {
        Self::typed("integer")
    }

    /// `{"type":"boolean"}`.
    pub fn boolean() -> Self {
        Self::typed("boolean")
    }

    /// `{"type":"null"}`.
    pub fn null() -> Self {
        Self::typed("null")
    }

    /// `{"type":"array","items":<items>}`.
    pub fn array(items: SchemaValue) -> Self {
        SchemaValue::Object(vec![
            ("type".into(), SchemaValue::String("array".into())),
            ("items".into(), items),
        ])
    }

    /// `{"type":"object","properties":{..},"required":[..],"additionalProperties":false}`:
    /// every property required, `properties` and `required` in the given order (D61 a, e).
    pub fn object<K: Into<String>>(properties: impl IntoIterator<Item = (K, SchemaValue)>) -> Self {
        let properties: Vec<(String, SchemaValue)> =
            properties.into_iter().map(|(k, v)| (k.into(), v)).collect();
        let required = properties
            .iter()
            .map(|(k, _)| SchemaValue::String(k.clone()))
            .collect();
        SchemaValue::Object(vec![
            ("type".into(), SchemaValue::String("object".into())),
            ("properties".into(), SchemaValue::Object(properties)),
            ("required".into(), SchemaValue::Array(required)),
            ("additionalProperties".into(), SchemaValue::Bool(false)),
        ])
    }

    /// `{"anyOf":[..]}`.
    pub fn any_of(variants: impl IntoIterator<Item = SchemaValue>) -> Self {
        SchemaValue::Object(vec![(
            "anyOf".into(),
            SchemaValue::Array(variants.into_iter().collect()),
        )])
    }

    /// `{"$ref":"#/$defs/<name>"}`.
    pub fn reference(name: &str) -> Self {
        SchemaValue::Object(vec![(
            "$ref".into(),
            SchemaValue::String(format!("{DEFS_PREFIX}{name}")),
        )])
    }

    /// This object with a `$defs` member appended (in the given order). A non-object is
    /// returned unchanged (the check then refuses it as a root).
    #[must_use]
    pub fn with_defs<K: Into<String>>(
        self,
        defs: impl IntoIterator<Item = (K, SchemaValue)>,
    ) -> Self {
        match self {
            SchemaValue::Object(mut members) => {
                let defs = defs.into_iter().map(|(k, v)| (k.into(), v)).collect();
                members.push(("$defs".into(), SchemaValue::Object(defs)));
                SchemaValue::Object(members)
            }
            other => other,
        }
    }

    /// Checks every value of the tree, iteratively (no recursion, so a tree of any depth is
    /// refused without overflowing the stack): no nesting deeper than [`MAX_SCHEMA_DEPTH`]
    /// (arrays and objects alike, `enum`/`const` contents included), no member name repeated
    /// in any object (a repeat would be ambiguous on the wire and collapse in the replay
    /// key), and every number an integer that `serde_json` holds exactly (a non-integer or an
    /// integer outside `i64`/`u64` is an `f64`, which may not be the number written).
    fn scan(&self) -> Result<(), SchemaError> {
        let mut stack = vec![(self, 1usize)];
        while let Some((v, depth)) = stack.pop() {
            if depth > MAX_SCHEMA_DEPTH {
                return Err(SchemaError::TooDeep {
                    limit: MAX_SCHEMA_DEPTH,
                });
            }
            match v {
                SchemaValue::Array(items) => stack.extend(items.iter().map(|i| (i, depth + 1))),
                SchemaValue::Object(members) => {
                    let mut names = BTreeSet::new();
                    for (name, member) in members {
                        if !names.insert(name.as_str()) {
                            return Err(SchemaError::DuplicateName { name: name.clone() });
                        }
                        stack.push((member, depth + 1));
                    }
                }
                SchemaValue::Number(n) if n.is_f64() => {
                    return Err(SchemaError::InexactNumber {
                        value: n.to_string(),
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl Serialize for SchemaValue {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            SchemaValue::Null => s.serialize_unit(),
            SchemaValue::Bool(b) => s.serialize_bool(*b),
            SchemaValue::Number(n) => n.serialize(s),
            SchemaValue::String(t) => s.serialize_str(t),
            SchemaValue::Array(items) => {
                let mut seq = s.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            SchemaValue::Object(members) => {
                let mut map = s.serialize_map(Some(members.len()))?;
                for (k, v) in members {
                    map.serialize_entry(k, v)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for SchemaValue {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(OrderedVisitor)
    }
}

/// Builds a [`SchemaValue`] keeping member order, refusing repeated member names.
struct OrderedVisitor;

impl<'de> Visitor<'de> for OrderedVisitor {
    type Value = SchemaValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E: de::Error>(self) -> Result<SchemaValue, E> {
        Ok(SchemaValue::Null)
    }
    fn visit_bool<E: de::Error>(self, v: bool) -> Result<SchemaValue, E> {
        Ok(SchemaValue::Bool(v))
    }
    fn visit_i64<E: de::Error>(self, v: i64) -> Result<SchemaValue, E> {
        Ok(SchemaValue::Number(v.into()))
    }
    fn visit_u64<E: de::Error>(self, v: u64) -> Result<SchemaValue, E> {
        Ok(SchemaValue::Number(v.into()))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<SchemaValue, E> {
        Number::from_f64(v)
            .map(SchemaValue::Number)
            .ok_or_else(|| E::custom("non-finite number"))
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<SchemaValue, E> {
        Ok(SchemaValue::String(v.to_owned()))
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<SchemaValue, E> {
        Ok(SchemaValue::String(v))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<SchemaValue, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(SchemaValue::Array(items))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SchemaValue, A::Error> {
        let mut members: Vec<(String, SchemaValue)> = Vec::new();
        let mut seen = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!("repeated member {key:?}")));
            }
            let value = map.next_value()?;
            members.push((key, value));
        }
        Ok(SchemaValue::Object(members))
    }
}

/// Why a schema cannot be sent (D61 b). Paths are JSON pointers into the schema (our own
/// text, never model output).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    /// The schema text is not JSON, or repeats a member name.
    #[error("schema is not valid JSON: {reason}")]
    Parse {
        /// The parser's message.
        reason: String,
    },
    /// The schema nests deeper than [`MAX_SCHEMA_DEPTH`].
    #[error("schema nests deeper than {limit} levels")]
    TooDeep {
        /// [`MAX_SCHEMA_DEPTH`].
        limit: usize,
    },
    /// The serialised schema is over [`MAX_SCHEMA_BYTES`].
    #[error("schema is {bytes} bytes, over the {limit}-byte cap")]
    TooLarge {
        /// Size of the serialised schema, or of the text given to [`SchemaValue::parse`].
        bytes: u64,
        /// [`MAX_SCHEMA_BYTES`].
        limit: u64,
    },
    /// The root is not an object schema (the reply must be one JSON object, D61 f).
    #[error("schema root must be {{\"type\":\"object\",..}}")]
    RootNotObject,
    /// A schema position holds something other than a schema object.
    #[error("{path}: not a schema object")]
    NotASchema {
        /// Where.
        path: String,
    },
    /// A keyword outside the supported subset (e.g. `oneOf`, `not`, `minimum`, `maxItems`).
    #[error("{path}: unsupported keyword {keyword:?}")]
    UnsupportedKeyword {
        /// Where.
        path: String,
        /// The keyword.
        keyword: String,
    },
    /// An object schema without `additionalProperties: false`.
    #[error("{path}: object schema needs \"additionalProperties\": false")]
    AdditionalProperties {
        /// Where.
        path: String,
    },
    /// A property missing from `required` (optional properties are not used, D61 b).
    #[error("{path}: property {property:?} is not in \"required\"")]
    NotRequired {
        /// Where.
        path: String,
        /// The property.
        property: String,
    },
    /// `required` is not exactly the property names in property order (the order is what
    /// makes the replay key order-sensitive, D61 h).
    #[error("{path}: \"required\" must list exactly the properties, in property order")]
    RequiredMismatch {
        /// Where.
        path: String,
    },
    /// `minItems` other than 0 or 1.
    #[error("{path}: \"minItems\" must be 0 or 1")]
    MinItems {
        /// Where.
        path: String,
    },
    /// `anyOf` next to `type` or `properties` in one schema object.
    #[error("{path}: \"anyOf\" cannot sit next to \"type\" or \"properties\"")]
    UnionNextToType {
        /// Where.
        path: String,
    },
    /// More union-typed schema nodes than [`MAX_UNION_PROPERTIES`].
    #[error("{count} union-typed properties, over the limit of {limit}")]
    TooManyUnions {
        /// How many.
        count: usize,
        /// [`MAX_UNION_PROPERTIES`].
        limit: usize,
    },
    /// A `$ref` that is not `#/$defs/<name>` of a member of the root's `$defs`.
    #[error("{path}: reference {reference:?} is not to this schema's own $defs")]
    ExternalRef {
        /// Where.
        path: String,
        /// The reference.
        reference: String,
    },
    /// A definition reaches itself through `$ref` (recursive schemas are refused).
    #[error("recursive schema: definition {def:?} references itself")]
    Recursive {
        /// A definition on the cycle.
        def: String,
    },
    /// A member name repeated in one object (properties, `$defs` and keywords included).
    #[error("member name {name:?} is repeated in one object")]
    DuplicateName {
        /// The repeated name.
        name: String,
    },
    /// A number that is not an integer `serde_json` holds exactly (`i64` or `u64`): a
    /// fraction, or an integer that overflowed to `f64`, may not be the number written.
    #[error("number {value} is not an exact 64-bit integer")]
    InexactNumber {
        /// The number as it would be sent.
        value: String,
    },
    /// A `$defs` name outside `[A-Za-z0-9_-]{1,64}` (so a `$ref` needs no pointer escaping).
    #[error("definition name {name:?} must match [A-Za-z0-9_-]{{1,64}}")]
    DefName {
        /// The name.
        name: String,
    },
    /// A supported keyword with a malformed value or in the wrong place.
    #[error("{path}: {reason}")]
    Invalid {
        /// Where.
        path: String,
        /// What is wrong.
        reason: String,
    },
}

/// A schema that passed the offline subset check (D61 b): the only kind a request carries.
/// Serialises as its [`SchemaValue`], member order kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonSchema(SchemaValue);

impl JsonSchema {
    /// Check `value` against the supported subset and limits (D61 b): depth, serialised size
    /// (at most [`MAX_SCHEMA_BYTES`]), an object root, only supported keywords, every object
    /// with `additionalProperties: false` and `required` listing every property in property
    /// order, `minItems` 0 or 1, no `anyOf` next to `type`/`properties`, at most
    /// [`MAX_UNION_PROPERTIES`] unions, `$defs` names in `[A-Za-z0-9_-]{1,64}` and `$ref`
    /// exactly `#/$defs/<such a name>` of the root's own `$defs`, no recursion; and, over the
    /// whole tree, no repeated member name and only exact integers as numbers.
    pub fn new(value: SchemaValue) -> Result<Self, SchemaError> {
        Self::check(&value)?;
        Ok(Self(value))
    }

    /// [`Self::new`] on a borrowed tree: the check runs before the tree is cloned.
    pub fn checked(value: &SchemaValue) -> Result<Self, SchemaError> {
        Self::check(value)?;
        Ok(Self(value.clone()))
    }

    /// [`SchemaValue::parse`] then [`Self::new`].
    pub fn parse(text: &str) -> Result<Self, SchemaError> {
        Self::new(SchemaValue::parse(text)?)
    }

    /// The check of [`Self::new`], on a borrowed tree.
    fn check(value: &SchemaValue) -> Result<(), SchemaError> {
        value.scan()?;
        let bytes = json_len(value).map_err(|e| SchemaError::Invalid {
            path: "#".to_owned(),
            reason: format!("cannot serialise the schema: {e}"),
        })?;
        if bytes > MAX_SCHEMA_BYTES {
            return Err(SchemaError::TooLarge {
                bytes,
                limit: MAX_SCHEMA_BYTES,
            });
        }
        if value.get("type") != Some(&SchemaValue::String("object".into())) {
            return Err(SchemaError::RootNotObject);
        }
        let mut walk = Walk::default();
        walk.node(value, "#", true)?;
        if walk.unions > MAX_UNION_PROPERTIES {
            return Err(SchemaError::TooManyUnions {
                count: walk.unions,
                limit: MAX_UNION_PROPERTIES,
            });
        }
        walk.resolve()
    }

    /// The checked schema.
    pub fn as_value(&self) -> &SchemaValue {
        &self.0
    }
}

impl Serialize for JsonSchema {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

/// State of one check: unions counted, definitions seen, references found (with the
/// definition they sit in, for the recursion check).
#[derive(Default)]
struct Walk {
    unions: usize,
    defs: BTreeSet<String>,
    /// `(path, reference, enclosing definition)`.
    refs: Vec<(String, String, Option<String>)>,
    /// The definition being walked, if any.
    current_def: Option<String>,
}

impl Walk {
    /// Check one schema node at `path` (recursion bounded by [`MAX_SCHEMA_DEPTH`]).
    fn node(&mut self, v: &SchemaValue, path: &str, root: bool) -> Result<(), SchemaError> {
        let SchemaValue::Object(members) = v else {
            return Err(SchemaError::NotASchema {
                path: path.to_owned(),
            });
        };
        let invalid = |reason: &str| SchemaError::Invalid {
            path: path.to_owned(),
            reason: reason.to_owned(),
        };
        let mut ty: Option<&str> = None;
        for (key, value) in members {
            let here = format!("{path}/{}", pointer_escape(key));
            match key.as_str() {
                "type" => match value {
                    SchemaValue::String(t) if TYPES.contains(&t.as_str()) => ty = Some(t),
                    SchemaValue::Array(ts)
                        if !ts.is_empty()
                            && ts.iter().all(|t| {
                                matches!(t, SchemaValue::String(t) if SCALAR_TYPES.contains(&t.as_str()))
                            }) =>
                    {
                        self.unions += 1;
                    }
                    _ => return Err(invalid("\"type\" must be a supported type name or an array of scalar type names")),
                },
                "description" => {
                    if !matches!(value, SchemaValue::String(_)) {
                        return Err(invalid("\"description\" must be a string"));
                    }
                }
                "properties" => {
                    let SchemaValue::Object(props) = value else {
                        return Err(invalid("\"properties\" must be an object"));
                    };
                    for (name, schema) in props {
                        let p = format!("{here}/{}", pointer_escape(name));
                        self.node(schema, &p, false)?;
                    }
                }
                "required" | "additionalProperties" | "minItems" | "enum" | "const" => {}
                "items" => self.node(value, &here, false)?,
                "anyOf" => {
                    let SchemaValue::Array(variants) = value else {
                        return Err(invalid("\"anyOf\" must be an array"));
                    };
                    if variants.is_empty() {
                        return Err(invalid("\"anyOf\" must not be empty"));
                    }
                    self.unions += 1;
                    for (i, variant) in variants.iter().enumerate() {
                        self.node(variant, &format!("{here}/{i}"), false)?;
                    }
                }
                "$ref" => {
                    let SchemaValue::String(target) = value else {
                        return Err(invalid("\"$ref\" must be a string"));
                    };
                    self.refs
                        .push((path.to_owned(), target.clone(), self.current_def.clone()));
                }
                "$defs" if root => {
                    let SchemaValue::Object(defs) = value else {
                        return Err(invalid("\"$defs\" must be an object"));
                    };
                    for (name, _) in defs {
                        if !is_def_name(name) {
                            return Err(SchemaError::DefName { name: name.clone() });
                        }
                        self.defs.insert(name.clone());
                    }
                    for (name, schema) in defs {
                        self.current_def = Some(name.clone());
                        let p = format!("{here}/{}", pointer_escape(name));
                        let out = self.node(schema, &p, false);
                        self.current_def = None;
                        out?;
                    }
                }
                _ => {
                    return Err(SchemaError::UnsupportedKeyword {
                        path: path.to_owned(),
                        keyword: key.clone(),
                    });
                }
            }
        }
        Self::shape(v, path, ty)
    }

    /// The rules that relate a node's keywords to each other.
    fn shape(v: &SchemaValue, path: &str, ty: Option<&str>) -> Result<(), SchemaError> {
        let invalid = |reason: &str| SchemaError::Invalid {
            path: path.to_owned(),
            reason: reason.to_owned(),
        };
        let has = |k: &str| v.get(k).is_some();
        if has("anyOf") && (has("type") || has("properties")) {
            return Err(SchemaError::UnionNextToType {
                path: path.to_owned(),
            });
        }
        if has("$ref")
            && !matches!(v, SchemaValue::Object(m) if m.iter().all(|(k, _)| k == "$ref" || k == "description"))
        {
            return Err(invalid("\"$ref\" may only sit next to \"description\""));
        }
        if !(has("type") || has("anyOf") || has("$ref") || has("enum") || has("const")) {
            return Err(invalid(
                "a schema needs \"type\", \"anyOf\", \"$ref\", \"enum\" or \"const\"",
            ));
        }
        if let Some(e) = v.get("enum")
            && !matches!(e, SchemaValue::Array(items) if !items.is_empty())
        {
            return Err(invalid("\"enum\" must be a non-empty array"));
        }
        let object_only = ["properties", "required", "additionalProperties"];
        if ty == Some("object") {
            if v.get("additionalProperties") != Some(&SchemaValue::Bool(false)) {
                return Err(SchemaError::AdditionalProperties {
                    path: path.to_owned(),
                });
            }
            Self::required(v, path)?;
        } else if let Some(k) = object_only.iter().find(|k| has(k)) {
            return Err(invalid(&format!("{k:?} needs \"type\": \"object\"")));
        }
        if ty == Some("array") {
            if !has("items") {
                return Err(invalid("an array schema needs \"items\""));
            }
            if let Some(min) = v.get("minItems")
                && !matches!(min, SchemaValue::Number(n) if n.as_u64().is_some_and(|n| n <= 1))
            {
                return Err(SchemaError::MinItems {
                    path: path.to_owned(),
                });
            }
        } else if let Some(k) = ["items", "minItems"].iter().find(|k| has(k)) {
            return Err(invalid(&format!("{k:?} needs \"type\": \"array\"")));
        }
        Ok(())
    }

    /// `required` lists every property, in property order, and nothing else (D61 b, h).
    fn required(v: &SchemaValue, path: &str) -> Result<(), SchemaError> {
        let Some(SchemaValue::Object(props)) = v.get("properties") else {
            return Err(SchemaError::Invalid {
                path: path.to_owned(),
                reason: "an object schema needs \"properties\"".to_owned(),
            });
        };
        let required: Vec<&str> = match v.get("required") {
            None => Vec::new(),
            Some(SchemaValue::Array(names)) => names
                .iter()
                .map(|n| match n {
                    SchemaValue::String(s) => Ok(s.as_str()),
                    _ => Err(SchemaError::RequiredMismatch {
                        path: path.to_owned(),
                    }),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => {
                return Err(SchemaError::RequiredMismatch {
                    path: path.to_owned(),
                });
            }
        };
        if let Some((name, _)) = props.iter().find(|(k, _)| !required.contains(&k.as_str())) {
            return Err(SchemaError::NotRequired {
                path: path.to_owned(),
                property: name.clone(),
            });
        }
        if !required
            .iter()
            .copied()
            .eq(props.iter().map(|(k, _)| k.as_str()))
        {
            return Err(SchemaError::RequiredMismatch {
                path: path.to_owned(),
            });
        }
        Ok(())
    }

    /// Every reference names one of the root's `$defs`, and no definition reaches itself.
    fn resolve(&self) -> Result<(), SchemaError> {
        let mut edges: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (path, reference, within) in &self.refs {
            let target = reference
                .strip_prefix(DEFS_PREFIX)
                .filter(|name| is_def_name(name) && self.defs.contains(*name))
                .ok_or_else(|| SchemaError::ExternalRef {
                    path: path.clone(),
                    reference: reference.clone(),
                })?;
            if let Some(def) = within {
                edges.entry(def.as_str()).or_default().insert(target);
            }
        }
        // Depth-first search for a cycle, iterative, over at most `defs` nodes.
        let mut done: BTreeSet<&str> = BTreeSet::new();
        for start in self.defs.iter().map(String::as_str) {
            if done.contains(start) {
                continue;
            }
            let mut on_path: Vec<&str> = vec![start];
            let mut stack: Vec<Vec<&str>> = vec![Self::next(&edges, start)];
            while let Some(top) = stack.last_mut() {
                match top.pop() {
                    Some(next) if on_path.contains(&next) => {
                        return Err(SchemaError::Recursive {
                            def: next.to_owned(),
                        });
                    }
                    Some(next) if done.contains(next) => {}
                    Some(next) => {
                        on_path.push(next);
                        stack.push(Self::next(&edges, next));
                    }
                    None => {
                        stack.pop();
                        if let Some(finished) = on_path.pop() {
                            done.insert(finished);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn next<'a>(edges: &BTreeMap<&'a str, BTreeSet<&'a str>>, def: &str) -> Vec<&'a str> {
        edges
            .get(def)
            .map_or_default(|t| t.iter().copied().collect())
    }
}

/// A `$defs` name the check accepts: `[A-Za-z0-9_-]{1,64}`, so `#/$defs/<name>` is a JSON
/// pointer with no escaping (`/` and `~` cannot occur) and one meaning only.
fn is_def_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Escape a member name for a JSON pointer (RFC 6901: `~` → `~0`, `/` → `~1`).
fn pointer_escape(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests;
