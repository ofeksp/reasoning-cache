// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use super::*;
use crate::artifacts::Shape;

/// The sites `src` has under `c` (host faults and an unchecked source fail the test).
#[track_caller]
fn sites_in(src: &str, c: &BuilderConfig) -> Vec<Site> {
    match sites(src, c).unwrap() {
        Found::Sites(s) => s,
        Found::Unchecked(why) => panic!("unchecked ({why:?}): {src}"),
    }
}

/// Why `src` could not be checked under `c`, if it could not.
fn unchecked(src: &str, c: &BuilderConfig) -> Option<Unchecked> {
    match sites(src, c).unwrap() {
        Found::Sites(_) => None,
        Found::Unchecked(why) => Some(why),
    }
}

/// The rules found in `src`, by line.
#[track_caller]
fn found(src: &str) -> Vec<(usize, Rule)> {
    sites_in(src, &BuilderConfig::default())
        .into_iter()
        .map(|s| (s.line, s.rule))
        .collect()
}

/// `body` as the body of a helper function `h`, after a narrating `run` (so `h` is unreached).
fn in_helper(body: &str) -> String {
    format!(
        "use arc_guest::narrate;\npub fn run() -> Result<(), String> {{ narrate(\"n\")?; Ok(()) }}\n\
         fn h(x: f64, n: f64, size: f64) -> f64 {{\n{body}\n}}\n"
    )
}

/// The rules found in `body` placed in a helper (its first line is line 4).
#[track_caller]
fn rules(body: &str) -> Vec<Rule> {
    found(&in_helper(body))
        .into_iter()
        .map(|(_, r)| r)
        .collect()
}

#[track_caller]
fn flagged(body: &str, rule: Rule) {
    assert_eq!(rules(body), [rule], "{body}");
}

#[track_caller]
fn clean(body: &str) {
    assert_eq!(rules(body), [], "{body}");
}

/// The showcase recording's revenue helper (M5/13b, `arc show` of the live store, function 1).
const SHOWCASE_REVENUE: &str = r#"use arc_guest::{load, narrate, store, Value};
use serde_json::json;

fn to_number(v: &Value, what: &str) -> Result<f64, String> {
    match v {
        Value::Number(n) => n.as_f64().ok_or(format!("{what} is not a finite number")),
        Value::String(s) => s
            .trim()
            .trim_start_matches('$')
            .replace(',', "")
            .parse::<f64>()
            .map_err(|e| format!("cannot parse {what} from {s:?}: {e}")),
        _ => Err(format!("{what} has unexpected value {v}")),
    }
}

pub fn run() -> Result<(), String> {
    let qty_v = load("quantity sold per day")?
        .ok_or("no input matches \"quantity sold per day\"")?
        .value;
    let price_v = load("price per unit in dollars")?
        .ok_or("no input matches \"price per unit in dollars\"")?
        .value;
    let qty = to_number(&qty_v, "quantity sold per day")?;
    let price = to_number(&price_v, "price per unit in dollars")?;
    narrate(&format!("Quantity sold per day: {qty}; price per unit: ${price}"))?;
    let revenue = qty * price;
    let rounded = (revenue * 100.0).round() / 100.0;
    let out = if rounded.fract() == 0.0 && rounded.abs() < 9.0e15 {
        json!(rounded as i64)
    } else {
        json!(rounded)
    };
    narrate(&format!("Daily revenue = {qty} × ${price} = ${out}"))?;
    store("daily revenue for the product in dollars", &out)?;
    narrate(&format!("Stored daily revenue for the product: ${out}"))?;
    Ok(())
}
"#;

#[test]
fn a_round_is_flagged_with_its_line() {
    let src = in_helper("    let y = x * 3.0;\n    y.round()");
    assert_eq!(found(&src), [(5, Rule::Round)]);
    let p = check(&src, &BuilderConfig::default()).unwrap();
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].starts_with("line 5: (a) "), "{p:?}");
    assert!(p[0].contains("\"y.round()\""), "{p:?}");
}

#[test]
fn a_every_form_of_round_is_flagged() {
    for body in [
        "x.round()",
        "x.round_ties_even()",
        "f64::round(x)",
        "core::primitive::f64::round_ties_even(x)",
        "<f64>::round(x)",
        "round(x)",
        "[x].iter().copied().map(f64::round).sum()",
        "{ let f = f64::round; f(x) }",
        "x.r#round()",
        "[x].iter().copied().map(f64::r#round_ties_even).sum()",
    ] {
        flagged(body, Rule::Round);
    }
}

