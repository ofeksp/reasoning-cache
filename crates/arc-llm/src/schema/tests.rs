//! A2 (M5/03): every refusal of the offline subset check, through the request-building path
//! (`RoleConfig::structured_request`), plus the shapes the builder will send.

use super::*;
use crate::config::ConfigError;
use crate::wire::{Message, MessagesRequest};
use crate::{Role, RoleConfig};

/// Build a structured J request carrying `schema`.
fn build(schema: &SchemaValue) -> Result<MessagesRequest, ConfigError> {
    RoleConfig::default_for(Role::Judge).structured_request(
        vec![],
        vec![Message::user("judge this")],
        schema,
    )
}

/// The schema error `schema` is refused with.
fn refused(schema: &SchemaValue) -> SchemaError {
    match build(schema) {
        Err(ConfigError::Schema(e)) => e,
        other => panic!("expected a schema refusal, got {other:?}"),
    }
}

fn parse(text: &str) -> SchemaValue {
    SchemaValue::parse(text).unwrap()
}

/// J's verdict (D61 e), a legal schema.
fn verdict() -> SchemaValue {
    SchemaValue::object([
        ("pass", SchemaValue::boolean()),
        ("critiques", SchemaValue::array(SchemaValue::string())),
    ])
}

/// `V` (D61 e): a scalar, a list of scalars or a list of lists of scalars.
fn value_schema() -> SchemaValue {
    let scalar = || {
        SchemaValue::any_of([
            SchemaValue::string(),
            SchemaValue::number(),
            SchemaValue::boolean(),
            SchemaValue::null(),
        ])
    };
    SchemaValue::any_of([
        scalar(),
        SchemaValue::array(scalar()),
        SchemaValue::array(SchemaValue::array(scalar())),
    ])
}

/// A Phase 2-like tree unrolled to `depth` levels through `$defs` (D61 e).
fn unrolled(depth: usize) -> SchemaValue {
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
    SchemaValue::object([(
        "operations",
        SchemaValue::array(SchemaValue::reference("op1")),
    )])
    .with_defs((1..=depth).map(node))
}

#[test]
fn accepts_the_shapes_the_builder_sends() {
    for schema in [
        verdict(),
        SchemaValue::object([("values", SchemaValue::array(value_schema()))]),
        unrolled(8),
        unrolled(1),
    ] {
        let req = build(&schema).unwrap();
        assert!(req.format().is_some());
    }
    // minItems 0 and 1 are in the subset.
    for min in [0, 1] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{{"type":"array","items":{{"type":"string"}},"minItems":{min}}}}},"required":["a"],"additionalProperties":false}}"#
        );
        build(&parse(&text)).unwrap();
    }
}

#[test]
fn schema_check_refuses_recursive_reference() {
    // Self-reference.
    let direct = parse(
        r##"{"type":"object","properties":{"n":{"$ref":"#/$defs/node"}},"required":["n"],"additionalProperties":false,
            "$defs":{"node":{"type":"object","properties":{"c":{"type":"array","items":{"$ref":"#/$defs/node"}}},"required":["c"],"additionalProperties":false}}}"##,
    );
    assert_eq!(
        refused(&direct),
        SchemaError::Recursive { def: "node".into() }
    );
    // A two-definition cycle.
    let cycle = parse(
        r##"{"type":"object","properties":{"n":{"$ref":"#/$defs/a"}},"required":["n"],"additionalProperties":false,
            "$defs":{"a":{"type":"array","items":{"$ref":"#/$defs/b"}},"b":{"type":"array","items":{"$ref":"#/$defs/a"}}}}"##,
    );
    assert!(matches!(refused(&cycle), SchemaError::Recursive { .. }));
}

