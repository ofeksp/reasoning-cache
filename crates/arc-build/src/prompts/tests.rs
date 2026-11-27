//! Phase 5's SDK reference against its sources (M5/11 A2) and the stated narration rule (A4).

use std::path::Path;

use super::*;

fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The `n`-th (0-based) fenced `rust` code block of `text`.
fn rust_block(text: &str, n: usize) -> &str {
    let mut rest = text;
    for _ in 0..n {
        rest = &rest[rest.find("```rust\n").unwrap() + 8..];
        rest = &rest[rest.find("```").unwrap() + 3..];
    }
    let start = rest.find("```rust\n").unwrap() + 8;
    let len = rest[start..].find("```").unwrap();
    &rest[start..start + len]
}

/// A signature line without its body or `;`: `pub fn f(..) -> T {` -> `fn f(..) -> T`.
fn signature(line: &str) -> String {
    let line = line.trim();
    let line = line.strip_prefix("pub ").unwrap_or(line);
    line.trim_end_matches('{')
        .trim_end()
        .trim_end_matches(';')
        .to_owned()
}

/// The members of the block `line` opens (`… {` at column 0), up to its closing `}` at column
/// 0: non-empty lines that are no comment or attribute, trimmed, the trailing `,` dropped
/// (a field's `pub ` kept: its visibility is part of what the reference promises).
/// Also the block's `// ` comment when the block holds nothing else (the reference's
/// `HostError`).
fn members<'a>(lines: &mut impl Iterator<Item = &'a str>) -> (Vec<String>, Option<String>) {
    let (mut members, mut note) = (Vec::new(), None);
    for line in lines.by_ref() {
        if line == "}" {
            let note = note.filter(|_| members.is_empty());
            return (members, note);
        }
        let t = line.trim();
        if let Some(comment) = t.strip_prefix("// ") {
            note = Some(comment.to_owned());
            continue;
        }
        if t.is_empty() || t.starts_with("//") || t.starts_with("#[") {
            continue;
        }
        members.push(t.trim_end_matches(',').to_owned());
    }
    panic!("a block is not closed")
}

/// The public API items of rustfmt-formatted Rust `text` that the reference states, one
/// normalized string each, in order: every `pub fn` at column 0 (its signature), every
/// `pub struct` and `pub enum` (with its fields or variants, and `#[non_exhaustive]` when the
/// attribute stands on it, as it changes which guest code compiles), every `impl From<A> for B`
/// and every `impl Outputs` block (with its method signatures). Anything else is skipped.
fn rust_items(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut lines = text.lines();
    let mut non_exhaustive = false;
    while let Some(line) = lines.next() {
        if line.starts_with("#[") {
            non_exhaustive |= line == "#[non_exhaustive]";
            continue;
        }
        if line.starts_with("///") {
            continue;
        }
        let attr = std::mem::take(&mut non_exhaustive).then_some("#[non_exhaustive] ");
        if line.starts_with("pub fn ") || line.starts_with("impl From<") {
            items.push(signature(line));
        } else if let Some(rest) = line
            .strip_prefix("pub struct ")
            .or_else(|| line.strip_prefix("pub enum "))
        {
            let kind = if line.starts_with("pub struct") {
                "struct"
            } else {
                "enum"
            };
            let name = rest.trim_end_matches('{').trim();
            let (body, note) = members(&mut lines);
            let attr = attr.unwrap_or_default();
            let mut item = format!("{attr}{kind} {name} {{ {} }}", body.join(", "));
            if let Some(note) = note {
                item = format!("{item} // {note}");
            }
            items.push(item);
        } else if line == "impl Outputs {" {
            let body: Vec<String> = members(&mut lines).0.iter().map(|m| signature(m)).collect();
            let body = body.join("; ");
            items.push(format!("impl Outputs {{ {body} }}"));
        }
    }
    items
}