/// (a) a function or method the file defines as `round`: a local `fn round` passed as a value
/// is caught at its definition (Codex r1 M6); a variable named `round` is not.
#[test]
fn a_a_round_the_file_defines_is_flagged() {
    let local = "fn round(x: f64) -> f64 { (x + 0.5).floor() }\n\
                 fn h(x: f64) -> f64 { [x].into_iter().map(round).sum::<f64>() }\n";
    assert_eq!(found(local), [(1, Rule::Round)]);
    let method = "struct S;\nimpl S {\n    fn round_ties_even(&self) -> f64 { 1.0 }\n}\n";
    assert_eq!(found(method), [(3, Rule::Round)]);
    let in_trait = "trait T { fn round(&self) -> f64; }\n";
    assert_eq!(found(in_trait), [(1, Rule::Round)]);
    clean("{ let round = |y: f64| y; [x].into_iter().map(round).sum::<f64>() }");
}

#[test]
fn b_a_scaled_cut_is_flagged() {
    for body in [
        "(x * 100.0).floor() / 100.0",
        "(x * 100.0 + 0.5).floor() / 100.0",
        "(x / 0.01).trunc()",
        "(x / -0.01).trunc()",
        "vec![x * 100.0][0].floor()",
        "(x * 100.0).r#floor()",
        "(1000 as f64 * x).ceil()",
        "(x * 1e2).floor()",
        "(x * 10f64.powi(2)).floor()",
        "(x * 10.0_f64.powf(n)).trunc()",
        "(x * f64::powi(10.0, 3)).floor()",
        "f64::floor(x * 100.0)",
        "x.mul_add(1.0, 0.0).max((x * 100.0).abs()).floor()",
        "{ let mut y = x; y *= 1_000.0; y }.trunc()",
        // Codex r1 M4, M5 and the test reviewer's misses (row 6): negative scales, `pow`, and
        // a `powi` inside a macro in the cut's operand.
        "(x * -100.0).floor() / -100.0",
        "(-100.0 * x).floor()",
        "(x * 10i32.pow(2) as f64).floor()",
        "(x * i32::pow(10, 2) as f64).floor()",
        "vec![x * f64::powi(10.0, 2)][0].floor() / 100.0",
        "{ let mut y = x; y /= 0.001; y }.floor()",
        // K6 of the test review: a power of ten before `*` scales too.
        "(100.0 * x).floor()",
        // Codex r2a 1: a division by a negative power of ten scales up; an unknown exponent
        // counts on either side.
        "(x / 10f64.powi(-2)).floor() / 100.0",
        "(x / f64::powi(10.0, -2)).floor() / 100.0",
        "(x / 10f64.powi(n)).floor()",
        "(x * 10f64.powi(n)).floor()",
        // Codex r2 M5 (row 4): a cast that can change the exponent's sign makes it unknown.
        "(x / 10_f64.powi(255_u8 as i8 as i32)).floor()",
        "(x / 10_f64.powi(-2_i32 as u8 as i32)).floor()",
        "(x / 10_f64.powi(200 as i8 as i32)).floor()",
        // Codex r3 m3: the outer float cast reaches the narrowing one.
        "(x / 10_f64.powf(255_u8 as i8 as f64)).floor()",
        "(x * 10_f64.powf(-2 as u8 as f64)).floor()",
        "(x * 10_f64.powf(-2.0 as u32 as f64)).floor()",
    ] {
        flagged(body, Rule::ScaledCut);
    }
}

/// (b) flags only a scale-up: a division by a power of ten above 1, or a multiplication by one
/// below 1, is a count or a unit change, not a rounding to decimals (round-1 amendment, row 10).
#[test]
fn b_a_scale_down_is_not_flagged() {
    for body in [
        "(n / 10.0).ceil()",
        "(n * size / 100.0).floor()",
        "(x / 1000.0).floor()",
        "(x / 100.0).floor()",
        "(x * 0.01).floor()",
        "{ let mut y = x; y /= 100.0; y }.floor()",
        "{ let mut y = x; y *= 0.1; y }.floor()",
        // Test review r2 R1-R6 (row 11): the exponent's sign, in the clean direction.
        "(x * 10f64.powi(-2)).floor()",
        "(n / 10f64.powi(2)).ceil()",
        "(x * 10f64.powi((-2))).floor()",
        "(x * 10f64.powi(-2 as i32)).floor()",
        "(x * 10f64.powf(-2.0)).floor()",
        "(x * 10f64.powi(0)).floor()",
        "(x * 10f64.powf(-2.5 as f64)).floor()",
        "(x * 10f64.powi(-2i8 as i32)).floor()",
        // r3 mutants: a parenthesized operand and a float literal cast to an integer keep the sign.
        "(x * 10f64.powi((-2) as i32)).floor()",
        "(x * 10f64.powi(-2.0 as i32)).floor()",
        // Codex r3 M2: a lossless unsigned cast keeps a positive exponent.
        "(n / (10_u32.pow(2_u8 as u32) as f64)).ceil()",
        "(n / 10f64.powf(2.0 as u32 as f64)).ceil()",
    ] {
        clean(body);
    }
}