#[test]
fn schema_check_refuses_ref_outside_own_defs() {
    for reference in [
        "https://example.com/schema.json",
        "#/definitions/x",
        "#/$defs/missing",
        "other.json#/$defs/x",
    ] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{{"$ref":"{reference}"}}}},"required":["a"],"additionalProperties":false,"$defs":{{"x":{{"type":"string"}}}}}}"#
        );
        assert_eq!(
            refused(&parse(&text)),
            SchemaError::ExternalRef {
                path: "#/properties/a".into(),
                reference: reference.into()
            },
            "{reference}"
        );
    }
    // `$defs` below the root is not "the schema's own $defs".
    let nested = parse(
        r#"{"type":"object","properties":{"a":{"type":"string","$defs":{"x":{"type":"string"}}}},"required":["a"],"additionalProperties":false}"#,
    );
    assert!(matches!(
        refused(&nested),
        SchemaError::UnsupportedKeyword { keyword, .. } if keyword == "$defs"
    ));
}

#[test]
fn schema_check_refuses_object_without_additional_properties_false() {
    for extra in [
        "",
        r#","additionalProperties":true"#,
        r#","additionalProperties":{"type":"string"}"#,
    ] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{{"type":"object","properties":{{"b":{{"type":"string"}}}},"required":["b"]{extra}}}}},"required":["a"],"additionalProperties":false}}"#
        );
        assert_eq!(
            refused(&parse(&text)),
            SchemaError::AdditionalProperties {
                path: "#/properties/a".into()
            },
            "{extra}"
        );
    }
    // The root too.
    let root = parse(r#"{"type":"object","properties":{"a":{"type":"string"}},"required":["a"]}"#);
    assert_eq!(
        refused(&root),
        SchemaError::AdditionalProperties { path: "#".into() }
    );
}

#[test]
fn schema_check_refuses_property_not_in_required() {
    let missing = parse(
        r#"{"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},"required":["a"],"additionalProperties":false}"#,
    );
    assert_eq!(
        refused(&missing),
        SchemaError::NotRequired {
            path: "#".into(),
            property: "b".into()
        }
    );
    let absent = parse(
        r#"{"type":"object","properties":{"a":{"type":"string"}},"additionalProperties":false}"#,
    );
    assert!(matches!(refused(&absent), SchemaError::NotRequired { .. }));
    // `required` out of property order, repeating a name, or naming a non-property.
    for required in [r#"["b","a"]"#, r#"["a","b","b"]"#, r#"["a","b","c"]"#] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{{"type":"string"}},"b":{{"type":"string"}}}},"required":{required},"additionalProperties":false}}"#
        );
        assert_eq!(
            refused(&parse(&text)),
            SchemaError::RequiredMismatch { path: "#".into() },
            "{required}"
        );
    }
}

#[test]
fn schema_check_refuses_more_than_16_unions() {
    let with = |n: usize| {
        SchemaValue::object((0..n).map(|i| {
            (
                format!("p{i}"),
                SchemaValue::any_of([SchemaValue::string(), SchemaValue::null()]),
            )
        }))
    };
    build(&with(16)).unwrap();
    assert_eq!(
        refused(&with(17)),
        SchemaError::TooManyUnions {
            count: 17,
            limit: 16
        }
    );
    // Type arrays count as unions too.
    let mut props: Vec<(String, SchemaValue)> = (0..16)
        .map(|i| (format!("p{i}"), parse(r#"{"type":["string","null"]}"#)))
        .collect();
    build(&SchemaValue::object(props.clone())).unwrap();
    props.push(("q".into(), SchemaValue::any_of([SchemaValue::string()])));
    assert!(matches!(
        refused(&SchemaValue::object(props)),
        SchemaError::TooManyUnions { count: 17, .. }
    ));
}

#[test]
fn schema_check_refuses_min_items_other_than_0_or_1() {
    for min in ["2", "-1", "1.5", "\"1\"", "100"] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{{"type":"array","items":{{"type":"string"}},"minItems":{min}}}}},"required":["a"],"additionalProperties":false}}"#
        );
        assert_eq!(
            refused(&parse(&text)),
            SchemaError::MinItems {
                path: "#/properties/a".into()
            },
            "{min}"
        );
    }
}

