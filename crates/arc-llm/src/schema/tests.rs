//! A2 (M5/03): every refusal of the offline subset check, through the request-building path
//! (`JsonSchema`, the only schema `RoleConfig::structured_request` takes), plus the shapes
//! the builder will send.

use super::*;
use crate::wire::{Message, MessagesRequest};
use crate::{Role, RoleConfig};

/// Check `schema` and build a structured J request carrying it.
fn build(schema: &SchemaValue) -> Result<MessagesRequest, SchemaError> {
    let schema = JsonSchema::checked(schema)?;
    Ok(RoleConfig::default_for(Role::Judge)
        .structured_request(vec![], vec![Message::user("judge this")], &schema)
        .unwrap())
}

/// The schema error `schema` is refused with.
fn refused(schema: &SchemaValue) -> SchemaError {
    match build(schema) {
        Err(e) => e,
        Ok(r) => panic!("expected a schema refusal, got {r:?}"),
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
    for min in ["2", "-1", "\"1\"", "100"] {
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

// Review round 1 (PR #151).

/// `{"type":"object","properties":{"a":<a>},"required":["a"],"additionalProperties":false}`.
fn with_a(a: &str) -> String {
    format!(
        r#"{{"type":"object","properties":{{"a":{a}}},"required":["a"],"additionalProperties":false}}"#
    )
}

#[test]
fn schema_check_refuses_def_names_that_need_escaping() {
    // `a/b` referenced as `a~1b` (RFC 6901 for `a/b`) would be a self-reference the check
    // could not see; such names are refused outright.
    let escaped_self = parse(
        r##"{"type":"object","properties":{"n":{"$ref":"#/$defs/a~1b"}},"required":["n"],"additionalProperties":false,
            "$defs":{"a/b":{"$ref":"#/$defs/a~1b"},"a~1b":{"type":"string"}}}"##,
    );
    assert_eq!(
        refused(&escaped_self),
        SchemaError::DefName { name: "a/b".into() }
    );
    for name in ["", "a.b", "a b", "ä", "x~0", &"x".repeat(65)] {
        let schema = SchemaValue::object([("n", SchemaValue::string())])
            .with_defs([(name.to_owned(), SchemaValue::string())]);
        assert_eq!(
            refused(&schema),
            SchemaError::DefName { name: name.into() },
            "{name}"
        );
    }
    // The longest and the widest accepted names.
    for name in ["x".repeat(64), "Az09_-".to_owned()] {
        let schema = SchemaValue::object([("n", SchemaValue::reference(&name))])
            .with_defs([(name.clone(), SchemaValue::string())]);
        build(&schema).unwrap();
    }
    // A pointer into a definition, or with extra segments, is not `#/$defs/<name>`.
    for reference in [
        "#/$defs/B/properties/c",
        "#/$defs/B/",
        "#/$defs/",
        "#/$defs/B#",
    ] {
        let text = format!(
            r#"{{"type":"object","properties":{{"a":{{"$ref":"{reference}"}}}},"required":["a"],"additionalProperties":false,
                "$defs":{{"B":{{"type":"object","properties":{{"c":{{"type":"string"}}}},"required":["c"],"additionalProperties":false}}}}}}"#
        );
        assert!(
            matches!(refused(&parse(&text)), SchemaError::ExternalRef { .. }),
            "{reference}"
        );
    }
}

#[test]
fn structured_request_rejects_duplicate_properties_and_defs() {
    let props = SchemaValue::object([("x", SchemaValue::string()), ("x", SchemaValue::number())]);
    assert_eq!(
        refused(&props),
        SchemaError::DuplicateName { name: "x".into() }
    );
    let defs = SchemaValue::object([("n", SchemaValue::reference("d"))])
        .with_defs([("d", SchemaValue::string()), ("d", SchemaValue::number())]);
    assert_eq!(
        refused(&defs),
        SchemaError::DuplicateName { name: "d".into() }
    );
    // A repeated keyword in a built node, and a repeat inside an `enum` value.
    let mut node = SchemaValue::string();
    if let SchemaValue::Object(m) = &mut node {
        m.push(("type".into(), SchemaValue::String("number".into())));
    }
    assert_eq!(
        refused(&SchemaValue::object([("a", node)])),
        SchemaError::DuplicateName {
            name: "type".into()
        }
    );
    let value = SchemaValue::Object(vec![
        ("k".into(), SchemaValue::Null),
        ("k".into(), SchemaValue::Null),
    ]);
    let in_enum = SchemaValue::object([(
        "a",
        SchemaValue::Object(vec![("enum".into(), SchemaValue::Array(vec![value]))]),
    )]);
    assert_eq!(
        refused(&in_enum),
        SchemaError::DuplicateName { name: "k".into() }
    );
    // Parsed text with a repeat never becomes a schema.
    assert!(matches!(
        JsonSchema::parse(
            r#"{"type":"object","properties":{"x":{"type":"string"},"x":{"type":"number"}},"required":["x"],"additionalProperties":false}"#
        ),
        Err(SchemaError::Parse { .. })
    ));
}