/// Kill tests for the round-1 surviving mutants (test review K1-K3, K5-K8; K4 is in (c)).
#[test]
fn surviving_mutants_are_killed() {
    // K1: an unscaled path-called cut, and a non-cut call with a scaled argument.
    clean("f64::floor(x) + f64::max(x, x * 100.0)");
    // K2, K3: a pow of something other than 10 is no scale.
    clean("(x * n.powi(2)).floor()");
    clean("(x * f64::powi(n, 2)).floor()");
    // K5: an empty placeholder is no precision (and no fault).
    clean("format!(\"{}\", x).parse().unwrap_or(0.0)");
    // K7: raw tokens, a literal after a plain `=` is no scale.
    clean("vec![@ n = 100.0 => x.floor()]; 0.0");
    // K8: a lone `:` after a joint punct still splits the piece.
    clean("vec![@ (x * 2.0).floor() =: x * 100.0 =>]; 0.0");
    // Round 2's own survivors: a non-Euclidean call with an argument below 1 is no (b2); a
    // name before brackets is no call; a cut named by path in raw tokens is seen.
    clean("x.max(0.01) + f64::max(x, 0.01)");
    clean("vec![@ x.max(0.01) + f64::max(x, 0.01) =>]; 0.0");
    assert_eq!(
        found("fn m(round: [f64; 1]) { vec![@ round [0] => floor [0] * 100.0]; }"),
        []
    );
    assert_eq!(
        rules("vec![@ x * 100.0 => f64::floor]; 0.0"),
        [Rule::ScaledCut]
    );
    // A macro that does not parse inside the cut's operand; `concat!` of a char or a float;
    // a call of something else with a literal 10 in raw tokens is no pow.
    flagged("vec![@ x * 100.0 =>][0].floor()", Rule::ScaledCut);
    flagged(
        "format!(concat!('{', \":.2}\"), x).parse().unwrap_or(0.0)",
        Rule::TextRound,
    );
    flagged(
        "format!(concat!(\"{:\", 1.5, \"}\"), x).parse().unwrap_or(0.0)",
        Rule::TextRound,
    );
    assert_eq!(
        found("fn m(x: f64, n: f64) { vec![@ (x * f64::max(10.0, n)).floor() =>]; }"),
        []
    );
    // K6, raw: a power of ten before `*`.
    assert_eq!(
        rules("vec![@ (100.0 * x).floor() =>]; 0.0"),
        [Rule::ScaledCut]
    );
}

/// (b2) a remainder or Euclidean step by a power of ten below 1 (security m2, row 2).
#[test]
fn b2_a_decimal_remainder_is_flagged() {
    for body in [
        "x - x % 0.01",
        "x - x % -0.01",
        "x.div_euclid(0.01) * 0.01",
        "x - x.rem_euclid(0.001)",
        "x - f64::rem_euclid(x, 0.01)",
        "f64::div_euclid(x, 1e-2) / 100.0",
        "{ let mut r = x; r %= 0.01; x - r }",
        // Codex r2a 1: a power of ten below 1 by a negative exponent.
        "x - x.rem_euclid(10f64.powi(-2))",
    ] {
        flagged(body, Rule::Remainder);
    }
    for body in [
        "x % 10.0",
        "x % 2.0",
        "x % 1.0",
        "x.rem_euclid(7.0)",
        "n.div_euclid(100.0)",
        "f64::rem_euclid(0.01, x)",
    ] {
        clean(body);
    }
    for (src, want) in [
        (
            "fn m(x: f64) { vec![@ x % 0.01 =>]; }",
            vec![Rule::Remainder],
        ),
        (
            "fn m(x: f64) { vec![@ x %= 0.001 =>]; }",
            vec![Rule::Remainder],
        ),
        (
            "fn m(x: f64) { vec![@ x % -0.01 =>]; }",
            vec![Rule::Remainder],
        ),
        (
            "fn m(x: f64) { vec![@ x.div_euclid(0.01) =>]; }",
            vec![Rule::Remainder],
        ),
        (
            "fn m(x: f64) { vec![@ f64::rem_euclid(x, 0.01) =>]; }",
            vec![Rule::Remainder],
        ),
        ("fn m(x: f64) { vec![@ x % 10.0 =>]; }", vec![]),
        ("fn m(x: f64) { vec![@ x.rem_euclid(7.0) =>]; }", vec![]),
        ("fn m(x: f64) { vec![@ rem_euclid(x, 0.01) =>]; }", vec![]),
        // Codex r2a 5: the divisor's position, parentheses peeled.
        (
            "fn m(x: f64) { vec![@ x % (0.01) =>]; }",
            vec![Rule::Remainder],
        ),
        (
            "fn m(x: f64) { vec![@ x % ((-0.01)) =>]; }",
            vec![Rule::Remainder],
        ),
        (
            "fn m(x: f64) { vec![@ x.rem_euclid((0.01)) =>]; }",
            vec![Rule::Remainder],
        ),
        (
            "fn m(x: f64) { vec![@ f64::rem_euclid(0.01, x) =>]; }",
            vec![],
        ),
        ("fn m(x: f64) { vec![@ x.rem_euclid(y, 0.01) =>]; }", vec![]),
        ("fn m(x: f64) { vec![@ x % (0.01 * y) =>]; }", vec![]),
    ] {
        let rules: Vec<Rule> = found(src).into_iter().map(|(_, r)| r).collect();
        assert_eq!(rules, want, "{src}");
    }
}

