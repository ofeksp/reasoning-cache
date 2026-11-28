//! Phase 5's SDK reference against its sources (M5/11 A2) and the stated narration rule (A4).

use std::collections::BTreeMap;
use std::path::Path;

use super::*;
use crate::BuilderConfig;
use crate::test_support::reference_blocks;

fn read(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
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

/// The WIT's type aliases (`type json = string;`), alias -> aliased type, read from the WIT
/// itself so that a changed alias changes the mapped Rust type.
fn wit_aliases(wit: &str) -> BTreeMap<&str, &str> {
    wit.lines()
        .filter_map(|l| l.trim().strip_prefix("type ")?.strip_suffix(';'))
        .filter_map(|l| l.split_once(" = "))
        .map(|(a, t)| (a.trim(), t.trim()))
        .collect()
}

/// The Rust type wit-bindgen generates for the WIT type `ty` of `arc-cache.wit`'s `host`
/// interface (an alias in `aliases` is resolved first; a `string` parameter is borrowed).
/// Panics on a type this mapping does not know, so a new one cannot pass unmapped.
fn rust_type(ty: &str, param: bool, aliases: &BTreeMap<&str, &str>) -> String {
    let ty = ty.trim();
    if let Some(aliased) = aliases.get(ty) {
        return rust_type(aliased, param, aliases);
    }
    let generic = |name: &str| {
        ty.strip_prefix(name)
            .and_then(|r| r.strip_prefix('<'))
            .and_then(|r| r.strip_suffix('>'))
    };
    if let Some(inner) = generic("option") {
        return format!("Option<{}>", rust_type(inner, false, aliases));
    }
    if let Some(inner) = generic("result") {
        let args: Vec<String> = split_top(inner)
            .into_iter()
            .map(|a| {
                if a == "_" {
                    "()".to_owned()
                } else {
                    rust_type(a, false, aliases)
                }
            })
            .collect();
        return format!("Result<{}>", args.join(", "));
    }
    match ty {
        "string" if param => "&str".to_owned(),
        "string" => "String".to_owned(),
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
    // Aliases in the `host` interface's scope only (Codex r3 #4).
    let host = wit_block(wit, "interface host {");
    let aliases = wit_aliases(&host);
    // The mapping below relies on `json` being an alias of `string` (JSON text, D26).
    assert_eq!(aliases.get("json"), Some(&"string"), "{aliases:?}");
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
                    rust_type(pt, true, &aliases)
                ));
            }
            let ret = rust_type(ret, false, &aliases);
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
                rust_type(t, false, &aliases)
            )
        })
        .collect();
    let cases: Vec<String> = split_top(&wit_block(wit, "variant host-error {"))
        .into_iter()
        .map(|c| {
            let (n, t) = c.split_once('(').unwrap();
            let t = t.strip_suffix(')').unwrap();
            format!("{}({})", camel(n.trim()), rust_type(t, false, &aliases))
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
    let mut stated = rust_items(reference_blocks().0);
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
    ] {
        assert!(!system.contains(absent), "{absent} in the Phase 5 prompt");
    }
    // No `host::` path but `Loaded`'s, which is a type, not a primitive (Codex r3 #3).
    let others = system.replace("arc_guest::host::Loaded", "");
    assert!(
        !others.contains("host::"),
        "a host:: path in the Phase 5 prompt"
    );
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
        "Each call site counts once",
        "`narrate(\"\")` does not count",
        "`else if`",
        "each `match` arm after the first",
        "not through `use arc_guest::*`",
    ] {
        assert!(system.contains(needle), "{needle} not in: {system}");
    }
}

/// A file with `points` decision points (`if`s) and `sites` narrate call sites written
/// `call(..)` in `run`, after the file-level lines `head` (its imports and items).
fn rule_source(head: &str, points: usize, sites: usize, call: &str) -> String {
    let ifs = (0..points).map(|i| format!("    if x > {i} {{ x += 1; }}\n"));
    let calls = (0..sites).map(|i| format!("    {call}(\"step {i}\")?;\n"));
    let body: String = ifs.chain(calls).collect();
    format!(
        "{head}\n\npub fn run() -> Result<(), String> {{\n    let mut x = 0_i64;\n{body}    \
         let _ = x;\n    Ok(())\n}}\n"
    )
}

/// Whether `narration::check` passes `source` under `branches_per_narration = n`.
fn passes(source: &str, n: usize) -> bool {
    let cfg = BuilderConfig {
        branches_per_narration: n,
        ..BuilderConfig::default()
    };
    crate::narration::check(source, &cfg).unwrap().is_empty()
}

/// A4 (tests review m1): the number the rule states for 6 decision points is the one
/// `narration::check` enforces under the same `branches_per_narration`: that many sites pass,
/// one fewer fails. Ties the stated rule to the check, not to the prompt's own formula.
#[test]
fn stated_example_matches_the_check() {
    for n in [1_usize, 2, 3, 4, 7] {
        let rule = narration_rule(n);
        let tail = rule
            .split("6 decision points need at least ")
            .nth(1)
            .unwrap_or_else(|| panic!("no worked count in: {rule}"));
        let need: usize = tail.split(' ').next().unwrap().parse().unwrap();
        let head = "use arc_guest::narrate;";
        assert!(passes(&rule_source(head, 6, need, "narrate"), n), "n = {n}");
        assert!(
            !passes(&rule_source(head, 6, need - 1, "narrate"), n),
            "n = {n}"
        );
    }
}

