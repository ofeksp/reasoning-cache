//! Source gate (D30): one test per rejected construct of the spec, each also showing that
//! `build_function_with` never reaches the builder; bypass attempts; token-vs-text cases;
//! accepted fixtures; limits.

use std::cell::Cell;
use std::path::PathBuf;

use super::*;
use crate::HostError;
use crate::function_build::{BuildJob, Builder, FunctionBuildConfig, build_function_with};

/// A builder that only counts calls. Rejected sources must never reach it.
struct CountingBuilder(Cell<usize>);

impl Builder for CountingBuilder {
    fn build(&self, _: &BuildJob<'_>) -> Result<PathBuf, HostError> {
        self.0.set(self.0.get() + 1);
        Err(HostError::MissingArtifact(PathBuf::new()))
    }
}

fn gate_errors(src: &str) -> Vec<SourceError> {
    match SourceGate::default().check(src) {
        Ok(()) => panic!("expected a rejection of:\n{src}"),
        Err(errors) => errors,
    }
}

/// Asserts that `src` is rejected naming `construct`, and that `build_function_with` returns
/// the same errors without calling the builder or creating any directory.
fn rejects(src: &str, construct: &str) -> Vec<SourceError> {
    let errors = gate_errors(src);
    assert!(
        errors.iter().any(|e| e.construct == construct),
        "`{construct}` not among {errors:#?}"
    );
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let builder = CountingBuilder(Cell::new(0));
    let config = FunctionBuildConfig::new(&cache);
    match build_function_with(src, &SourceGate::default(), &cache, &config, &builder) {
        Err(HostError::SourceRejected(e)) => assert_eq!(e, errors),
        other => panic!("expected SourceRejected, got {other:?}"),
    }
    assert_eq!(builder.0.get(), 0, "a rejected source reached the builder");
    assert!(
        !cache.exists(),
        "a rejected source created {}",
        cache.display()
    );
    errors
}

fn accepts(src: &str) {
    if let Err(errors) = SourceGate::default().check(src) {
        panic!("expected acceptance, got {errors:#?}\nfor:\n{src}");
    }
}

/// `stmts` inside a valid `run`.
fn body(stmts: &str) -> String {
    format!("pub fn run() -> Result<(), String> {{\n    {stmts}\n    Ok(())\n}}\n")
}

// ---- one test per rejected construct (spec) ------------------------------------------------