/// `text` split on commas that are not inside `<>` or `()`.
fn split_top(text: &str) -> Vec<&str> {
    let (mut parts, mut depth, mut start) = (Vec::new(), 0_i32, 0);
    for (i, c) in text.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts.retain(|p| !p.is_empty());
    parts
}

fn camel(kebab: &str) -> String {
    kebab
        .split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map_or_default(|f| f.to_ascii_uppercase().to_string() + c.as_str())
        })
        .collect()
}

/// The Rust type wit-bindgen generates for the WIT type `ty` of `arc-cache.wit`'s `host`
/// interface (`json` is `string`; a `string` parameter is borrowed). Panics on a type this
/// mapping does not know, so a new one cannot pass unmapped.
fn rust_type(ty: &str, param: bool) -> String {
    let ty = ty.trim();
    let generic = |name: &str| {
        ty.strip_prefix(name)
            .and_then(|r| r.strip_prefix('<'))
            .and_then(|r| r.strip_suffix('>'))
    };
    if let Some(inner) = generic("option") {
        return format!("Option<{}>", rust_type(inner, false));
    }
    if let Some(inner) = generic("result") {
        let args: Vec<String> = split_top(inner)
            .into_iter()
            .map(|a| {
                if a == "_" {
                    "()".to_owned()
                } else {
                    rust_type(a, false)
                }
            })
            .collect();
        return format!("Result<{}>", args.join(", "));
    }
    match ty {
        "string" | "json" if param => "&str".to_owned(),
        "string" | "json" => "String".to_owned(),
        "f32" => "f32".to_owned(),
        "loaded" | "host-error" => camel(ty),
        other => panic!("no Rust mapping for the WIT type {other:?}"),
    }
}

/// The text between `opener` (a line of `wit`, e.g. `resource outputs {`) and the `}` that
/// closes it, `///` and `//` comment lines dropped.
fn wit_block(wit: &str, opener: &str) -> String {
    let start = wit
        .find(opener)
        .unwrap_or_else(|| panic!("{opener:?} not in the WIT"));
    let mut depth = 0;
    let mut body = String::new();
    for c in wit[start + opener.len()..].chars() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => break,
            '}' => depth -= 1,
            _ => {}
        }
        body.push(c);
    }
    body.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The reference items the WIT defines (the `outputs` resource, the `loaded` record and the
/// `host-error` variant), as [`rust_items`] writes them.
fn wit_items(wit: &str) -> Vec<String> {
    let methods: Vec<String> = wit_block(wit, "resource outputs {")
        .split(';')
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(|m| {
            let (name, func) = m.split_once(": func(").unwrap();
            let (params, ret) = func.split_once(") -> ").unwrap();
            let mut args = vec!["&self".to_owned()];
            for p in split_top(params) {
                let (pn, pt) = p.split_once(':').unwrap();
                args.push(format!(
                    "{}: {}",
                    pn.trim().replace('-', "_"),
                    rust_type(pt, true)
                ));
            }
            let ret = rust_type(ret, false);
            format!(
                "fn {}({}) -> {ret}",
                name.replace('-', "_"),
                args.join(", ")
            )
        })
        .collect();
    let fields: Vec<String> = split_top(&wit_block(wit, "record loaded {"))
        .into_iter()
        .map(|f| {
            let (n, t) = f.split_once(':').unwrap();
            // wit-bindgen makes a record's fields public.
            format!(
                "pub {}: {}",
                n.trim().replace('-', "_"),
                rust_type(t, false)
            )
        })
        .collect();
    let cases: Vec<String> = split_top(&wit_block(wit, "variant host-error {"))
        .into_iter()
        .map(|c| {
            let (n, t) = c.split_once('(').unwrap();
            let t = t.strip_suffix(')').unwrap();
            format!("{}({})", camel(n.trim()), rust_type(t, false))
        })
        .collect();
    // The reference names no variant (a variant name in the prompt reads like an instruction,
    // and other tests keep some of those words out of every request); it states their count
    // and payload, checked here.
    let words = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine",
    ];
    let count = words[cases.len() - 1];
    assert!(
        cases.iter().all(|c| c.ends_with("(String)")),
        "a host-error case without a string: {cases:?}"
    );
    vec![
        format!("impl Outputs {{ {} }}", methods.join("; ")),
        format!("struct Loaded {{ {} }}", fields.join(", ")),
        format!("enum HostError {{  }} // {count} variants, each holding a message `String`"),
    ]
}