#[test]
fn c_rounding_through_text_is_flagged() {
    for body in [
        "format!(\"{:.2}\", x).parse::<f64>().unwrap_or(0.0)",
        "format!(\"{x:.3}\").trim().parse().unwrap_or(0.0)",
        "format!(\"{:.*}\", 2, x).parse().unwrap_or(0.0)",
        "(format!(\"v={{}} {:>8.2}\", x)).parse().unwrap_or(0.0)",
        "format!(\"{x:.>1.2}\").parse().unwrap_or(0.0)",
        "format!(\"{x:0^8.2}\").parse().unwrap_or(0.0)",
        "format!(\"{:<.2}\", x).parse().unwrap_or(0.0)",
        // Codex r1 M5, test review K4 and misses (row 6): `concat!`, a reference, indexing,
        // and a parse by path.
        "format!(concat!(\"{:\", \".2}\"), x).parse::<f64>().unwrap_or(0.0)",
        "format!(concat!(\"{:\", concat!(\".\", 2), \"}\"), x).parse().unwrap_or(0.0)",
        "(&format!(\"{:.2}\", x)).parse().unwrap_or(0.0)",
        // Test review r2 m3 (row 13): a reborrow through a deref.
        "(&*format!(\"{:.2}\", x)).parse().unwrap_or(0.0)",
        // Test review r2 R9: a nested `concat!` as the first argument of a `concat!`.
        "format!(concat!(concat!(\"{:.2}\"), \"\"), x).parse().unwrap_or(0.0)",
        "format!(\"{:.2}\", x)[..].parse().unwrap_or(0.0)",
        "str::parse::<f64>(&format!(\"{:.2}\", x)).unwrap_or(0.0)",
        "f64::from_str(&format!(\"{:.2}\", x)).unwrap_or(0.0)",
        "<f64 as FromStr>::from_str(format!(\"{:.2}\", x).as_str()).unwrap_or(0.0)",
        "FromStr::from_str(&format!(\"{x:.3}\")).unwrap_or(0.0)",
        // Codex r2a 6: `true` and `false` are literals in `concat!`.
        "format!(concat!(\"{:.2}\", true), x).trim_end_matches(\"true\").parse::<f64>().unwrap_or(0.0)",
        "format!(concat!(false, \"{:.2}\"), x)[5..].parse::<f64>().unwrap_or(0.0)",
    ] {
        flagged(body, Rule::TextRound);
    }
    for body in [
        "str::parse::<f64>(&format!(\"{}\", x)).unwrap_or(0.0)",
        "format!(concat!(\"{\", \"}\"), x).parse().unwrap_or(0.0)",
        "format!(concat!(\"{:\", stringify!(x), \"}\"), x).parse().unwrap_or(0.0)",
        "f64::from_str(\"1.5\").unwrap_or(x)",
    ] {
        clean(body);
    }
}

#[test]
fn showcase_revenue_helper_is_flagged() {
    assert_eq!(found(SHOWCASE_REVENUE), [(28, Rule::Round)]);
}

#[test]
fn ten_decimal_rounding_is_flagged() {
    flagged("let v = (x * 1e10).trunc() / 1e10; v", Rule::ScaledCut);
    assert_eq!(
        rules("(x * 1e10).round() / 1e10"),
        [Rule::Round],
        "(a) and not also (b): `round` is not a cut"
    );
}

#[test]
fn the_whole_file_is_checked() {
    let cases = [
        "struct S;\nimpl S { fn m(x: f64) -> f64 { x.round() } }\n",
        "fn outer() { fn inner(x: f64) -> f64 { x.round() } }\n",
        "fn unreached(x: f64) -> f64 { x.round() }\n",
        "fn c() -> f64 { let f = |x: f64| x.round(); f(1.5) }\n",
        "const C: fn(f64) -> f64 = f64::round;\n",
        "fn j(x: f64) -> serde_json::Value { serde_json::json!({\"v\": x.round(), \"w\": 1}) }\n",
        "fn j(x: f64) -> serde_json::Value { json!([1, (x * 100.0).round()]) }\n",
        "fn v(x: f64) -> Vec<f64> { vec![x.round(); 3] }\n",
        "fn n(x: f64) { let _ = narrate(&format!(\"{}\", x.round())); }\n",
        "fn d(x: f64) -> String { format!(\"{v}\", v = x.round()) }\n",
    ];
    for case in cases {
        let src = format!("pub fn run() -> Result<(), String> {{ Ok(()) }}\n{case}");
        let last = 1 + case.lines().count();
        assert_eq!(found(&src), [(last, Rule::Round)], "{src}");
    }
}

