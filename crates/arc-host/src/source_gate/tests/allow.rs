//! `#[allow(..)]` argument allowlist (M4/16 A, D58 a): rustc keeps evaluating a looping
//! `const` forever under `#[allow(long_running_const_eval)]`, and no compiler flag stops it,
//! so the gate refuses every lint argument outside a fixed allowlist.

use super::*;

const SPIN_LINT: &str = "#[allow(long_running_const_eval)]";
const SPIN_CONSTRUCT: &str = "#[allow(long_running_const_eval)]";

/// Asserts that each pass on its own rejects `src` naming `construct` (A2: the passes agree).
fn both_passes_reject(src: &str, construct: &str) {
    let gate = SourceGate::default();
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

/// A1/A2: `#[allow(long_running_const_eval)]` is refused in every position rustc honours,
/// before any filesystem access or builder call (`rejects`), and each pass refuses it alone
/// wherever `syn` parses the position.
#[test]
fn allow_long_running_const_eval_is_refused_everywhere() {
    let parsed = [
        format!("{SPIN_LINT}\nconst SPIN: u64 = 1;"),
        format!("{SPIN_LINT}\nstatic SPIN: u64 = 1;"),
        format!("{SPIN_LINT}\nmod m {{}}"),
        format!("struct S;\n{SPIN_LINT}\nimpl S {{}}"),
        format!("struct S;\nimpl S {{ {SPIN_LINT} const C: u8 = 1; }}"),
        format!("{SPIN_LINT}\nfn f() {{}}"),
        format!("{SPIN_LINT}\nconst fn f() -> u8 {{ 1 }}"),
        format!("{SPIN_LINT}\nstruct S;"),
        format!("struct S {{ {SPIN_LINT} a: u8 }}"),
        format!("enum E {{ {SPIN_LINT} A }}"),
        format!("fn f() {{ {SPIN_LINT} let _x = 1; }}"),
        format!("fn f() {{ {SPIN_LINT} const C: u8 = 1; }}"),
        format!("fn f() -> u8 {{ ({SPIN_LINT} {{ 1 }}) }}"),
        format!("fn f(x: u8) -> u8 {{ match x {{ {SPIN_LINT} _ => 1 }} }}"),
        format!("fn f() {{ {SPIN_LINT} {{ }} }}"),
        // Spellings: raw attribute name, extra whitespace, a list with an allowed lint.
        "#[r#allow(long_running_const_eval)]\nconst C: u8 = 1;".to_owned(),
        "#[ allow ( long_running_const_eval ) ]\nconst C: u8 = 1;".to_owned(),
        "#[allow(dead_code, long_running_const_eval)]\nconst C: u8 = 1;".to_owned(),
        "#[allow(long_running_const_eval, dead_code,)]\nconst C: u8 = 1;".to_owned(),
    ];
    for src in &parsed {
        let src = format!("{src}\n{}", body(""));
        rejects(&src, SPIN_CONSTRUCT);
        both_passes_reject(&src, SPIN_CONSTRUCT);
    }
    // Positions only the token pass sees: macro arguments and another attribute's arguments.
    for src in [
        format!("fn f() -> Vec<u8> {{ vec![{SPIN_LINT} 1] }}"),
        format!("fn f(x: u8) -> bool {{ matches!(x, {SPIN_LINT} _) }}"),
        format!("#[inline({SPIN_LINT})]\nfn f() {{}}"),
        format!("#[must_use = {{ {SPIN_LINT} }}]\nfn f() {{}}"),
    ] {
        rejects(&format!("{src}\n{}", body("")), SPIN_CONSTRUCT);
    }
}

/// A1/A2: every argument outside the allowlist is refused, named in the construct, and the
/// reason lists what is allowed.
#[test]
fn allow_arguments_outside_the_allowlist_are_refused() {
    for (attr, construct) in [
        (
            "#[allow(r#long_running_const_eval)]",
            "#[allow(r#long_running_const_eval)]",
        ),
        ("#[allow(r#dead_code)]", "#[allow(r#dead_code)]"),
        (
            "#[allow(::long_running_const_eval)]",
            "#[allow(::long_running_const_eval)]",
        ),
        ("#[allow(warnings)]", "#[allow(warnings)]"),
        (
            "#[allow(arithmetic_overflow)]",
            "#[allow(arithmetic_overflow)]",
        ),
        ("#[allow(a::b::c)]", "#[allow(a::b::c)]"),
        ("#[allow(clippy::a::b)]", "#[allow(clippy::a::b)]"),
        ("#[allow(::clippy::a)]", "#[allow(::clippy::a)]"),
        ("#[allow(r#clippy::a)]", "#[allow(r#clippy::a)]"),
        ("#[allow(clippy::r#a)]", "#[allow(clippy::r#a)]"),
        ("#[allow(rustc::x)]", "#[allow(rustc::x)]"),
        ("#[allow(rustdoc::x)]", "#[allow(rustdoc::x)]"),
        (
            "#[allow(dead_code, reason = \"x\")]",
            "#[allow(reason=\"x\")]",
        ),
        ("#[allow(\"dead_code\")]", "#[allow(\"dead_code\")]"),
        ("#[allow(1)]", "#[allow(1)]"),
        ("#[allow(dead_code(x))]", "#[allow(dead_code(x))]"),
        ("#[allow()]", "#[allow()]"),
        ("#[allow(,)]", "#[allow()]"),
        ("#[allow(dead_code,,unused)]", "#[allow()]"),
        ("#[allow]", "#[allow]"),
        // Codex 4: the value of a malformed attribute is named.
        ("#[allow = \"dead_code\"]", "#[allow = \"dead_code\"]"),
        ("#[allow = 1 + 2]", "#[allow = …]"),
        ("#[allow = true]", "#[allow = …]"),
        ("#[allow[dead_code]]", "#[allow[dead_code]]"),
        // Codex 4: a keyword or `_` is not a lint name.
        ("#[allow(clippy::fn)]", "#[allow(clippy::fn)]"),
        ("#[allow(clippy::_)]", "#[allow(clippy::_)]"),
        ("#[allow(clippy::self)]", "#[allow(clippy::self)]"),
        // Round 2 nit: reserved keywords are not lint names either.
        ("#[allow(clippy::box)]", "#[allow(clippy::box)]"),
        ("#[allow(clippy::try)]", "#[allow(clippy::try)]"),
        ("#[allow(clippy::abstract)]", "#[allow(clippy::abstract)]"),
    ] {
        let src = format!("{attr}\nfn helper() {{}}\n{}", body(""));
        let errors = rejects(&src, construct);
        both_passes_reject(&src, construct);
        let error = errors.iter().find(|e| e.construct == construct).unwrap();
        for lint in ["dead_code", "non_upper_case_globals", "clippy::<lint>"] {
            assert!(error.reason.contains(lint), "{attr}: {}", error.reason);
        }
    }
    // A control character in a literal argument is escaped in the construct.
    let errors = gate_errors(&format!(
        "#[allow(\"\u{1b}[2J\")]\nfn f() {{}}\n{}",
        body("")
    ));
    assert!(
        errors.iter().all(|e| !e.construct.contains('\u{1b}')),
        "{errors:#?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.construct == "#[allow(\"\\u{1b}[2J\")]"),
        "{errors:#?}"
    );
}

/// A1: each allowlisted lint and any `clippy::<lint>` is accepted, alone, in a list and with
/// a trailing comma, on items and statements.
#[test]
fn allow_arguments_on_the_allowlist_are_accepted() {
    let lints = [
        "dead_code",
        "unused",
        "unused_variables",
        "unused_mut",
        "unused_imports",
        "unused_assignments",
        "unused_parens",
        "unused_braces",
        "unreachable_code",
        "unreachable_patterns",
        "non_snake_case",
        "non_camel_case_types",
        "non_upper_case_globals",
        "clippy::type_complexity",
        "clippy::needless_return",
    ];
    assert_eq!(
        SourceGate::default().allowed_lints().len(),
        lints.len() - 2,
        "the allowlist changed"
    );
    for lint in lints {
        accepts(&format!("#[allow({lint})]\nfn f() {{}}\n{}", body("")));
        accepts(&format!("#[allow({lint},)]\nfn f() {{}}\n{}", body("")));
        accepts(&body(&format!("#[allow({lint})] let _x = 1;")));
    }
    accepts(&format!(
        "#[allow({},)]\n#[r#allow(dead_code)]\nconst C: u8 = 1;\n{}",
        lints.join(", "),
        body("")
    ));
}

/// A2b: `expect`, `warn`, `deny` and `forbid` stay refused (plain and raw), and no
/// `with_attribute` call adds them; adding `allow` again does not widen its arguments.
#[test]
fn other_lint_level_attributes_stay_refused() {
    for level in ["expect", "warn", "deny", "forbid"] {
        for spelling in [level.to_owned(), format!("r#{level}")] {
            let src = format!(
                "#[{spelling}(long_running_const_eval)]\nconst C: u8 = 1;\n{}",
                body("")
            );
            rejects(&src, &format!("#[{level}]"));
            both_passes_reject(&src, &format!("#[{level}]"));
        }
        let err = SourceGate::default().with_attribute(level).unwrap_err();
        assert_eq!((err.kind, err.name.as_str()), ("attribute", level));
    }
    let gate = SourceGate::default().with_attribute("allow").unwrap();
    let errors = gate
        .check(&format!("{SPIN_LINT}\nconst C: u8 = 1;\n{}", body("")))
        .unwrap_err();
    assert!(
        errors.iter().any(|e| e.construct == SPIN_CONSTRUCT),
        "{errors:#?}"
    );
}

/// A3: the public `build_function` refuses the spinning source without running cargo or
/// creating the cache directory.
#[test]
fn build_function_refuses_allowed_const_eval_before_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let src = format!("{SPIN_LINT}\nconst SPIN: () = loop {{}};\n{}", body(""));
    match crate::build_function(&src, &SourceGate::default(), &cache) {
        Err(HostError::SourceRejected(errors)) => assert!(
            errors.iter().any(|e| e.construct == SPIN_CONSTRUCT),
            "{errors:#?}"
        ),
        other => panic!("expected SourceRejected, got {other:?}"),
    }
    assert!(!cache.exists());
}

