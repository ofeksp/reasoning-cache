// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use std::path::Path;

use super::*;

/// The problems of a check that ran (host faults fail the test).
fn check(src: &str, c: &BuilderConfig) -> Vec<String> {
    super::check(src, c).unwrap()
}

const IMPORT: &str = "use arc_guest::{load, narrate, store};\n";

fn problems(src: &str) -> Vec<String> {
    check(src, &BuilderConfig::default())
}

#[track_caller]
fn passes(src: &str) {
    assert_eq!(problems(src), Vec::<String>::new(), "{src}");
}

#[track_caller]
fn fails(src: &str, needle: &str) {
    let p = problems(src);
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].contains(needle), "{p:?} lacks {needle:?}\n{src}");
}

/// The decision points counted in `body` (the body of `run`, with one narrate call added):
/// read from the problem the check reports with `branches_per_narration` 1.
fn decisions(body: &str) -> usize {
    let src = format!("{IMPORT}pub fn run() {{ narrate(\"n\"); {body} }}");
    let mut c = BuilderConfig::default();
    c.branches_per_narration = 1;
    let p = check(&src, &c);
    if p.is_empty() {
        return 0;
    }
    assert_eq!(p.len(), 1, "{p:?}");
    let rest = p[0].strip_prefix("1 narrate call(s) for ").expect(&p[0]);
    rest.split(' ').next().unwrap().parse().unwrap()
}

#[test]
fn gsm8k_guests_pass() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../guests/gsm8k");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "rs") {
            let src = std::fs::read_to_string(&path).unwrap();
            assert_eq!(problems(&src), Vec::<String>::new(), "{}", path.display());
            seen += 1;
        }
    }
    assert_eq!(seen, 3);
}

#[test]
fn no_run_is_a_problem() {
    fails(
        &format!("{IMPORT}pub fn main() {{ narrate(\"x\"); }}"),
        "no `fn run`",
    );
    // A method named `run` is not the entry function.
    fails(
        &format!("{IMPORT}struct S; impl S {{ fn run() {{ narrate(\"x\"); }} }}"),
        "no `fn run`",
    );
}

#[test]
fn parse_error_names_the_line() {
    fails(
        &format!("{IMPORT}\npub fn run() {{\n    let x = ;\n}}"),
        "parse error at line 4",
    );
}

#[test]
fn no_narrate_at_all() {
    fails(
        &format!("{IMPORT}pub fn run() {{ store(\"a\", 1); }}"),
        "no narrate call reachable from `run`",
    );
}

#[test]
fn narrate_only_in_unreachable_function() {
    fails(
        &format!("{IMPORT}fn unused() {{ narrate(\"x\"); }}\npub fn run() {{ store(); }}"),
        "no narrate call reachable",
    );
}

#[test]
fn narrate_through_method_or_other_crate_does_not_count() {
    for call in [
        "logger.narrate(\"x\");",
        "other::narrate(\"x\");",
        "arc_guest::other::narrate(\"x\");",
        "Self::narrate(\"x\");",
    ] {
        fails(
            &format!("{IMPORT}pub fn run() {{ {call} }}"),
            "no narrate call reachable",
        );
    }
    // A bare `narrate` imported from elsewhere, or not imported at all.
    for import in [
        "use other::narrate;\nuse arc_guest::{load, store};",
        "use arc_guest::{load, store};",
        "use arc_guest::*;",
    ] {
        fails(
            &format!("{import}\npub fn run() {{ narrate(\"x\"); }}"),
            "no narrate call reachable",
        );
    }
    // A method of the file reached only as a method is ignored, even if it narrates.
    fails(
        &format!(
            "{IMPORT}struct S; impl S {{ fn go(&self) {{ narrate(\"x\"); }} }}\n\
             pub fn run() {{ S.go(); }}"
        ),
        "no narrate call reachable",
    );
}

#[test]
fn imported_narrate_counts_in_both_forms() {
    for import in [
        "use arc_guest::narrate;",
        "use arc_guest::{Error, narrate};",
    ] {
        passes(&format!("{import}\npub fn run() {{ narrate(\"x\"); }}"));
    }
}

