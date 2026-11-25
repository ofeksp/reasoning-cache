//! Schema-enforced replies (D61): the reply schemas of B's Phases 1–4, J's verdict and T's
//! extraction (D61 e), and the structural check every such reply passes before the host's own
//! rules (D61 f 2). The paper gives no wire format for these artifacts (§2.2.1 Phases 1–4,
//! §2.2.1 Phase 5 / §3.4 for J, §2.2.2 IS2 for T); only the encoding changes.

use arc_llm::wire::{ContentBlock, MessagesResponse, StopReason};
use arc_llm::{JsonSchema, SchemaError, SchemaValue};
use serde_json::{Map, Value};

use crate::phases::{Unique, bare_object};
use crate::validate::quote;

/// Every reply schema of one build, built and checked ([`JsonSchema::checked`]) once, before
/// the build's first paid call (D61 b, e).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Schemas {
    pub(crate) isolation: JsonSchema,
    pub(crate) decomposition: JsonSchema,
    pub(crate) parameters: JsonSchema,
    pub(crate) plan: JsonSchema,
    pub(crate) extraction: JsonSchema,
}

impl Schemas {
    /// B's and T's schemas for a decomposition at most `max_depth` deep (D61 e).
    pub(crate) fn new(max_depth: usize) -> Result<Self, SchemaError> {
        let strings = || SchemaValue::array(SchemaValue::string());
        let isolation = SchemaValue::object([
            ("input", SchemaValue::string()),
            ("expected_output", SchemaValue::string()),
        ]);
        // D67 a: kinds, shapes and relation names are strings the host checks (the subset has
        // no `enum`); a bound is a number or null, one shared definition (one union node).
        let types = ["number", "null"].map(|t| SchemaValue::String(t.into()));
        let bound_def =
            SchemaValue::Object(vec![("type".into(), SchemaValue::Array(types.into()))]);
        let bound = || SchemaValue::reference("bound");
        let contract = [
            ("kind", SchemaValue::string()),
            ("shape", SchemaValue::string()),
            ("min", bound()),
            ("max", bound()),
        ];
        let parameter = SchemaValue::object(
            [
                ("description", SchemaValue::string()),
                ("value", SchemaValue::reference("value")),
                ("format_example", SchemaValue::string()),
                ("valid_range", SchemaValue::string()),
            ]
            .into_iter()
            .chain(contract.clone()),
        );
        let condition = SchemaValue::object([
            ("name", SchemaValue::string()),
            ("first", SchemaValue::number()),
            ("second", SchemaValue::number()),
        ]);
        let parameters = SchemaValue::object([
            ("template", SchemaValue::string()),
            ("parameters", SchemaValue::array(parameter)),
            ("answer", SchemaValue::object(contract)),
            ("conditions", SchemaValue::array(condition)),
            ("other_conditions", SchemaValue::boolean()),
        ])
        .with_defs(value_defs().into_iter().chain([("bound", bound_def)]));
        let function = SchemaValue::object([
            ("id", SchemaValue::string()),
            ("description", SchemaValue::string()),
            ("inputs", strings()),
            ("outputs", strings()),
            ("calls", strings()),
        ]);
        let plan = SchemaValue::object([
            ("functions", SchemaValue::array(function)),
            ("order", strings()),
            ("root", SchemaValue::string()),
        ]);
        let extraction = SchemaValue::object([(
            "values",
            SchemaValue::array(SchemaValue::reference("value")),
        )])
        .with_defs(value_defs());
        Ok(Self {
            isolation: JsonSchema::checked(&isolation)?,
            decomposition: JsonSchema::checked(&decomposition(max_depth))?,
            parameters: JsonSchema::checked(&parameters)?,
            plan: JsonSchema::checked(&plan)?,
            extraction: JsonSchema::checked(&extraction)?,
        })
    }
}

/// J's verdict schema (D61 e): `{pass: boolean, critiques: [string]}`.
pub(crate) fn verdict() -> Result<JsonSchema, SchemaError> {
    JsonSchema::checked(&SchemaValue::object([
        ("pass", SchemaValue::boolean()),
        ("critiques", SchemaValue::array(SchemaValue::string())),
    ]))
}