/// Review round 1 (Codex 4): `#[allow{..}]` and an escaped value of `#[allow = ".."]` are named
/// the same way by both passes.
#[test]
fn malformed_allow_attributes_name_their_value_escaped() {
    let src = format!("#[allow{{dead_code}}]\nfn f() {{}}\n{}", body(""));
    let errors = gate_errors(&src);
    let construct = &errors[0].construct;
    assert!(
        construct.starts_with("#[allow{") && construct.contains("dead_code"),
        "{errors:#?}"
    );
    both_passes_reject(&src, construct);
    let src = format!("#[allow = \"ty\u{1b}po\"]\nfn f() {{}}\n{}", body(""));
    rejects(&src, "#[allow = \"ty\\u{1b}po\"]");
    both_passes_reject(&src, "#[allow = \"ty\\u{1b}po\"]");
}

/// Review round 1 (Codex 3): one diagnostic per `allow` attribute, however many arguments are
/// refused, and it names the first.
#[test]
fn one_diagnostic_per_allow_attribute() {
    let gate = SourceGate::default();
    let list = format!("dead_code, warnings, {}", ",".repeat(10_000));
    let tokens = TokenStream::from_str(&list).unwrap();
    let problem = gate.allow_items(tokens).unwrap();
    assert_eq!(problem.0, "#[allow(warnings)]");
    let src = format!("#[allow({list})]\nfn f() {{}}\n{}", body(""));
    for (pass, errors) in [
        ("token", gate.token_pass_only(&src)),
        ("ast", gate.ast_pass_only(&src)),
    ] {
        assert_eq!(errors.len(), 1, "{pass}: {}", errors.len());
    }
    assert_eq!(gate_errors(&src).len(), 1);
}