/// A2: every signature and type the committed reference states equals what the SDK source
/// (`guests/arc-guest/src/lib.rs`: helpers, `Entry`, `Error`, its `From` impls) and the WIT
/// (`outputs`, `loaded`, `host-error`, through wit-bindgen's type mapping) define, and the
/// reference states nothing else. Both sources are read at test time, so a changed signature
/// in either fails here with the reference unchanged.
#[test]
fn api_reference_matches_guest_sdk() {
    let mut want = rust_items(&read("guests/arc-guest/src/lib.rs"));
    want.extend(wit_items(&read("wit/arc-cache.wit")));
    let mut stated = rust_items(rust_block(ARC_GUEST_REFERENCE, 0));
    want.sort();
    stated.sort();
    assert_eq!(stated, want);
    // The parse saw what A1 lists, so an empty or partial parse cannot pass.
    for item in [
        "fn load(query: &str) -> Result<Option<Entry>, Error>",
        "fn call(description: &str, payload: &Value) -> Result<Outputs, Error>",
        "#[non_exhaustive] struct Entry { pub description: String, pub value: Value, pub score: f32 }",
        "#[non_exhaustive] enum Error { Host(HostError), Json(serde_json::Error) }",
        "impl From<Error> for String",
    ] {
        assert!(want.iter().any(|w| w == item), "{item} not in {want:#?}");
    }
    assert!(
        want.iter()
            .any(|w| w
                .contains("fn get(&self, description: &str) -> Result<Option<String>, HostError>")),
        "{want:#?}"
    );
}

/// A1: the reference is in Phase 5's system prompt; the model- and tool-backed `host::`
/// primitives are not offered.
#[test]
fn phase5_prompt_carries_the_reference() {
    let system = implement_system(2);
    assert!(system.contains(ARC_GUEST_REFERENCE));
    for absent in [
        "fn lm",
        "fn extract",
        "fn convert",
        "smart_convert",
        "invoke_tool",
        "host::",
    ] {
        assert!(!system.contains(absent), "{absent} in the Phase 5 prompt");
    }
    // The bare `HostError` has no `?` into `String`; the reference says how to convert it.
    for needle in [
        "no\n  `From<HostError> for String`",
        ".map_err(Error::from)?",
        "JSON text",
    ] {
        assert!(ARC_GUEST_REFERENCE.contains(needle), "{needle}");
    }
}

/// A4: the stated rule carries the configured ratio, in the formula and in the worked count,
/// and the prompt for one config is the same bytes every time.
#[test]
fn narration_rule_states_configured_ratio() {
    for n in [1_usize, 2, 3, 7] {
        let system = implement_system(n);
        let formula = format!("sites >= 1 + decision_points / {n}");
        assert!(system.contains(&formula), "{formula} not in: {system}");
        let example = format!(
            "6 decision points need at least {} narrate call sites",
            1 + 6 / n
        );
        assert!(system.contains(&example), "{example} not in: {system}");
        assert_eq!(system, implement_system(n));
        for other in [1_usize, 2, 3, 7].iter().filter(|&&o| o != n) {
            let wrong = format!("decision_points / {other}");
            assert!(!system.contains(&wrong), "{wrong} in the prompt for {n}");
        }
    }
    let system = implement_system(2);
    for needle in [
        "`run` and the free functions it calls",
        "each call site counts once",
        "`narrate(\"\")` does not count",
        "`else if`",
        "each `match` arm after the first",
        "not through `use arc_guest::*`",
    ] {
        assert!(system.contains(needle), "{needle} not in: {system}");
    }
}