/// A4 (Codex r1 #3, spec m1): the rule states that any glob import other than
/// `arc_guest`'s stops a bare `narrate` from counting, and that a file binding `arc_guest`
/// itself counts no call; the check agrees on each case the rule names.
#[test]
fn stated_import_rules_match_the_check() {
    let rule = narration_rule(2);
    for needle in [
        "has any other glob import (such as `use std::collections::*;`)",
        "binds the name `arc_guest` itself (an item, or a `use` of another crate's name `as arc_guest`)",
    ] {
        assert!(rule.contains(needle), "{needle:?} not in: {rule}");
    }
    let (bare, sdk) = ("use arc_guest::narrate;", "use arc_guest;");
    // Baselines: one site passes with no decision point, by the bare name and by the path.
    assert!(passes(&rule_source(bare, 0, 1, "narrate"), 2));
    assert!(passes(&rule_source(sdk, 0, 1, "arc_guest::narrate"), 2));
    let sdk_glob = "use arc_guest::*;\nuse arc_guest::narrate;";
    assert!(passes(&rule_source(sdk_glob, 0, 1, "narrate"), 2));
    // Another glob import: the bare calls do not count; the SDK path still does.
    let glob = "use std::collections::*;";
    let bare_glob = rule_source(&format!("{bare}\n{glob}"), 0, 1, "narrate");
    assert!(!passes(&bare_glob, 2), "{bare_glob}");
    let path_glob = rule_source(&format!("{glob}\n{sdk}"), 0, 1, "arc_guest::narrate");
    assert!(passes(&path_glob, 2), "{path_glob}");
    // The file binds `arc_guest`: no call counts, in either form.
    for binding in [
        "mod arc_guest { pub fn narrate(_: &str) -> Result<(), String> { Ok(()) } }",
        "use serde_json as arc_guest;",
    ] {
        let path = rule_source(&format!("{sdk}\n{binding}"), 0, 1, "arc_guest::narrate");
        assert!(!passes(&path, 2), "{path}");
        let bare = rule_source(&format!("{bare}\n{binding}"), 0, 1, "narrate");
        assert!(!passes(&bare, 2), "{bare}");
    }
}

/// Prompt text, whitespace runs folded to one space (the constants wrap lines).
fn folded(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The precision rule both Phase 4 and Phase 5 state (M5/14 P1, P2; D73).
const PRECISION_RULE: [&str; 2] = [
    "No function rounds or truncates an intermediate value",
    "only the root may round, only its final answer, and only when the question asks for a \
     precision (decimal places, nearest unit) or the answer must be a whole number",
];

/// M5/14 P1 (D73): Phase 4 states the precision rule.
#[test]
fn p1_planning_states_the_precision_rule() {
    let text = folded(&structured_system(PLANNING));
    for needle in PRECISION_RULE {
        assert!(text.contains(needle), "{needle:?} not in: {text}");
    }
}

/// M5/14 P2 (D73): Phase 5 states the same rule, full precision (no rounding to S's display),
/// and the static precision check up front: what it refuses and that a refused file is not run.
#[test]
fn p2_implement_states_the_precision_rule_and_check() {
    let text = folded(&implement_system(2));
    for needle in PRECISION_RULE.into_iter().chain([
        "Compute at full precision: never round to cents or to a number of decimals to match how \
         S displayed a value",
        "Precision rule (checked before the function runs; a file that fails it is not run)",
        "rounding in any form, anywhere in the file",
        "by whatever means",
        "A file too large or too intricate to check fully is refused too",
        "stage \"precision\"",
    ]) {
        assert!(text.contains(needle), "{needle:?} not in: {text}");
    }
    // Round-1 amendment (security m3): the rule is stated generally, never as the check's list
    // of patterns, which would steer B toward the unlisted forms.
    let rule = folded(super::PRECISION_RULE);
    for pattern in [
        "round_ties_even",
        "floor",
        "trunc",
        "{:.2}",
        "power of ten",
        "rem_euclid",
    ] {
        assert!(!rule.contains(pattern), "{pattern:?} listed in: {rule}");
    }
}

/// M5/14 P5 (D73): J's one-way agreement rule for an output more precise than S's shown value.
#[test]
fn p5_judge_states_the_precision_agreement_rule() {
    let text = folded(&judge_system());
    for needle in [
        "S's value has a nonzero digit after the decimal point",
        "the output has more decimal places than S's value",
        "rounding the output to S's decimal places (half up or half to even) gives S's value \
         numerically",
        "Any other difference is a disagreement",
        "fewer decimal places than S's value never agrees by this rule",
        // Round-1 amendment (security m1): J recomputes the step at full precision.
        "and the output equals the value the step gives at full precision when you recompute it \
         from the inputs S used",
        // Round-1 amendment (Codex r1 B1): the host's flag, not J's guess, ends the exception.
        "\"question_states_precision\": true",
        // Codex r2a 3: the flag covers the phrase rule's wordings only; J still applies the
        // rule to any wording the transcript shows.
        "or the transcript shows that the problem asks for the final answer at a precision \
         (decimal places, nearest unit, any wording)",
        // Round-2 amendment (Codex r2 B1, triage row 1): the precision clauses are the root's
        // only, by the host's root flag; a helper keeps the exception.
        "\"root\": true when the function is the root (its output is the final answer to the \
         problem) and false for a helper step",
        "These precision clauses apply only when \"root\" is true",
        "the exception does not apply to the root's answer: it must equal S's rounded value",
        "When \"root\" is false the function is a helper: its outputs are intermediate values, \
         kept at full precision, and the exception applies to them whatever the problem asks of \
         the final answer",
    ] {
        assert!(text.contains(needle), "{needle:?} not in: {text}");
    }
}