/// Review round 2 (tests n1): an `allow` followed by punctuation other than `=` is named as
/// "other", not as a value.
#[test]
fn allow_with_other_punct_is_named_as_other() {
    let gate = SourceGate::default();
    for attr in ["#[allow - 1]", "#[allow ! x y]"] {
        let src = String::from(attr) + "\nstruct Helper;\n" + &body("");
        let errors = gate.token_pass_only(&src);
        assert!(
            errors.iter().any(|e| e.construct == "#[allow …]"),
            "{errors:#?}"
        );
        assert!(!errors.iter().any(|e| e.construct.starts_with("#[allow =")));
    }
}

/// Review round 2 (tests n2): every literal kind as an `allow` value is named the same by
/// both passes.
#[test]
fn allow_value_literals_agree_across_passes() {
    for (attr, construct) in [
        ("#[allow = 1]", "#[allow = 1]"),
        ("#[allow = 1.5]", "#[allow = 1.5]"),
        ("#[allow = b\"x\"]", "#[allow = b\"x\"]"),
        ("#[allow = c\"x\"]", "#[allow = c\"x\"]"),
        ("#[allow = b'x']", "#[allow = b'x']"),
        ("#[allow = 'x']", "#[allow = 'x']"),
    ] {
        let src = String::from(attr) + "\nstruct Helper;\n" + &body("");
        both_passes_reject(&src, construct);
        assert_eq!(gate_errors(&src).len(), 1, "{attr}");
    }
}