#[test]
fn local_narrate_shadows_the_sdk() {
    for local in [
        "fn narrate(_: &str) {}",
        "const narrate: fn(&str) = |_| {};",
        "struct narrate(&'static str);",
    ] {
        fails(
            &format!("{IMPORT}{local}\npub fn run() {{ narrate(\"x\"); }}"),
            "no narrate call reachable",
        );
    }
    // The qualified path still reaches the SDK.
    passes(&format!(
        "{IMPORT}fn narrate(_: &str) {{}}\npub fn run() {{ arc_guest::narrate(\"x\"); }}"
    ));
}

#[test]
fn empty_narration_does_not_count() {
    fails(
        &format!("{IMPORT}pub fn run() {{ narrate(\"\"); arc_guest::narrate(\"\"); }}"),
        "no narrate call reachable",
    );
    passes(&format!("{IMPORT}pub fn run() {{ narrate(\" \"); }}"));
}

#[test]
fn qualified_narrate_counts_without_import() {
    passes("pub fn run() { arc_guest::narrate(\"x\"); }");
    passes("pub fn run() { ::arc_guest::narrate(&format!(\"{}\", 1)); }");
}

#[test]
fn narrate_in_transitive_helper_counts() {
    passes(&format!(
        "{IMPORT}fn c() {{ narrate(\"x\"); }}\nfn b() {{ c(); }}\n\
         fn a() -> u8 {{ b(); 1 }}\npub fn run() {{ let _ = a(); }}"
    ));
    // Recursion and mutual calls terminate.
    passes(&format!(
        "{IMPORT}fn a() {{ b(); narrate(\"x\"); }}\nfn b() {{ a(); b(); }}\n\
         pub fn run() {{ a(); run(); }}"
    ));
}

#[test]
fn narrate_in_closure_counts() {
    passes(&format!(
        "{IMPORT}pub fn run() {{ let f = |x: u8| {{ narrate(\"x\"); x }}; f(1); }}"
    ));
}

#[test]
fn each_call_site_counts_once() {
    // A narrate in a loop body is one site for one decision point: 1 >= 1 + 1/2.
    passes(&format!(
        "{IMPORT}pub fn run() {{ for _ in 0..9 {{ narrate(\"x\"); }} }}"
    ));
    // A helper called twice holds one site; two `if`s need 2.
    fails(
        &format!(
            "{IMPORT}fn h() {{ narrate(\"x\"); }}\n\
             pub fn run() {{ if a {{ h(); }} if b {{ h(); }} }}"
        ),
        "1 narrate call(s) for 2 decision points; at least 2 needed",
    );
}

#[test]
fn decision_points_are_counted_per_construct() {
    assert_eq!(decisions(""), 0);
    assert_eq!(decisions("if a { x(); }"), 1);
    assert_eq!(decisions("if a { x(); } else { y(); }"), 1);
    assert_eq!(
        decisions("if a { } else if b { } else if c { } else { }"),
        3
    );
    assert_eq!(decisions("if let Some(v) = o { v(); }"), 1);
    assert_eq!(decisions("match x { _ => {} }"), 0);
    assert_eq!(decisions("match x { 1 => {}, 2 => {}, _ => {} }"), 2);
    assert_eq!(decisions("while a { }"), 1);
    assert_eq!(decisions("while let Some(v) = it.next() { v(); }"), 1);
    assert_eq!(decisions("for i in 0..3 { }"), 1);
    assert_eq!(decisions("loop { break; }"), 1);
    // Nested constructs and constructs inside closures count.
    assert_eq!(decisions("for i in v { if i { } }"), 2);
    assert_eq!(decisions("let f = || if a { 1 } else { 2 };"), 1);
    // `?`, `&&`, `||` and closures do not.
    assert_eq!(decisions("let _ = (a()? && b) || c; let g = |x| x;"), 0);
    // Constructs in a reachable helper count.
    let src = format!("{IMPORT}fn h() {{ if a {{}} }}\npub fn run() {{ narrate(\"n\"); h(); }}");
    let mut c = BuilderConfig::default();
    c.branches_per_narration = 1;
    assert_eq!(
        check(&src, &c),
        vec!["1 narrate call(s) for 1 decision points; at least 2 needed".to_owned()]
    );
}