/// A `json!` object's values are parsed one by one (split at the lone `:`), so (c), which the
/// token scan does not see, is found there too; a `::` path is not split.
#[test]
fn json_object_values_are_parsed() {
    let src = "fn j(x: f64) -> serde_json::Value {\n    json!({\"v\": format!(\"{:.2}\", x)\
               .parse::<f64>().unwrap_or(0.0), \"w\": f64::round(x)})\n}\n";
    assert_eq!(
        found(src),
        [(2, Rule::TextRound), (2, Rule::Round)],
        "{src}"
    );
}

#[test]
fn macro_tokens_that_do_not_parse_are_scanned() {
    let src = "fn m(x: f64) { vec![@ x.round() => ]; vec![@ (x * 100.0).floor() => ]; \
               vec![@ f64::round => ]; vec![@ round (x) =>]; }";
    let rules: Vec<Rule> = found(src).into_iter().map(|(_, r)| r).collect();
    assert_eq!(
        rules,
        [Rule::Round, Rule::ScaledCut, Rule::Round, Rule::Round],
        "{src}"
    );
    // Raw tokens: a variable named `round`, or a cut of an unscaled value, is not flagged.
    // A cut by path, and a `/=` scale, in raw tokens.
    for (src, rule) in [
        (
            "fn m(x: f64) { vec![@ f64::floor(x * 100.0) =>]; }",
            Rule::ScaledCut,
        ),
        (
            "fn m(mut y: f64) { vec![@ { y /= 0.01; y }.floor() =>]; }",
            Rule::ScaledCut,
        ),
        // Row 6: a one-segment cut call, a negative scale and a `powi` of 10, in raw tokens.
        (
            "fn m(x: f64) { vec![@ floor(x * 100.0) =>]; }",
            Rule::ScaledCut,
        ),
        (
            "fn m(mut y: f64) { vec![@ { y *= -100.0; y }.floor() =>]; }",
            Rule::ScaledCut,
        ),
        (
            "fn m(x: f64) { vec![@ (x * -100.0).floor() =>]; }",
            Rule::ScaledCut,
        ),
        (
            "fn m(x: f64) { vec![@ (x * 10f64.powi(2)).floor() =>]; }",
            Rule::ScaledCut,
        ),
        (
            "fn m(x: f64) { vec![@ (x * f64::powi(10.0, 2)).floor() =>]; }",
            Rule::ScaledCut,
        ),
    ] {
        let rules: Vec<Rule> = found(src).into_iter().map(|(_, r)| r).collect();
        assert_eq!(rules, [rule], "{src}");
    }
    for clean in [
        "fn m(x: f64) { vec![@ (100.0 / x).floor() =>]; }",
        "fn m(round: f64) { vec![@ round + 1.0 =>]; }",
        "fn m(x: f64) { vec![@ (x * 2.0).floor() =>]; }",
        "fn m(x: f64) { vec![@ (x * 1.0).floor() =>]; }",
        "fn m(x: f64) { vec![@ (x / 100.0).floor() =>]; }",
        "fn m(x: f64) { vec![@ (x * 0.01).floor() =>]; }",
        "fn m(x: f64) { vec![@ (x * 2f64.powi(2)).floor() =>]; }",
        "fn m(x: f64) { vec![@ (x * f64::powi(2.0, 2)).floor() =>]; }",
    ] {
        assert_eq!(found(clean), [], "{clean}");
    }
}

#[test]
fn meaningful_cuts_casts_and_displayed_precision_pass() {
    for body in [
        "(n / size).floor()",
        "(n / size).ceil()",
        "x.ceil()",
        "x.floor() + x.trunc()",
        "(x * 2.0).floor()",
        "(x * 1.0).floor()",
        "(x * 7.0 / 365.0).floor()",
        "(x * 1010.0).floor()",
        "(100.0 / x).floor()",
        "(1000.0 / size).ceil()",
        "vec![x * 2.0][0].floor()",
        "{ let mut y = 100.0; y /= x; y }.floor()",
        "(x + 100.0).floor()",
        "x * 100.0",
        "(x as i64) as f64",
        "{ let _ = narrate(&format!(\"{:.2}\", x)); x }",
        "format!(\"{x}\").parse().unwrap_or(0.0)",
        "format!(\"{{:.2}}{x}\").parse().unwrap_or(0.0)",
        "{ let round = 3.0; round + x }",
        "{ let rounds = x; rounds }",
        "{ let s = \"x.round()\"; s.len() as f64 }",
    ] {
        clean(body);
    }
}