/// Phase 2's schema, unrolled (D61 e): `op1`..`op<depth>`, each level's `children` holding the
/// next level and the deepest without `children`, so the grammar itself caps the nesting.
fn decomposition(depth: usize) -> SchemaValue {
    let node = |k: usize| {
        let mut props = vec![
            ("id", SchemaValue::string()),
            ("description", SchemaValue::string()),
            ("inputs", SchemaValue::array(SchemaValue::string())),
            ("reusable", SchemaValue::boolean()),
        ];
        if k < depth {
            let child = SchemaValue::reference(&format!("op{}", k + 1));
            props.push(("children", SchemaValue::array(child)));
        }
        (format!("op{k}"), SchemaValue::object(props))
    };
    let top = SchemaValue::array(SchemaValue::reference("op1"));
    SchemaValue::object([("operations", top)]).with_defs((1..=depth).map(node))
}

/// The `$defs` of a parameter value `V` (D61 e, B9): a scalar, a list of scalars, a table
/// (a list of lists of scalars), or a record written as a list of `{name, value}` pairs with
/// scalar values ([`decode_value`] turns it into a JSON object). Two unions.
fn value_defs() -> [(&'static str, SchemaValue); 3] {
    let scalar = || SchemaValue::reference("scalar");
    let types = ["string", "number", "boolean", "null"].map(|t| SchemaValue::String(t.into()));
    let pair = SchemaValue::object([("name", SchemaValue::string()), ("value", scalar())]);
    [
        (
            "scalar",
            SchemaValue::Object(vec![("type".into(), SchemaValue::Array(types.into()))]),
        ),
        ("pair", pair),
        (
            "value",
            SchemaValue::any_of([
                scalar(),
                SchemaValue::array(scalar()),
                SchemaValue::array(SchemaValue::array(scalar())),
                SchemaValue::array(SchemaValue::reference("pair")),
            ]),
        ),
    ]
}

/// A value as B or T wrote it (a [`value_defs`] `V`, already structurally checked) as the
/// host keeps it: a non-empty list of `{name, value}` pairs becomes the object `{name: value}`;
/// anything else is kept. A name repeated in one record is a semantic problem (D61 f 3, B9).
pub(crate) fn decode_value(value: Value, what: &str) -> Result<Value, String> {
    let pairs = match &value {
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_object) => items,
        _ => return Ok(value),
    };
    let mut record = Map::new();
    for pair in pairs {
        let name = pair.get("name").and_then(Value::as_str).unwrap_or_default();
        let field = pair.get("value").cloned().unwrap_or(Value::Null);
        if record.insert(name.to_owned(), field).is_some() {
            return Err(format!("{what} repeats the record name {}", quote(name)));
        }
    }
    Ok(Value::Object(record))
}

/// The block structure of a structured reply (D61 f 2), on the borrowed blocks (never through a
/// helper that joins text blocks): stop reason `end_turn`; exactly one text block besides
/// thinking and D17 fallback blocks; that text non-empty once JSON whitespace is trimmed. The
/// sole text, untrimmed, so the caller measures it against the reply cap before parsing.
pub(crate) fn sole_text(resp: &MessagesResponse) -> Result<&str, String> {
    if resp.stop_reason != StopReason::EndTurn {
        let stop = quote(&format!("{:?}", resp.stop_reason));
        return Err(format!("the reply stopped with {stop}, not end_turn"));
    }
    let mut texts = Vec::new();
    for block in &resp.content {
        match block {
            ContentBlock::Text { text } => texts.push(text.as_str()),
            ContentBlock::Thinking { .. }
            | ContentBlock::RedactedThinking { .. }
            | ContentBlock::Fallback { .. } => {}
            ContentBlock::Unknown(_) => {
                return Err("the reply has a content block that is not text or thinking".into());
            }
        }
    }
    let &[text] = &texts[..] else {
        let n = texts.len();
        return Err(format!("the reply has {n} text blocks, not one"));
    };
    if text.trim_matches(JSON_WHITESPACE).is_empty() {
        return Err("the reply's text is empty".into());
    }
    Ok(text)
}

/// JSON's whitespace (RFC 8259): the only characters allowed around the reply's object.
const JSON_WHITESPACE: [char; 4] = [' ', '\t', '\n', '\r'];