/// `run` with `sites` narrate calls and 4 decision points (one of each loop kind).
fn four_points(sites: usize) -> String {
    let narrates = "narrate(\"x\"); ".repeat(sites);
    format!(
        "{IMPORT}pub fn run() {{ {narrates} while a {{}} while let Some(_) = b {{}} \
         for _ in c {{}} loop {{ break; }} }}"
    )
}

#[test]
fn threshold_is_one_plus_points_over_branches() {
    // Default 2: 4 points need 1 + 4/2 = 3.
    passes(&four_points(3));
    fails(
        &four_points(2),
        "2 narrate call(s) for 4 decision points; at least 3 needed",
    );
    // 5 points still need 3 (integer division), 6 need 4.
    let five = format!(
        "{IMPORT}pub fn run() {{ narrate(\"a\"); narrate(\"b\"); narrate(\"c\"); if a {{}} else if b {{}} match x {{ 1 => {{}}, 2 => {{}}, _ => {{}} }} for _ in v {{}} }}"
    );
    passes(&five);
    let six = five.replace("for _ in v {}", "for _ in v {} loop { break; }");
    fails(
        &six,
        "3 narrate call(s) for 6 decision points; at least 4 needed",
    );
}

#[test]
fn branches_per_narration_is_honoured() {
    let mut c = BuilderConfig::default();
    c.branches_per_narration = 4;
    assert_eq!(check(&four_points(2), &c), Vec::<String>::new());
    c.branches_per_narration = 1;
    assert_eq!(
        check(&four_points(4), &c),
        vec!["4 narrate call(s) for 4 decision points; at least 5 needed".to_owned()]
    );
    assert_eq!(check(&four_points(5), &c), Vec::<String>::new());
}

#[test]
fn deeply_nested_source_is_rejected_without_parsing() {
    let n = 100_000;
    let src = format!(
        "{IMPORT}pub fn run() {{ narrate(\"x\"); let _x = {}1{}; }}",
        "(".repeat(n),
        ")".repeat(n)
    );
    fails(&src, "nest deeper than 128");
    // The configured depth is honoured; `run`'s body and `narrate(..)` are two levels.
    let at = |depth: usize| {
        format!(
            "{IMPORT}pub fn run() {{ narrate(\"x\"); let _x = {}1{}; }}",
            "(".repeat(depth - 1),
            ")".repeat(depth - 1)
        )
    };
    let mut c = BuilderConfig::default();
    c.max_narration_source_depth = 5;
    assert_eq!(check(&at(5), &c), Vec::<String>::new());
    let p = check(&at(6), &c);
    assert!(p[0].contains("nest deeper than 5"), "{p:?}");
}

/// quality/07 item 2: narration's run limit through the shared walk is the D30 ceiling, 1024
/// tokens, with this check's own message. `pub fn run () {}` is five tokens and `let _x =` three
/// more before the `-`s; `1` and `;` end the run.
#[test]
fn run_limit_is_the_ceiling_with_narrations_message() {
    let src = |n: usize| {
        format!(
            "{IMPORT}pub fn run() {{ narrate(\"x\"); let _x = {}1; }}",
            "-".repeat(n)
        )
    };
    passes(&src(1024 - 10));
    assert_eq!(
        problems(&src(1024 - 9)),
        ["more than 1024 tokens nest without a `;`: split the expression into statements"]
    );
}

#[test]
fn long_unbracketed_chain_is_rejected_without_overflow() {
    // `syn` recurses once per prefix operator; no brackets are involved.
    for op in ["-", "!", "&", "*"] {
        let src = format!(
            "{IMPORT}pub fn run() {{ narrate(\"x\"); let _x = {}1; }}",
            op.repeat(200_000)
        );
        fails(&src, "tokens nest without");
    }
}