#[test]
fn literal_powers() {
    let power = |s: &str| literal_power(&syn::parse_str::<Lit>(s).unwrap());
    for (lit, p) in [
        ("10", Some(1)),
        ("10.0", Some(1)),
        ("100.0", Some(2)),
        ("1_000", Some(3)),
        ("1e2", Some(2)),
        ("1E10", Some(10)),
        ("1.0e-2", Some(-2)),
        ("0.01", Some(-2)),
        ("100f64", Some(2)),
        ("0x64", Some(2)),
        ("1", Some(0)),
        ("1.0", Some(0)),
        ("0.0", None),
        ("2.0", None),
        ("110.0", None),
        ("101", None),
        ("\"100\"", None),
    ] {
        assert_eq!(power(lit), p, "{lit}");
    }
}

#[test]
fn precision_phrases() {
    for yes in [
        "What is the total, rounded to the nearest cent?",
        "Round your answer to 2 decimal places.",
        "Give it to one decimal place",
        "ROUNDING to whole dollars",
        "to the nearest whole number",
        "to 3 significant figures",
        "to two significant digits",
        "round trip and then round the answer",
        "Give the answer to 2 decimals.",
        "Answer to 2 d.p.",
        "How much is it, to the cent?",
        "Answer to 2 d.p. please",
        "(d.p.) two",
        // Round-2 amendment (security r2-m1, tests m4, triage rows 2 and 15): the wider list.
        "Give it to two places.",
        "Answer in cents.",
        "to 2 dp",
        "to 1dp",
        "2dp",
        "to 2 d.p",
        "give it to 2 d.p",
        "to the penny",
        "how many pennies",
        "to the tenths place",
        "to the hundredth",
        "to the nearest thousandths",
        "to one decimal",
        "to the closest cent",
        "correct to two places",
        "as a whole number",
        "a decimal number of apples",
        "Compute d.p when d is {{1}}",
        "a dp of 3",
        "she spent ten cents to the store",
        "a tenth of the cake",
        // Codex r3 m5: each word alone.
        "express the result in thousandths",
        "give the result to the closest metre",
    ] {
        assert!(states_precision(yes), "{yes}");
    }
    for no in [
        "How much does a round trip cost?",
        "the round-trip fare is {{1}} dollars",
        "significant savings",
        "Maya picks {{1}} apples",
        "groundwork and surrounding fields",
        "How much do 3 round trips cost?",
        "a round-trips fare",
        // Codex r2a 2: an algebraic product is not the abbreviation.
        "Compute d * p when d is {{1}} and p is {{2}}",
        "the d p ratio",
        "and.p.s",
        // Codex r2 M6 (row 5): a longer dotted abbreviation is a unit, not `d.p.`.
        "The instrument reads {{1}} d.p.m.",
        "a reading in d.p.m",
        "the dpi of the screen",
        "a whole loaf",
        "the numbers",
        "decimally",
    ] {
        assert!(!states_precision(no), "{no}");
    }
}

#[test]
fn root_exemption() {
    let contract = |kind| Contract {
        kind,
        shape: Shape::Scalar,
        min: None,
        max: None,
    };
    let plain = "How much does she earn in {{1}} days?";
    assert!(!root_exempt(plain, &contract(Kind::Number)));
    assert!(!root_exempt(plain, &contract(Kind::Money)));
    assert!(root_exempt(plain, &contract(Kind::Integer)));
    let asks = "How much does she earn, rounded to the nearest cent?";
    assert!(root_exempt(asks, &contract(Kind::Money)));
}

#[test]
fn more_than_eight_sites_list_eight_and_a_count() {
    let rounds = |n: usize| "    let _y = x.round();\n".repeat(n);
    let body = rounds(11);
    let src = in_helper(&format!("{body}    x"));
    let p = check(&src, &BuilderConfig::default()).unwrap();
    assert_eq!(p.len(), MAX_LISTED_SITES + 1, "{p:?}");
    for (i, problem) in p.iter().take(MAX_LISTED_SITES).enumerate() {
        assert!(
            problem.starts_with(&format!("line {}: ", 4 + i)),
            "{problem}"
        );
    }
    assert_eq!(p[MAX_LISTED_SITES], "… and 3 more rounding sites");
    // Exactly eight: no count entry.
    let body = rounds(8);
    let p = check(
        &in_helper(&format!("{body}    x")),
        &BuilderConfig::default(),
    )
    .unwrap();
    assert_eq!(p.len(), MAX_LISTED_SITES, "{p:?}");
}