#[test]
fn schema_check_refuses_unsupported_keyword() {
    for (keyword, value) in [
        ("oneOf", r#"[{"type":"string"}]"#),
        ("not", r#"{"type":"string"}"#),
        ("allOf", r#"[{"type":"string"}]"#),
        ("minimum", "0"),
        ("maximum", "9"),
        ("multipleOf", "2"),
        ("minLength", "1"),
        ("maxLength", "9"),
        ("maxItems", "3"),
        ("uniqueItems", "true"),
        ("pattern", r#""^a$""#),
        (
            "$schema",
            r#""https://json-schema.org/draft/2020-12/schema""#,
        ),
    ] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{{"type":"string","{keyword}":{value}}}}},"required":["a"],"additionalProperties":false}}"#
        );
        assert_eq!(
            refused(&parse(&text)),
            SchemaError::UnsupportedKeyword {
                path: "#/properties/a".into(),
                keyword: keyword.into()
            },
            "{keyword}"
        );
    }
}

#[test]
fn schema_check_refuses_schema_over_16_kib() {
    // Just under the cap passes; one byte more is refused. Sized with a description.
    let with = |len: usize| {
        let mut s = SchemaValue::object([("a", SchemaValue::string())]);
        if let SchemaValue::Object(m) = &mut s {
            m.push(("description".into(), SchemaValue::String("x".repeat(len))));
        }
        s
    };
    let base = json_len(&with(0)).unwrap();
    let fits = usize::try_from(MAX_SCHEMA_BYTES - base).unwrap();
    assert_eq!(json_len(&with(fits)).unwrap(), MAX_SCHEMA_BYTES);
    build(&with(fits)).unwrap();
    assert_eq!(
        refused(&with(fits + 1)),
        SchemaError::TooLarge {
            bytes: MAX_SCHEMA_BYTES + 1,
            limit: MAX_SCHEMA_BYTES
        }
    );
}

#[test]
fn schema_check_refuses_other_shapes() {
    // `anyOf` next to `type` or `properties`.
    let mixed = parse(
        r#"{"type":"object","properties":{"a":{"type":"string","anyOf":[{"type":"string"}]}},"required":["a"],"additionalProperties":false}"#,
    );
    assert_eq!(
        refused(&mixed),
        SchemaError::UnionNextToType {
            path: "#/properties/a".into()
        }
    );
    // A root that is not an object schema.
    assert_eq!(refused(&SchemaValue::string()), SchemaError::RootNotObject);
    // A non-object where a schema belongs (boolean schemas are not in the subset).
    let boolean = parse(
        r#"{"type":"object","properties":{"a":true},"required":["a"],"additionalProperties":false}"#,
    );
    assert_eq!(
        refused(&boolean),
        SchemaError::NotASchema {
            path: "#/properties/a".into()
        }
    );
    // Too deep to walk.
    let mut deep = SchemaValue::string();
    for _ in 0..MAX_SCHEMA_DEPTH {
        deep = SchemaValue::array(deep);
    }
    assert_eq!(
        refused(&SchemaValue::object([("a", deep)])),
        SchemaError::TooDeep {
            limit: MAX_SCHEMA_DEPTH
        }
    );
    // An empty schema (any value) and a type array naming a container.
    for a in ["{}", r#"{"type":["object","null"]}"#, r#"{"type":"tuple"}"#] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{a}}},"required":["a"],"additionalProperties":false}}"#
        );
        assert!(
            matches!(refused(&parse(&text)), SchemaError::Invalid { .. }),
            "{a}"
        );
    }
}

#[test]
fn parse_keeps_member_order_and_refuses_repeats() {
    let text = r#"{"z":1,"a":[true,null,"s",-2.5],"m":{"y":{},"b":[]}}"#;
    let v = parse(text);
    assert_eq!(serde_json::to_string(&v).unwrap(), text);
    assert!(matches!(
        SchemaValue::parse(r#"{"a":1,"b":{"c":1,"c":2}}"#),
        Err(SchemaError::Parse { .. })
    ));
    assert!(matches!(
        SchemaValue::parse("{"),
        Err(SchemaError::Parse { .. })
    ));
}