#[test]
fn oversized_source_is_rejected() {
    let mut c = BuilderConfig::default();
    let src = format!("{IMPORT}pub fn run() {{ narrate(\"x\"); }}");
    c.max_narration_source_bytes = src.len();
    assert_eq!(check(&src, &c), Vec::<String>::new());
    c.max_narration_source_bytes = src.len() - 1;
    let p = check(&src, &c);
    assert_eq!(p.len(), 1);
    assert!(p[0].contains(&format!("{} bytes", src.len())), "{p:?}");
    // The default cap: one byte over 256 KiB of comment.
    let big = format!("{src}//{}", "x".repeat(256 * 1024));
    assert!(problems(&big)[0].contains("over the cap of 262144"));
}

#[test]
fn comma_in_closure_params_or_generics_does_not_reset_the_run() {
    // `syn` recurses once per closure / generic level; the commas must not end the run.
    let closures = format!(
        "{IMPORT}pub fn run() {{ narrate(\"x\"); let _f = {}1; }}",
        "|a, b| ".repeat(30_000)
    );
    assert!(closures.len() < BuilderConfig::default().max_narration_source_bytes);
    fails(&closures, "tokens nest without");
    let generics = format!(
        "{IMPORT}pub fn run() {{ narrate(\"x\"); let _x: {}u8{}; }}",
        "A<B, ".repeat(30_000),
        ">".repeat(30_000)
    );
    assert!(generics.len() < BuilderConfig::default().max_narration_source_bytes);
    fails(&generics, "tokens nest without");
}

#[test]
fn separators_reset_the_run() {
    // 400 block arms (no commas): only `=>` ends each run.
    let arms = (0..400)
        .map(|i| format!("{i} => {{ narrate(\"a\"); }}\n"))
        .collect::<Vec<_>>()
        .concat();
    passes(&format!("{IMPORT}pub fn run() {{ match x {{ {arms} }} }}"));
    // 2000 array elements: only `,` ends each run.
    let items = (0..2000)
        .map(|i| format!("{i}, "))
        .collect::<Vec<_>>()
        .concat();
    passes(&format!(
        "{IMPORT}pub fn run() {{ narrate(\"a\"); let _v = [{items}]; }}"
    ));
}

#[test]
fn over_deep_source_at_the_byte_cap_is_not_parsed() {
    // Too deep, and with a syntax error after it: a parse would report the error instead.
    let src = format!(
        "{IMPORT}pub fn run() {{ narrate(\"x\"); let _x = {}1{}; let = ; }}",
        "(".repeat(200),
        ")".repeat(200)
    );
    let mut c = BuilderConfig::default();
    c.max_narration_source_bytes = src.len();
    let p = check(&src, &c);
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].contains("nest deeper than 128"), "{p:?}");
}

#[test]
fn narrate_in_an_uncalled_nested_item_does_not_count() {
    fails(
        &format!("{IMPORT}pub fn run() {{ fn inner() {{ narrate(\"x\"); }} }}"),
        "no narrate call reachable",
    );
    fails(
        &format!("{IMPORT}pub fn run() {{ struct S; impl S {{ fn f() {{ narrate(\"x\"); }} }} }}"),
        "no narrate call reachable",
    );
}

#[test]
fn qualified_self_or_leading_colon_is_not_the_sdk_or_a_helper() {
    for call in [
        "<S>::narrate(\"x\");",
        "<S as arc_guest>::narrate(\"x\");",
        "::narrate(\"x\");",
    ] {
        fails(
            &format!("{IMPORT}pub fn run() {{ {call} }}"),
            "no narrate call reachable",
        );
    }
    for call in ["<S>::h();", "<S as crate>::h();", "::h();"] {
        fails(
            &format!("{IMPORT}fn h() {{ narrate(\"x\"); }}\npub fn run() {{ {call} }}"),
            "no narrate call reachable",
        );
    }
}