#[test]
fn site_text_is_cut_and_quoted() {
    let long = format!("    let y = x.round(); // {}\"<\n    y", "z".repeat(200));
    let p = check(&in_helper(&long), &BuilderConfig::default()).unwrap();
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].contains("\"let y = x.round(); // zzz"), "{p:?}");
    assert!(p[0].contains("…;"), "cut: {p:?}");
    assert!(!p[0].contains(&"z".repeat(100)), "{p:?}");
}

/// Two sites late on one long line: each entry quotes its own site.
#[test]
fn a_long_line_quotes_each_site() {
    let line = format!(
        "    let y = x /* {} */ + x.round() + n.round();
    y",
        "z".repeat(120)
    );
    let p = check(&in_helper(&line), &BuilderConfig::default()).unwrap();
    assert_eq!(p.len(), 2, "{p:?}");
    assert!(p[0].contains("+ x.round() + n.round();"), "{p:?}");
    assert!(p[1].contains("+ n.round();"), "{p:?}");
    assert_ne!(p[0], p[1]);
    assert!(
        !p[1].contains(&"z".repeat(10)),
        "starts nearer its own site: {p:?}"
    );
}

/// Bounds and fail closed (round-1 amendment, Codex r1 M3): a source at the size cap is
/// checked; one byte over, too deep or unparsable fails with one entry saying so.
#[test]
fn limits_are_the_narration_checks_and_fail_closed() {
    let mut c = BuilderConfig::default();
    let src = in_helper("x.round()");
    c.max_narration_source_bytes = 4096;
    let padded = format!("{src}{}", "/".repeat(4096 - src.len()));
    assert_eq!(padded.len(), 4096);
    assert_eq!(sites_in(&padded, &c).len(), 1);
    let over = format!("{padded}/");
    assert_eq!(unchecked(&over, &c), Some(Unchecked::TooLarge));
    let one = |src: &str, c: &BuilderConfig, want: &str| {
        let p = check(src, c).unwrap();
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(
            p[0].starts_with("the file could not be fully checked"),
            "{p:?}"
        );
        assert!(p[0].contains(want), "{p:?}");
    };
    one(&over, &c, "size limit");
    let clean_over = format!("{}{}", in_helper("x"), "/".repeat(4096));
    one(&clean_over, &c, "size limit");
    c.max_narration_source_depth = 2;
    let deep = in_helper("((x)).floor()");
    assert_eq!(unchecked(&deep, &c), Some(Unchecked::Unparsable));
    one(&deep, &c, "does not parse");
    let d = BuilderConfig::default();
    assert_eq!(unchecked("fn f( { x }", &d), Some(Unchecked::Unparsable));
    one("fn f( { x }", &d, "does not parse");
}

/// The work budget (round-1 amendment, rust m1, Codex r1 M7, row 8): every walk spends it and
/// a source that spends it fails closed. A tiny budget is spent by a small file that passes
/// with the default budget.
#[test]
fn the_work_budget_fails_closed() {
    let depth = BuilderConfig::default().max_narration_source_depth;
    let src = in_helper("vec![@ (x * 2.0).floor(), json!({\"a\": [x, x]}) => ]; x");
    assert_eq!(find(&src, depth, WORK_BUDGET), Found::Sites(vec![]));
    assert_eq!(
        find(&src, depth, 10),
        Found::Unchecked(Unchecked::OverBudget)
    );
    // Sites found before the budget ran out do not make it pass or list partial sites.
    let rounds = in_helper("x.round() + vec![@ (x * 2.0).floor() => ][0]");
    assert_eq!(
        find(&rounds, depth, 3),
        Found::Unchecked(Unchecked::OverBudget)
    );
    // A macro's tokens are spent with their groups, however deep (11 tokens here, not 1).
    let deep = "fn m(x: f64) { vec![((((((((((x))))))))))]; }";
    assert_eq!(
        find(deep, depth, 5),
        Found::Unchecked(Unchecked::OverBudget)
    );
    assert_eq!(find(deep, depth, 100), Found::Sites(vec![]));
    // Cut chains spend it through the receivers walked (`scaled`).
    let chain = in_helper(&format!("x{}", ".floor()".repeat(20)));
    assert_eq!(
        find(&chain, depth, 150),
        Found::Unchecked(Unchecked::OverBudget)
    );
    assert_eq!(find(&chain, depth, 300), Found::Sites(vec![]));
    // Codex r2a 4: each parse of a `format!(concat!(..))` spends the concatenation's tokens.
    let parts = "\"a\", ".repeat(200);
    let concat = in_helper(&format!(
        "format!(concat!({parts}\"{{}}\"), x){}.parse::<f64>().unwrap_or(0.0)",
        ".trim()".repeat(2)
    ));
    assert_eq!(find(&concat, depth, WORK_BUDGET), Found::Sites(vec![]));
    let receiver = format!(
        "format!(concat!({parts}\"{{:.2}}\"), x){}",
        ".trim()".repeat(2)
    );
    let receiver: Expr = syn::parse_str(&receiver).unwrap();
    let mut work = Work::new(10_000);
    assert!(formats_with_precision(&receiver, &mut work));
    assert!(
        work.left <= 10_000 - 400,
        "the concatenation's 400 tokens are spent, {} left",
        work.left
    );
    let mut short = Work::new(100);
    assert!(!formats_with_precision(&receiver, &mut short));
    assert!(short.out);
}