#[test]
fn rejects_include_str_dotenv() {
    let errors = rejects(
        &body(r#"let _s = include_str!("../../.env");"#),
        "include_str!",
    );
    assert_eq!((errors[0].line, errors[0].column), (2, 14), "{errors:?}");
    assert!(errors[0].reason.contains("D30"), "{errors:?}");
}

#[test]
fn rejects_include_bytes() {
    rejects(&body(r#"let _b = include_bytes!("x");"#), "include_bytes!");
}

#[test]
fn rejects_include() {
    rejects(&body(r#"let _x: u32 = include!("x.rs");"#), "include!");
}

#[test]
fn rejects_env() {
    rejects(&body(r#"let _h = env!("HOME");"#), "env!");
}

#[test]
fn rejects_option_env() {
    rejects(
        &body(r#"let _k = option_env!("ANTHROPIC_API_KEY");"#),
        "option_env!",
    );
}

#[test]
fn rejects_path_attribute_mod() {
    let src = format!("#[path = \"x.rs\"]\nmod m;\n{}", body(""));
    rejects(&src, "#[path]");
    rejects(&src, "mod …;");
}

#[test]
fn rejects_out_of_line_mod() {
    rejects(&format!("mod m;\n{}", body("")), "mod …;");
}

#[test]
fn rejects_doc_include_str() {
    let src = format!("#[doc = include_str!(\"../../.env\")]\n{}", body(""));
    rejects(&src, "#[doc]");
    rejects(&src, "include_str!");
}

#[test]
fn rejects_doc_env() {
    let src = format!("#[doc = env!(\"HOME\")]\n{}", body(""));
    rejects(&src, "#[doc]");
    rejects(&src, "env!");
}

#[test]
fn rejects_include_str_nested_in_allowed_macro() {
    rejects(
        &body(r#"let _s = format!("{}", include_str!("x"));"#),
        "include_str!",
    );
}

#[test]
fn rejects_path_qualified_include_str() {
    rejects(&body(r#"let _s = std::include_str!("x");"#), "include_str!");
}

#[test]
fn rejects_alias_smuggling() {
    let src = format!("use std::include_str as format;\n{}", body(""));
    rejects(&src, "as format");
    rejects(&src, "include_str");
}

#[test]
fn rejects_macro_rules() {
    let src = format!("macro_rules! m {{ () => {{}}; }}\n{}", body(""));
    rejects(&src, "macro_rules!");
}

#[test]
fn rejects_extern_crate() {
    rejects(
        &format!("extern crate alloc;\n{}", body("")),
        "extern crate",
    );
}

#[test]
fn rejects_extern_block() {
    rejects(&format!("extern \"C\" {{}}\n{}", body("")), "extern block");
}

#[test]
fn rejects_link_attribute() {
    let src = format!(
        "#[link(name = \"c\")]\nunsafe extern \"C\" {{}}\n{}",
        body("")
    );
    rejects(&src, "#[link]");
}

#[test]
fn rejects_unsafe_block() {
    rejects(&body("let _x = unsafe { 1 };"), "unsafe block");
}

#[test]
fn rejects_no_std() {
    rejects(&format!("#![no_std]\n{}", body("")), "#![no_std]");
}

#[test]
fn rejects_no_mangle() {
    rejects(
        &format!("#[no_mangle]\npub fn helper() {{}}\n{}", body("")),
        "#[no_mangle]",
    );
}

#[test]
fn rejects_hashmap_with_btreemap_hint() {
    let errors = rejects(
        &body("let mut m = std::collections::HashMap::new(); m.insert(1, 2);"),
        "HashMap",
    );
    let reason = &errors
        .iter()
        .find(|e| e.construct == "HashMap")
        .unwrap()
        .reason;
    assert!(reason.contains("BTreeMap"), "{reason}");
    assert!(reason.contains("wasi:random"), "{reason}");
    rejects(&body("let _s: HashSet<u8> = HashSet::new();"), "HashSet");
}

#[test]
fn every_rejection_is_collected() {
    let src = format!(
        "#![no_std]\nmod m;\n{}",
        body(r#"let _a = env!("A"); let _b = unsafe { 1 }; let _c = HashMap::<u8, u8>::new();"#)
    );
    let constructs: Vec<String> = gate_errors(&src).into_iter().map(|e| e.construct).collect();
    for c in ["#![no_std]", "mod …;", "env!", "unsafe block", "HashMap"] {
        assert!(
            constructs.iter().any(|x| x == c),
            "{c} missing: {constructs:?}"
        );
    }
}

// ---- more rejected constructs -------------------------------------------------------------

#[test]
fn rejects_other_forbidden_identifiers() {
    for (stmt, construct) in [
        ("let _f = file!();", "file!"),
        ("let _l = line!();", "line!"),
        ("let _c = column!();", "column!"),
        ("let _m = module_path!();", "module_path!"),
        ("let _i = concat_idents!(a, b);", "concat_idents!"),
        ("asm!(\"nop\");", "asm!"),
        ("let _r = std::hash::RandomState::new();", "RandomState"),
        // As a plain identifier too ("whatever its position").
        ("let line = 1; let _ = line;", "line"),
        ("let _v = std::env::var(\"X\");", "env"),
    ] {
        rejects(&body(stmt), construct);
    }
    rejects(
        &format!("core::arch::global_asm!(\"\");\n{}", body("")),
        "global_asm!",
    );
}

#[test]
fn rejects_macros_outside_the_allow_list() {
    rejects(&body(r#"println!("x");"#), "println!");
    rejects(&body("let _ = dbg!(1);"), "dbg!");
    rejects(
        &format!("arc_guest::export_function!(run);\n{}", body("")),
        "export_function!",
    );
}

#[test]
fn rejects_other_attributes() {
    for (attr, construct) in [
        ("#[export_name = \"x\"]", "#[export_name]"),
        ("#[link_section = \".x\"]", "#[link_section]"),
        ("#[unsafe(no_mangle)]", "#[unsafe]"),
        ("#[cfg(test)]", "#[cfg]"),
        ("#[test]", "#[test]"),
        ("#[rustfmt::skip]", "#[rustfmt::skip]"),
        ("#[derive(Debug, Foo)]", "#[derive(Foo)]"),
        ("#[derive(serde::Serialize)]", "#[derive(serde::Serialize)]"),
        ("#[doc(hidden)]", "#[doc]"),
        ("#[doc = b\"bytes\"]", "#[doc]"),
    ] {
        rejects(
            &format!("{attr}\npub fn helper() {{}}\n{}", body("")),
            construct,
        );
    }
}

#[test]
fn rejects_unsafe_and_extern_items() {
    for (item, construct) in [
        ("unsafe fn f() {}", "unsafe fn"),
        ("unsafe trait T {}", "unsafe trait"),
        ("struct S; unsafe impl Send for S {}", "unsafe impl"),
        ("extern \"C\" fn f() {}", "extern fn"),
        ("extern fn f() {}", "extern fn"),
        ("type F = extern \"C\" fn();", "extern fn"),
        ("unsafe extern \"C\" { fn f(); }", "unsafe extern"),
    ] {
        rejects(&format!("{item}\n{}", body("")), construct);
    }
}

#[test]
fn rejects_macro_definition() {
    rejects(&format!("macro m() {{}}\n{}", body("")), "macro");
}

#[test]
fn rejects_inner_attributes_anywhere() {
    rejects(
        &format!("mod m {{ #![allow(dead_code)] }}\n{}", body("")),
        "#![allow]",
    );
    // `//!` is an inner `#![doc]` attribute.
    rejects(&format!("//! Module docs.\n{}", body("")), "#![doc]");
}

#[test]
fn rejects_renames_to_allow_listed_macro_names() {
    rejects(
        &format!("use serde_json::to_string as format;\n{}", body("")),
        "as format",
    );
    rejects(
        &format!("use serde_json::{{json as vec}};\n{}", body("")),
        "as vec",
    );
    // An allow-listed name imported from a crate other than std/core/alloc/serde_json.
    rejects(
        &format!("use arc_guest::format;\n{}", body("")),
        "use … format",
    );
}

#[test]
fn rejects_badly_qualified_allowed_macro() {
    rejects(&body(r#"let _ = self::format!("x");"#), "self::format!");
    rejects(
        &body(r#"let _ = std::fmt::format!("x");"#),
        "std::fmt::format!",
    );
}

// ---- bypass attempts ------------------------------------------------------------------------

#[test]
fn bypass_raw_identifier() {
    rejects(&body(r#"let _s = r#include_str!("x");"#), "include_str!");
    rejects(&body(r#"let _s = r#println!("x");"#), "println!");
    rejects(&body("let r#line = 1; let _ = r#line;"), "line");
}

#[test]
fn bypass_unicode_identifiers() {
    // Cyrillic `і` (U+0456) and the Kelvin sign (U+212A, NFC-normalised to `K` by rustc).
    rejects(
        &body("let _s = \u{456}nclude_str!(\"x\");"),
        "non-ASCII identifier",
    );
    rejects(
        &body("let \u{212A} = 1; let _ = \u{212A};"),
        "non-ASCII identifier",
    );
    rejects(
        &body("let _m = Hash\u{39C}ap::<u8, u8>::new();"),
        "non-ASCII identifier",
    );
}

#[test]
fn bypass_cfg_attr() {
    let src = format!(
        "#[cfg_attr(all(), path = \"../../.env\")]\nmod m;\n{}",
        body("")
    );
    rejects(&src, "#[cfg_attr]");
    rejects(&src, "mod …;");
    rejects(
        &format!(
            "#[cfg_attr(all(), no_mangle)]\npub fn f() {{}}\n{}",
            body("")
        ),
        "#[cfg_attr]",
    );
}

#[test]
fn bypass_nested_groups() {
    rejects(
        &body(r#"let _v = vec![[({ ( include_bytes!("x") ) },)]];"#),
        "include_bytes!",
    );
    // Items inside a block inside an allowed macro's arguments: `syn` leaves macro arguments
    // unparsed, so only the token pass sees these.
    let block = r#"let _s = format!("{}", { #[path = "../../.env"] mod m; 1 });"#;
    rejects(&body(block), "#[path]");
    rejects(&body(block), "mod …;");
    rejects(&body("let _v = vec![unsafe { 1 }];"), "unsafe block");
    rejects(
        &body(r#"let _v = json!({ "a": { extern "C" { } 1 } });"#),
        "extern block",
    );
    rejects(
        &body("let _v = vec![{ macro_rules! m { () => {} } 1 }];"),
        "macro_rules!",
    );
    rejects(&body("let _v = vec![{ #![no_std] 1 }];"), "#![no_std]");
    rejects(
        &body(r#"let _s = format!("{}", { use std::fs as format; 1 });"#),
        "as format",
    );
}

#[test]
fn bypass_path_qualified() {
    rejects(
        &body(r#"let _s = ::std::include_str!("x");"#),
        "include_str!",
    );
    rejects(&body(r#"let _s = core::env!("HOME");"#), "env!");
    rejects(
        &body(r#"let _s = ::core::option_env!("HOME");"#),
        "option_env!",
    );
}

#[test]
fn bypass_use_alias_of_env() {
    let src = format!("use std::env as e;\n{}", body(r#"let _h = e!("HOME");"#));
    rejects(&src, "env");
    rejects(&src, "e!");
}

#[test]
fn bypass_doc_non_literal() {
    rejects(
        &format!("#[doc = concat!(\"a\", \"b\")]\n{}", body("")),
        "#[doc]",
    );
    rejects(&format!("#[doc(include = \"x\")]\n{}", body("")), "#[doc]");
}

// ---- token vs text: accepted ---------------------------------------------------------------

#[test]
fn accepts_include_str_text_in_string_literal() {
    accepts(&body(
        r#"arc_guest::narrate("include_str!(\"../../.env\")").map_err(|e| e.to_string())?;"#,
    ));
}

#[test]
fn accepts_include_str_text_in_raw_string() {
    accepts(&body(
        r##"let _s = r#"include_str!("x") env!("HOME") #[path = "y"] mod m;"#;"##,
    ));
}

#[test]
fn accepts_include_str_text_in_comments() {
    accepts(&format!(
        "// include_str!(\"../../.env\") and HashMap\n{}",
        body("/* include_str!(\"x\") unsafe { } */ let _x = 1; // env!(\"HOME\")")
    ));
}

#[test]
fn accepts_doc_comment_sugar() {
    accepts(&format!(
        "/// Reads nothing: include_str!(\"x\") is only text here.\n/** Block doc. */\n{}",
        body("")
    ));
}

#[test]
fn accepts_allowed_macros_bare_and_qualified() {
    accepts(&body(
        r#"let v = vec![1, 2]; let s = format!("{v:?}"); let _t = std::format!("{s}");
    let _u = ::std::format!("x"); let _j = serde_json::json!({"a": [1, 2]});
    let _k = core::stringify!(a b); let _c = concat!("a", 1);
    assert!(matches!(v.len(), 2)); assert_eq!(1, 1); assert_ne!(1, 2);
    debug_assert!(true); debug_assert_eq!(1, 1); debug_assert_ne!(1, 2);
    let mut out = String::new(); use std::fmt::Write as _; write!(out, "a").map_err(|e| e.to_string())?;
    writeln!(out).map_err(|e| e.to_string())?;
    if v.is_empty() { unreachable!(); } if v.len() > 9 { panic!("no"); } if v.len() > 10 { todo!() }"#,
    ));
}

#[test]
fn accepts_not_and_ne_operators() {
    accepts(&body(
        "let x = true; if !x { return Err(String::new()); } let _y = 1 != 2; while !x {} \
         let _z = match !x { true => 1, false => 2 };",
    ));
}

#[test]
fn accepts_allowed_attributes_and_derives() {
    accepts(&format!(
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]\n\
         struct A;\n#[allow(dead_code)]\n#[inline]\n#[must_use]\nfn f() -> u8 {{ 1 }}\n\
         #[doc = \"text\"]\n#[doc = r\"raw\"]\nstruct B;\n{}",
        body("")
    ));
}

#[test]
fn accepts_inline_module() {
    accepts(&format!(
        "mod helpers {{ pub fn two() -> u8 {{ 2 }} }}\n{}",
        body("")
    ));
}

// ---- fixtures -------------------------------------------------------------------------------

/// GSM8K-style functions for slice 05 (`guests/gsm8k/`), plus a serde fixture.
pub(crate) const ACCEPTED_FIXTURES: [(&str, &str); 4] = [
    (
        "gsm8k/entry.rs",
        include_str!("../../../../guests/gsm8k/entry.rs"),
    ),
    (
        "gsm8k/multiply.rs",
        include_str!("../../../../guests/gsm8k/multiply.rs"),
    ),
    (
        "gsm8k/add.rs",
        include_str!("../../../../guests/gsm8k/add.rs"),
    ),
    (
        "serde_json_btreemap.rs",
        include_str!("../tests/fixtures/serde_json_btreemap.rs"),
    ),
];

#[test]
fn accepts_fixtures() {
    for (name, src) in ACCEPTED_FIXTURES {
        if let Err(errors) = SourceGate::default().check(src) {
            panic!("{name} rejected: {errors:#?}");
        }
    }
}

// ---- limits ---------------------------------------------------------------------------------

#[test]
fn rejects_oversized_source() {
    let gate = SourceGate::default();
    let fill = |n: usize| format!("{}{}", body(""), " ".repeat(n));
    let base = body("").len();
    gate.check(&fill(256 * 1024 - base)).unwrap();
    let errors = gate.check(&fill(256 * 1024 - base + 1)).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].construct, "source size");
}

#[test]
fn nesting_depth_limit() {
    let nested = |n: usize| body(&format!("let _x = {}1{};", "(".repeat(n), ")".repeat(n)));
    // `run`'s parameter list and body are groups, so 127 more parentheses make 128 levels.
    accepts(&nested(127));
    let errors = rejects(&nested(128), "nesting depth");
    assert_eq!(errors.len(), 1, "{errors:#?}");
}

#[test]
fn deep_bracket_nesting_does_not_overflow() {
    // Within the size cap, so the walk itself (not the size check) refuses it.
    let n = 100_000;
    let src = body(&format!("let _x = {}1{};", "[".repeat(n), "]".repeat(n)));
    assert!(src.len() <= SourceGate::default().max_source_bytes());
    let errors = gate_errors(&src);
    assert_eq!(errors.len(), 1, "{errors:#?}");
    assert_eq!(errors[0].construct, "nesting depth");
}

/// Constructs that make `syn` recurse without brackets, at the largest size the gate accepts
/// and just past it. The accepted case must parse without overflowing the gate's stack (in a
/// debug build, where `syn`'s frames are largest).
#[test]
fn unbracketed_nesting_is_bounded_without_overflow() {
    type Case = (&'static str, fn(usize) -> String);
    let gate = SourceGate::default();
    let cases: [Case; 15] = [
        ("fn pointer returns", |n| {
            format!("type T = {}u8;", "fn() -> ".repeat(n))
        }),
        ("dyn Fn returns", |n| {
            format!("type T = {}u8;", "&dyn Fn() -> ".repeat(n))
        }),
        ("qualified self", |n| {
            format!("type T = {}u8{};", "<".repeat(n), " as A>::B".repeat(n))
        }),
        ("pointer types", |n| {
            format!("type T = {}u8;", "*const ".repeat(n))
        }),
        ("ref patterns", |n| {
            format!("fn f(x: u8) {{ let {}_y = x; }}", "& ".repeat(n))
        }),
        ("return", |n| {
            format!("fn f() {{ {}1; }}", "return ".repeat(n))
        }),
        ("move closures", |n| {
            format!("fn f() {{ let _c = {}1; }}", "move || ".repeat(n))
        }),
        ("not", |n| {
            format!("fn f(x: bool) -> bool {{ {}x }}", "!".repeat(n))
        }),
        ("neg", |n| {
            format!("fn f(x: i8) -> i8 {{ {}x }}", "- ".repeat(n))
        }),
        ("refs", |n| {
            format!("fn f(x: u8) {{ let _y = {}x; }}", "& ".repeat(n))
        }),
        ("type refs", |n| {
            format!("fn f(_x: {}u8) {{}}", "& ".repeat(n))
        }),
        ("assign", |n| format!("fn f() {{ {}1; }}", "a = ".repeat(n))),
        ("generics", |n| {
            format!("type T = {}u8{};", "A<".repeat(n), ">".repeat(n))
        }),
        ("generics with commas", |n| {
            format!("type T = {}u8{};", "A<u8, ".repeat(n), ">".repeat(n))
        }),
        ("closures", |n| {
            format!("fn f() {{ let _c = {}1; }}", "|a, b| ".repeat(n))
        }),
    ];
    for (name, make) in cases {
        // The largest repetition the gate accepts (the limit counts tokens, not repeats).
        let n = (1..=1100)
            .rev()
            .find(|&n| gate.check(&make(n)).is_ok())
            .unwrap_or_else(|| panic!("{name}: nothing accepted"));
        assert!(n >= 100, "{name}: only {n} accepted");
        let errors = gate.check(&make(n + 1)).unwrap_err();
        assert!(
            errors.iter().any(|e| e.construct == "expression nesting"),
            "{name}: {errors:#?}"
        );
    }
    // Full-size files (~60 000 to 262 000 levels) are rejected before `syn` sees them; a `>`
    // of `->` must not end the run.
    for src in [
        format!("type T = {}u8;", "fn() -> ".repeat(30_000)),
        format!("type T = {}u8;", "&dyn Fn() -> ".repeat(20_000)),
    ] {
        let errors = gate.check(&src).unwrap_err();
        assert_eq!(errors[0].construct, "expression nesting");
    }
    let errors = gate
        .check(&format!("fn f() {{ {}x }}", "!".repeat(250_000)))
        .unwrap_err();
    assert_eq!(errors[0].construct, "expression nesting");
}

#[test]
fn long_comma_lists_are_accepted() {
    let items: Vec<String> = (0..5000).map(|i| i.to_string()).collect();
    accepts(&body(&format!("let _v = vec![{}];", items.join(", "))));
    let keys: Vec<String> = (0..2000).map(|i| format!("\"k{i}\": {i}")).collect();
    accepts(&body(&format!(
        "let _j = serde_json::json!({{ {} }});",
        keys.join(", ")
    )));
}

#[test]
fn syntax_errors_are_rejected() {
    rejects(&body("let x = ;"), "syntax error");
    rejects("fn f() { \"unterminated }", "syntax error");
}

#[test]
fn errors_are_sorted_and_deduplicated() {
    let src = format!("#[no_mangle]\n#[no_mangle]\npub fn f() {{}}\n{}", body(""));
    let errors = gate_errors(&src);
    // The token and AST passes both see each attribute; each is reported once.
    assert_eq!(errors.len(), 2, "{errors:#?}");
    assert!(errors[0] < errors[1]);
    assert_eq!(
        errors[0].to_string(),
        format!("1:1: `#[no_mangle]`: {}", errors[0].reason)
    );
}

#[test]
fn gate_lists_are_data() {
    let gate = SourceGate::default();
    let src = body(r#"println!("x");"#);
    assert!(gate.check(&src).is_err());
    let gate = gate.with_macro("println").unwrap();
    assert!(gate.macros().contains("println"));
    gate.check(&src).unwrap();
    let gate = gate.with_forbidden("helper");
    let errors = gate.check(&format!("fn helper() {{}}\n{src}")).unwrap_err();
    assert_eq!(errors[0].construct, "helper");
    // A name forbidden later still wins over an earlier allow-list entry.
    let gate = SourceGate::default()
        .with_macro("dbg")
        .unwrap()
        .with_forbidden("dbg");
    let errors = gate.check(&body("let _x = dbg!(1);")).unwrap_err();
    assert_eq!(errors[0].construct, "dbg!");
    // Limits can only be lowered.
    let gate = SourceGate::default().with_lower_limits(usize::MAX, 4, usize::MAX);
    assert_eq!(
        (gate.max_source_bytes(), gate.max_depth(), gate.max_run()),
        (256 * 1024, 4, 1024)
    );
    let errors = gate.check(&body("let _x = ((((1))));")).unwrap_err();
    assert_eq!(errors[0].construct, "nesting depth");
    let gate = SourceGate::default()
        .with_derive("Foo")
        .unwrap()
        .with_attribute("track_caller")
        .unwrap();
    assert!(gate.derives().contains("Foo") && gate.attributes().contains("track_caller"));
    assert!(gate.macro_crates().contains("serde_json"));
    assert!(gate.forbidden().contains("HashMap"));
}

/// The extension methods refuse names that are never safe (security round 2, L-C), and a
/// refused extension leaves the gate rejecting the construct.
#[test]
fn unsafe_extensions_are_refused() {
    let gate = SourceGate::default();
    for name in [
        "cfg_attr",
        "cfg",
        "path",
        "link",
        "link_name",
        "link_section",
        "no_mangle",
        "export_name",
        "unsafe",
        "used",
        "naked",
        "doc",
        "derive",
        "include_str",
        "env",
        "HashMap",
        "a::b",
        "r#path",
        "\u{456}nline",
        "",
    ] {
        let err = gate.clone().with_attribute(name).unwrap_err();
        assert_eq!(err.kind, "attribute", "{name}");
    }
    for name in [
        "include_str",
        "include",
        "include_bytes",
        "env",
        "option_env",
        "concat_idents",
        "asm",
        "global_asm",
        "file",
        "macro_rules",
        "std::include_str",
        "",
    ] {
        let err = gate.clone().with_macro(name).unwrap_err();
        assert_eq!(err.kind, "macro", "{name}");
    }
    for name in ["HashMap", "RandomState", "serde::Serialize", "1x"] {
        assert_eq!(gate.clone().with_derive(name).unwrap_err().kind, "derive");
    }
    let err = gate.clone().with_attribute("cfg_attr").unwrap_err();
    assert!(err.to_string().contains("cfg_attr"), "{err}");
    // The default gate still rejects what a refused extension would have allowed.
    let src = format!("#[cfg_attr(all(), path = \"x\")]\nmod m {{}}\n{}", body(""));
    rejects(&src, "#[cfg_attr]");
}

/// `SourceRejected` lists at most 20 errors in its text (it goes into B's prompt).
#[test]
fn rejection_text_is_capped() {
    let src = body(&r#"let _a = env!("A");"#.repeat(500));
    let errors = gate_errors(&src);
    assert_eq!(errors.len(), 500);
    let text = HostError::SourceRejected(errors).to_string();
    assert!(
        text.ends_with("; … and 480 more"),
        "{}",
        &text[text.len() - 60..]
    );
    assert!(text.len() < 20 * 200, "{}", text.len());
}

/// A long `match` with guards (`x if x < N => …`) is ordinary code, not deep nesting.
#[test]
fn long_guarded_match_is_accepted() {
    let arms: String = (0..150)
        .map(|n| format!("        x if x < {n} => {n},\n"))
        .collect::<Vec<_>>()
        .concat();
    accepts(&format!(
        "fn bucket(n: i64) -> i64 {{\n    match n {{\n{arms}        _ => -1,\n    }}\n}}\n{}",
        body("")
    ));
    let arms: String = (0..400)
        .map(|n| format!("        {n} | -{n} => {n},\n"))
        .collect::<Vec<_>>()
        .concat();
    accepts(&format!(
        "fn same(n: i64) -> i64 {{\n    match n {{\n{arms}        _ => -1,\n    }}\n}}\n{}",
        body("")
    ));
}

/// Each pass enforces the `#[doc]` string-literal rule (and the other attribute and keyword
/// rules) on its own, so weakening either pass alone fails this test.
#[test]
fn each_pass_rejects_on_its_own() {
    let gate = SourceGate::default();
    let cases = [
        ("#[doc = b\"bytes\"]\nfn f() {}", "#[doc]"),
        ("#[doc = c\"c\"]\nfn f() {}", "#[doc]"),
        ("#[doc = 1]\nfn f() {}", "#[doc]"),
        ("#[doc = concat!(\"a\")]\nfn f() {}", "#[doc]"),
        ("#[doc(hidden)]\nfn f() {}", "#[doc]"),
        ("#[path = \"x\"]\nmod m {}", "#[path]"),
        ("#[derive(Foo)]\nstruct S;", "#[derive(Foo)]"),
        ("mod m;", "mod …;"),
        ("extern crate alloc;", "extern crate"),
        ("extern \"C\" {}", "extern block"),
        ("fn f() { let _x = unsafe { 1 }; }", "unsafe block"),
        ("unsafe fn f() {}", "unsafe fn"),
        ("macro_rules! m { () => {} }", "macro_rules!"),
        ("use std::fs as format;", "as format"),
        ("mod m { #![allow(x)] }", "#![allow]"),
    ];
    for (src, construct) in cases {
        for (pass, errors) in [
            ("token", gate.token_pass_only(src)),
            ("ast", gate.ast_pass_only(src)),
        ] {
            assert!(
                errors.iter().any(|e| e.construct == construct),
                "{pass} pass misses `{construct}` in {src:?}: {errors:#?}"
            );
        }
    }
    for src in [
        "#[doc = \"text\"]\nfn f() {}",
        "#[doc = r#\"raw\"#]\nfn f() {}",
        "/// sugar\nfn f() {}",
    ] {
        assert_eq!(gate.token_pass_only(src), [], "{src}");
        assert_eq!(gate.ast_pass_only(src), [], "{src}");
    }
}

mod allow;