#[test]
fn any_binding_of_narrate_shadows_the_sdk() {
    for binding in [
        "fn inner() {} fn narrate(_: &str) {}",
        "let narrate = |_: &str| {};",
        "let (narrate, _) = (|_: &str| {}, 1);",
        "if let Some(narrate) = f { }",
    ] {
        fails(
            &format!("{IMPORT}pub fn run() {{ {binding} narrate(\"x\"); }}"),
            "no narrate call reachable",
        );
    }
    // A parameter named `narrate`, in a helper or a closure.
    fails(
        &format!("{IMPORT}fn h(narrate: fn(&str)) {{ narrate(\"x\"); }}\npub fn run() {{ h(f); }}"),
        "no narrate call reachable",
    );
    fails(
        &format!("{IMPORT}pub fn run() {{ let g = |narrate: fn(&str)| narrate(\"x\"); g(f); }}"),
        "no narrate call reachable",
    );
    // Shadowing binds only the bare name: the qualified path still counts.
    passes(&format!(
        "{IMPORT}pub fn run() {{ let narrate = 1; arc_guest::narrate(\"x\"); }}"
    ));
}

#[test]
fn own_arc_guest_item_disables_every_narrate() {
    for item in [
        "mod arc_guest { pub fn narrate(_: &str) {} }",
        "use other as arc_guest;",
        "extern crate other as arc_guest;",
        "struct arc_guest;",
    ] {
        fails(
            &format!(
                "{IMPORT}{item}\npub fn run() {{ narrate(\"x\"); arc_guest::narrate(\"y\"); }}"
            ),
            "no narrate call reachable",
        );
    }
}

#[test]
fn helpers_are_followed_however_named() {
    for call in [
        "h::<u8>();",
        "crate::h();",
        "self::h();",
        "let _ = [1].iter().map(h);",
        "let f = h; f();",
    ] {
        passes(&format!(
            "{IMPORT}fn h() {{ narrate(\"x\"); }}\npub fn run() {{ {call} }}"
        ));
    }
    // Other modules' functions of the same name are not the file's helper.
    fails(
        &format!("{IMPORT}fn h() {{ narrate(\"x\"); }}\npub fn run() {{ other::h(); }}"),
        "no narrate call reachable",
    );
}

#[test]
fn enum_variant_or_inner_import_named_narrate_shadows_the_sdk() {
    let e = "enum E { narrate(&'static str) }\n";
    for body in [
        "pub fn run() { use E::narrate; let _ = narrate(\"x\"); }",
        "pub fn run() { use E::*; let _ = narrate(\"x\"); }",
        "fn h() { use self::E::*; let _ = narrate(\"x\"); }\npub fn run() { h(); }",
    ] {
        fails(&format!("{IMPORT}{e}{body}"), "no narrate call reachable");
    }
    // Without the enum, an inner named import or glob still counts as a binding.
    for body in [
        "pub fn run() { use other::narrate; narrate(\"x\"); }",
        "pub fn run() { use other::*; narrate(\"x\"); }",
    ] {
        fails(&format!("{IMPORT}{body}"), "no narrate call reachable");
    }
    // A top-level glob other than arc_guest's too.
    fails(
        &format!("{IMPORT}use other::*;\npub fn run() {{ narrate(\"x\"); }}"),
        "no narrate call reachable",
    );
}

#[test]
fn another_crate_named_arc_guest_disables_the_qualified_path() {
    for import in [
        "use other::arc_guest;",
        "use other as arc_guest;",
        "extern crate other as arc_guest;",
    ] {
        fails(
            &format!("{import}\npub fn run() {{ arc_guest::narrate(\"x\"); }}"),
            "no narrate call reachable",
        );
    }
    // `use arc_guest;` names the SDK crate itself.
    passes("use arc_guest;\npub fn run() { arc_guest::narrate(\"x\"); }");
    passes(&format!(
        "use arc_guest;\n{IMPORT}pub fn run() {{ narrate(\"x\"); }}"
    ));
}

/// The counted sites' lines of a source the check passes (host faults and refusals fail).
fn site_lines(src: &str) -> Vec<usize> {
    counted_sites(src, &BuilderConfig::default())
        .unwrap()
        .unwrap()
}