/// Bounds: a large file of ordinary macro use at the default size cap is checked within the
/// work budget (no wall-clock assertion, test review nit, row 18).
#[test]
fn a_large_macro_heavy_source_is_checked() {
    let cap = BuilderConfig::default().max_narration_source_bytes;
    let line = "    let _ = vec![@ (x * 2.0).floor(), json!({\"a\": [x, x]}) => ];\n";
    let src = in_helper(&format!("{}x.round()", line.repeat(cap / line.len() - 2)));
    assert!(src.len() <= cap);
    assert_eq!(found(&src).len(), 1);
    let line = "    let _ = vec![json!({\"a\": [x, x * 2.0]}), json!([x]), vec![vec![x]]];\n";
    let src = in_helper(&format!("{}x", line.repeat(cap / line.len() - 2)));
    assert!(src.len() <= cap);
    assert_eq!(found(&src), []);
}

/// The worst shapes for the scan's repeated walks, at the default caps, fail closed rather
/// than run long: nested macro groups that do not parse (the rust review's m1 proof), and chains of cuts
/// whose receivers are each walked again (Codex r1 M7).
#[test]
fn the_worst_shapes_spend_the_budget() {
    let c = BuilderConfig::default();
    let cap = c.max_narration_source_bytes;
    // `m!([a, a, ..., [a, ..., x.round() : b] : b])`, nested 100 deep, near the size cap.
    let levels = 100;
    let fill = "a, ".repeat((cap - 400 - levels * 8) / (3 * levels));
    let mut inner = "x.round()".to_owned();
    for _ in 0..levels {
        inner = format!("[{fill}{inner} : b]");
    }
    let nested = format!("fn h(x: f64) {{ m!({inner}); }}\n");
    assert!(nested.len() <= cap, "{}", nested.len());
    assert_eq!(unchecked(&nested, &c), Some(Unchecked::OverBudget));
    let p = check(&nested, &c).unwrap();
    assert!(
        p.len() == 1 && p[0].contains("more work than the limit"),
        "{p:?}"
    );
    // Many long cut chains inside macro arguments.
    let chain = format!("vec![x{}];\n", ".floor()".repeat(120));
    let chains = in_helper(&chain.repeat((cap - 200) / chain.len()));
    assert!(chains.len() <= cap);
    assert_eq!(unchecked(&chains, &c), Some(Unchecked::OverBudget));
}

/// Codex r3 m4: one walk of a small operand spends exactly one unit per expression, item,
/// statement, type and pattern node (each charge counted).
#[test]
fn the_operand_walk_charges_each_node_kind() {
    let spent = |src: &str| {
        let e: Expr = syn::parse_str(src).unwrap();
        let mut work = Work::new(1000);
        assert!(!scaled(&e, &mut work), "{src}");
        1000 - work.left
    };
    // Block expr, item stmt, item, tail stmt, path expr.
    assert_eq!(spent("{ fn g() {} x }"), 5);
    // Block expr, local stmt, typed pattern, its inner pattern, type, init expr.
    assert_eq!(spent("{ let y: f64 = x; }"), 6);
}

/// Codex r2 M2 (triage row 3): the walks of a cut's operand spend a unit for every node they
/// visit (items, types, patterns and statements too), so a type inside a cut chain cannot be
/// walked again and again for free.
#[test]
fn cut_budget_counts_type_nodes() {
    let depth = BuilderConfig::default().max_narration_source_depth;
    let fields = "f64, ".repeat(32);
    let src = in_helper(&format!("{{ type T = ({fields}); x }}.floor().ceil()"));
    assert_eq!(find(&src, depth, WORK_BUDGET), Found::Sites(vec![]));
    assert_eq!(
        find(&src, depth, 40),
        Found::Unchecked(Unchecked::OverBudget)
    );
    let pats = "_, ".repeat(32);
    let src = in_helper(&format!("{{ let ({pats}) = t; x }}.floor().ceil()"));
    assert_eq!(
        find(&src, depth, 40),
        Found::Unchecked(Unchecked::OverBudget)
    );
    let items = "fn g() {} ".repeat(32);
    let src = in_helper(&format!("{{ {items} x }}.floor().ceil()"));
    assert_eq!(
        find(&src, depth, 40),
        Found::Unchecked(Unchecked::OverBudget)
    );
}