/// The rest of D61 f 2 on the sole text ([`sole_text`]): exactly one JSON object, only JSON
/// whitespace around it (no fence, prose or trailing data); no member name repeated in any
/// object (D57 b); the value matching `schema` exactly ([`conforms`]). The problem quotes model
/// text only through [`quote`] (bounded, display-safe).
pub(crate) fn parse_reply(text: &str, schema: &JsonSchema) -> Result<Value, String> {
    let text = text.trim_matches(JSON_WHITESPACE);
    if !text.starts_with('{') {
        return Err("the reply is not one bare JSON object (no fence or prose)".into());
    }
    let (Unique { value, duplicate }, rest) =
        bare_object(text).map_err(|e| format!("the reply is not valid JSON: {e}"))?;
    if !rest.is_empty() {
        return Err("text after the JSON object".into());
    }
    if let Some(name) = duplicate {
        return Err(format!("duplicate key {} in the reply", quote(&name)));
    }
    let root = schema.as_value();
    conforms(root, root, &value, "reply")?;
    Ok(value)
}

/// The schema keywords [`conforms`] checks (`required` and `additionalProperties` through
/// `properties`, which a [`JsonSchema`] binds to them, D61 b; `description` is an annotation).
/// Any other keyword fails the check closed rather than going unchecked.
const HANDLED: [&str; 10] = [
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "minItems",
    "anyOf",
    "$ref",
    "$defs",
    "description",
];

/// Whether `value` matches `schema`, a node of the checked schema `root` (D61 b's subset:
/// `type` names or arrays, `properties` with every one required and nothing else allowed,
/// `items`, `minItems`, `anyOf`, `$ref` into the root's `$defs`); a node with any other
/// keyword ([`HANDLED`]), e.g. `enum`, is refused (fail closed). A hand-written subset
/// validator rather than a crate: see D61 f. Recursion follows the schema, which is never
/// recursive (D61 b), so its depth is bounded by the schema's, not by the reply's. The first
/// problem is returned, located by `at` (schema names and indices only).
pub(crate) fn conforms(
    schema: &SchemaValue,
    root: &SchemaValue,
    value: &Value,
    at: &str,
) -> Result<(), String> {
    let unhandled = members(schema)
        .iter()
        .find(|(k, _)| !HANDLED.contains(&k.as_str()));
    if let Some((keyword, _)) = unhandled {
        return Err(format!(
            "{at}: the host cannot check the schema keyword {keyword:?}"
        ));
    }
    if let Some(SchemaValue::String(r)) = schema.get("$ref") {
        let name = r.strip_prefix("#/$defs/").unwrap_or(r);
        let def = root.get("$defs").and_then(|d| d.get(name));
        let def = def.ok_or_else(|| format!("the schema has no definition {}", quote(r)))?;
        return conforms(def, root, value, at);
    }
    if let Some(SchemaValue::Array(variants)) = schema.get("anyOf") {
        if variants
            .iter()
            .any(|v| conforms(v, root, value, at).is_ok())
        {
            return Ok(());
        }
        return Err(format!("{at} has none of the allowed shapes"));
    }
    let names: Vec<&str> = match schema.get("type") {
        Some(SchemaValue::String(t)) => vec![t.as_str()],
        Some(SchemaValue::Array(ts)) => ts
            .iter()
            .filter_map(|t| match t {
                SchemaValue::String(t) => Some(t.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    if !names.iter().any(|t| is_type(t, value)) {
        return Err(format!("{at} must be {}", names.join(" or ")));
    }
    match value {
        Value::Object(map) => {
            let props = schema.get("properties");
            for (name, sub) in props.into_iter().flat_map(members) {
                let field = map.get(name);
                let field = field.ok_or_else(|| format!("{at} lacks the field {name:?}"))?;
                conforms(sub, root, field, &format!("{at}.{name}"))?;
            }
            if let Some(name) = map.keys().find(|k| props.and_then(|p| p.get(k)).is_none()) {
                return Err(format!("{at} has an unknown field {}", quote(name)));
            }
        }
        Value::Array(items) => {
            if let Some(min) = schema.get("minItems") {
                let min = match min {
                    SchemaValue::Number(n) => n.as_u64(),
                    _ => None,
                };
                let min = min.ok_or_else(|| format!("{at}: unreadable minItems in the schema"))?;
                if (items.len() as u64) < min {
                    return Err(format!("{at} has fewer than {min} items"));
                }
            }
            if let Some(sub) = schema.get("items") {
                for (i, item) in items.iter().enumerate() {
                    conforms(sub, root, item, &format!("{at}[{i}]"))?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// The members of an object schema node.
fn members(v: &SchemaValue) -> &[(String, SchemaValue)] {
    match v {
        SchemaValue::Object(m) => m,
        _ => &[],
    }
}

/// Whether `value` is of the JSON Schema type `name`; a type our schemas do not use
/// (`integer`) matches nothing (fail closed).
fn is_type(name: &str, value: &Value) -> bool {
    match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