/// M5/10a A1: a `narrate` in a comment, in a string literal, an empty `narrate("")`, a call in
/// an unreached function and a method `x.narrate(..)` are not sites; the real calls are, with
/// their 1-based lines (a call spread over lines is at its `narrate` token's line).
#[test]
fn counted_sites_are_the_checks_sites_with_their_lines() {
    let src = "use arc_guest::{load, narrate, store};\n\
               // narrate(\"in a comment\");\n\
               fn helper() -> Result<(), String> {\n\
               \x20   narrate(\"in a helper\")\n\
               }\n\
               fn unreached() { narrate(\"never reached\"); }\n\
               pub fn run() -> Result<(), String> {\n\
               \x20   let s = \"narrate(\\\"in a string\\\")\";\n\
               \x20   narrate(\"\")?;\n\
               \x20   s.narrate(\"a method\");\n\
               \x20   arc_guest::narrate(\"first\")?;\n\
               \x20   helper()?;\n\
               \x20   narrate(\n\
               \x20       &format!(\"spread {}\", s),\n\
               \x20   )\n\
               }\n";
    assert_eq!(site_lines(src), vec![4, 11, 13]);
}

/// Two sites on one line are two sites (each counts once, as in the check).
#[test]
fn counted_sites_keep_two_sites_on_one_line() {
    let src = format!("{IMPORT}pub fn run() {{ narrate(\"a\"); narrate(\"b\"); }}");
    assert_eq!(site_lines(&src), vec![2, 2]);
}

/// A source the check refuses gives the check's own problems, not sites: the rule is shared.
#[test]
fn counted_sites_refuse_what_the_check_refuses() {
    let config = BuilderConfig::default();
    for src in [
        format!("{IMPORT}pub fn run() {{ if a {{}} }}"),
        "pub fn run() { narrate(\"x\"); }".to_owned(),
        "fn run(".to_owned(),
        "x".repeat(config.max_narration_source_bytes + 1),
    ] {
        let problems = counted_sites(&src, &config).unwrap().unwrap_err();
        assert_ne!(problems, Vec::<String>::new());
        assert_eq!(problems, check(&src, &config), "{src}");
    }
}

/// Lines count `\n` only: a `\r` does not start a line.
#[test]
fn counted_sites_count_lines_on_newline_only() {
    let src = format!("{IMPORT}// a\r comment\r\npub fn run() {{\r\n narrate(\"a\");\r\n}}");
    assert_eq!(site_lines(&src), vec![4]);
}

/// A `branches_per_narration` of 0 (refused by `BuilderConfig::validate`, but reachable
/// through the public API with a hand-made config) is a typed config error before any parse,
/// never a division by zero (round-1 triage #5).
#[test]
fn zero_branches_per_narration_is_a_config_error_not_a_panic() {
    let mut config = BuilderConfig::default();
    config.branches_per_narration = 0;
    let src = format!("{IMPORT}pub fn run() {{ if a {{ narrate(\"x\"); }} }}");
    for result in [
        counted_sites(&src, &config).map(|_| ()),
        super::check(&src, &config).map(|_| ()),
        // Before the parse thread: even an unparsable source gives the config error.
        counted_sites("fn run(", &config).map(|_| ()),
    ] {
        assert!(
            matches!(
                result,
                Err(NarrationError::Config(ConfigError::Zero {
                    field: "branches_per_narration"
                }))
            ),
            "{result:?}"
        );
    }
}

/// A site whose path is split over lines (`arc_guest` / `::narrate(..)`) is listed at the
/// `narrate` token's line, the path's last segment (round-1 triage #10).
#[test]
fn counted_sites_place_a_split_path_at_its_narrate_token() {
    let src = format!("{IMPORT}pub fn run() {{\n    arc_guest\n        ::narrate(\"x\");\n}}\n");
    assert_eq!(site_lines(&src), vec![4]);
    let src = format!("{IMPORT}pub fn run() {{\n    arc_guest::\n\n narrate(\"x\");\n}}\n");
    assert_eq!(site_lines(&src), vec![5]);
}