#[test]
fn oversized_schema_text_is_refused_before_parsing() {
    // Not JSON at all: refused on size, so the parser never sees it.
    let text = "x".repeat(16_385);
    assert_eq!(
        SchemaValue::parse(&text),
        Err(SchemaError::TooLarge {
            bytes: 16_385,
            limit: 16_384
        })
    );
    // A wide object just over the cap is refused on size as well, before the member scan.
    let wide = format!(
        "{{{}}}",
        (0..2000)
            .map(|i| format!("\"k{i}\":0"))
            .collect::<Vec<_>>()
            .join(",")
    );
    assert!(wide.len() > 16_384);
    assert!(matches!(
        SchemaValue::parse(&wide),
        Err(SchemaError::TooLarge { .. })
    ));
    // Text of exactly 16,384 bytes is parsed (here: valid JSON, a long string).
    let exact = format!("\"{}\"", "y".repeat(16_382));
    assert_eq!(exact.len(), 16_384);
    assert!(SchemaValue::parse(&exact).is_ok());
}

#[test]
fn size_cap_is_16384_serialised_bytes() {
    // Pinned in bytes, independent of `MAX_SCHEMA_BYTES`.
    let with = |len: usize| {
        let mut s = SchemaValue::object([("a", SchemaValue::string())]);
        if let SchemaValue::Object(m) = &mut s {
            m.push(("description".into(), SchemaValue::String("x".repeat(len))));
        }
        s
    };
    let base = usize::try_from(json_len(&with(0)).unwrap()).unwrap();
    assert_eq!(json_len(&with(16_384 - base)).unwrap(), 16_384);
    build(&with(16_384 - base)).unwrap();
    assert_eq!(json_len(&with(16_385 - base)).unwrap(), 16_385);
    assert!(matches!(
        refused(&with(16_385 - base)),
        SchemaError::TooLarge { bytes: 16_385, .. }
    ));
}

#[test]
fn parsed_numeric_const_keeps_exact_value() {
    // Integers that fit `u64` or `i64` are sent exactly as written.
    for n in ["18446744073709551615", "-9223372036854775808", "0", "7"] {
        let schema = JsonSchema::parse(&with_a(&format!(r#"{{"const":{n}}}"#))).unwrap();
        let req = RoleConfig::default_for(Role::Judge)
            .structured_request(vec![], vec![Message::user("q")], &schema)
            .unwrap();
        let bytes = serde_json::to_string(&req).unwrap();
        assert!(
            bytes.contains(&format!(r#""a":{{"const":{n}}}"#)),
            "{bytes}"
        );
    }
    // Anything that becomes an f64 is refused: it may not be the number written.
    for n in [
        "18446744073709551617",
        "-9223372036854775809",
        "0.1",
        "1.5",
        "1e3",
        "1.0",
    ] {
        for keyword in ["const", "enum"] {
            let a = if keyword == "enum" {
                format!(r#"{{"enum":[{n}]}}"#)
            } else {
                format!(r#"{{"const":{n}}}"#)
            };
            assert!(
                matches!(
                    JsonSchema::parse(&with_a(&a)),
                    Err(SchemaError::InexactNumber { .. })
                ),
                "{keyword} {n}"
            );
        }
    }
    // Built numbers too.
    let built = SchemaValue::object([(
        "a",
        SchemaValue::Object(vec![(
            "const".into(),
            SchemaValue::Number(Number::from_f64(0.5).unwrap()),
        )]),
    )]);
    assert_eq!(
        refused(&built),
        SchemaError::InexactNumber {
            value: "0.5".into()
        }
    );
}

#[test]
fn depth_cap_is_exact_and_counts_plain_arrays() {
    // Root (1) → properties (2) → a (3) → enum array (4) → N nested arrays: depth 4 + N.
    let nested = |n: usize| {
        with_a(&format!(
            r#"{{"enum":[{}{}]}}"#,
            "[".repeat(n),
            "]".repeat(n)
        ))
    };
    // 64 levels pass the whole check, 65 are refused, counted through plain JSON arrays
    // inside `enum` (whose values the subset walk never visits).
    JsonSchema::parse(&nested(MAX_SCHEMA_DEPTH - 4)).unwrap();
    assert_eq!(
        JsonSchema::parse(&nested(MAX_SCHEMA_DEPTH - 3)),
        Err(SchemaError::TooDeep { limit: 64 })
    );
    assert_eq!(MAX_SCHEMA_DEPTH, 64);
    // Objects count too: 64 levels of `{"k": ..}` inside `const`.
    let objects = |n: usize| {
        with_a(&format!(
            r#"{{"const":{}null{}}}"#,
            r#"{"k":"#.repeat(n),
            "}".repeat(n)
        ))
    };
    JsonSchema::parse(&objects(MAX_SCHEMA_DEPTH - 4)).unwrap();
    assert_eq!(
        JsonSchema::parse(&objects(MAX_SCHEMA_DEPTH - 3)),
        Err(SchemaError::TooDeep { limit: 64 })
    );
}

#[test]
fn enum_and_const_only_schemas() {
    for a in [
        r#"{"enum":["x","y"]}"#,
        r#"{"const":"x"}"#,
        r#"{"enum":[null]}"#,
    ] {
        JsonSchema::parse(&with_a(a)).unwrap();
    }
    for a in [r#"{"enum":[]}"#, r#"{"enum":"x"}"#] {
        assert!(
            matches!(
                JsonSchema::parse(&with_a(a)),
                Err(SchemaError::Invalid { .. })
            ),
            "{a}"
        );
    }
}
