//! D74 c (M5/15a C1, C2): `at_most` decided exactly on the decimals JSON writes, a percent read
//! as value / 100, through the one shared contract check.

use super::*;

fn percent() -> Contract {
    c(Kind::Percent, Shape::Scalar, None, None)
}

/// Whether `at_most({{1}}, {{2}})` holds for `a` (of contract `ka`) and `b` (of `kb`), through
/// the shared contract check (C2); both values must pass their slots, so only the condition
/// decides.
#[track_caller]
fn at_most_holds(ka: Contract, a: Value, kb: Contract, b: Value) -> bool {
    let cs = contracts(vec![ka, kb], vec![cond(Relation::AtMost, 1, 2)]);
    let values = [a, b];
    let found = kinds(&cs, &values);
    assert!(
        found.iter().all(|k| *k == ViolationKind::Condition),
        "{values:?}: a value failed its slot: {found:?}"
    );
    found.is_empty()
}

fn n(a: Value, b: Value) -> bool {
    at_most_holds(number(), a, number(), b)
}

/// C2 (Codex r1 #1): a zero percent keeps its -2 exponent in the integral relations, so
/// `integral_quotient(0 %, 1e-39)` stays whole (10^37 fits in `i128`, 10^39 does not).
#[test]
fn integral_quotient_accepts_zero_percent_over_1e_minus_39() {
    let cs = contracts(
        vec![percent(), number()],
        vec![cond(Relation::IntegralQuotient, 1, 2)],
    );
    assert_eq!(kinds(&cs, &[json!(0), json!(1e-39)]), []);
    assert!(at_most_holds(percent(), json!(0), number(), json!(0)));
    assert!(at_most_holds(number(), json!(0), percent(), json!(0.0)));
}

#[test]
fn at_most_is_exact_at_a_percent_boundary() {
    // 29 % is 0.29: equal, so both directions hold (f64 reads 0.29 × 100 as 28.999…).
    assert!(at_most_holds(percent(), json!(29), number(), json!(0.29)));
    assert!(at_most_holds(number(), json!(0.29), percent(), json!(29)));
    assert!(!at_most_holds(percent(), json!(30), number(), json!(0.29)));
    assert!(!at_most_holds(number(), json!(0.3), percent(), json!(29)));
    assert!(at_most_holds(
        percent(),
        json!(28.5),
        number(),
        json!(0.285)
    ));
    assert!(at_most_holds(
        number(),
        json!(0.285),
        percent(),
        json!(28.5)
    ));
}

#[test]
fn at_most_reads_floats_as_json_writes_them() {
    assert!(!n(json!(0.300_000_000_000_000_04), json!(0.3)));
    assert!(n(json!(0.3), json!(0.300_000_000_000_000_04)));
    assert!(n(json!(0.1), json!(0.1)));
    assert!(n(json!(3), json!(3.0)));
    assert!(n(json!(3.0), json!(3)));
}

#[test]
fn at_most_never_decides_equal_by_overflow() {
    // Both × 100 products are +inf in f64.
    let p = |a: Value, b: Value| at_most_holds(percent(), a, percent(), b);
    assert!(!p(json!(2e307), json!(1e307)));
    assert!(p(json!(1e307), json!(2e307)));
    assert!(!at_most_holds(
        percent(),
        json!(1.7e308),
        number(),
        json!(1e306)
    ));
    assert!(at_most_holds(
        percent(),
        json!(1.7e308),
        number(),
        json!(1.7e306)
    ));
    assert!(!at_most_holds(
        number(),
        json!(1.7e306),
        percent(),
        json!(1.6e308)
    ));
}

#[test]
fn at_most_is_exact_for_full_width_integers() {
    assert!(n(json!(u64::MAX), json!(u64::MAX)));
    assert!(n(json!(i64::MIN), json!(i64::MIN)));
    assert!(!n(json!(u64::MAX), json!(u64::MAX - 1)));
    assert!(n(json!(u64::MAX - 1), json!(u64::MAX)));
    assert!(!n(json!(i64::MIN + 1), json!(i64::MIN)));
    // Past 2^53 an f64 cannot tell these apart.
    assert!(!n(
        json!(9_007_199_254_740_993_u64),
        json!(9_007_199_254_740_992_u64)
    ));
    // A full-width integer percent (i64::MAX % is 92233720368547758.07) against the integers
    // just above and below it.
    let pct = |a: Value, b: Value| at_most_holds(percent(), a, number(), b);
    assert!(pct(json!(i64::MAX), json!(92_233_720_368_547_759_i64)));
    assert!(!pct(json!(i64::MAX), json!(92_233_720_368_547_758_i64)));
    let back = |a: Value, b: Value| at_most_holds(number(), a, percent(), b);
    assert!(back(json!(92_233_720_368_547_758_i64), json!(i64::MAX)));
    assert!(!back(json!(92_233_720_368_547_759_i64), json!(i64::MAX)));
}

#[test]
fn at_most_orders_across_a_huge_exponent_gap() {
    assert!(n(json!(1e-300), json!(1e300)));
    assert!(!n(json!(1e300), json!(1e-300)));
    assert!(n(json!(-1e300), json!(-1e-300)));
    assert!(!n(json!(-1e-300), json!(-1e300)));
    let pct = |a: Value, b: Value| at_most_holds(percent(), a, number(), b);
    assert!(pct(json!(1e-300), json!(1e-302)));
    assert!(!pct(json!(1e-300), json!(9e-303)));
}

#[test]
fn at_most_signs_and_zero() {
    assert!(n(json!(-1), json!(0)));
    assert!(!n(json!(0), json!(-1e-300)));
    assert!(n(json!(-1e-300), json!(0)));
    assert!(n(json!(-0.0), json!(0)));
    assert!(n(json!(0), json!(-0.0)));
    assert!(n(json!(0.0), json!(0)));
    assert!(n(json!(-2.5), json!(-2.5)));
    assert!(!n(json!(-2.4), json!(-2.5)));
    assert!(n(json!(-2.5), json!(-2.4)));
    assert!(!n(json!(-25), json!(-250)));
    assert!(n(json!(-250), json!(-25)));
    assert!(n(json!(i64::MIN), json!(u64::MAX)));
    assert!(!n(json!(u64::MAX), json!(i64::MIN)));
    let pct = |a: Value, b: Value| at_most_holds(percent(), a, number(), b);
    assert!(pct(json!(-250), json!(-2.5)));
    assert!(!pct(json!(-249), json!(-2.5)));
    assert!(pct(json!(-251), json!(-2.5)));
}

/// Triage r2 #4: an operand with exactly [`MAX_DIGITS`] significant digits still fits the
/// integral relations (the limit is inclusive); one more digit breaks them.
#[test]
fn integral_relations_accept_exactly_max_digits() {
    let at_limit = json!(123_456_789_012_345_678_i64);
    let over = json!(1_234_567_890_123_456_789_i64);
    assert_eq!(MAX_DIGITS, 18);
    for relation in [Relation::IntegralProduct, Relation::IntegralQuotient] {
        let cs = contracts(vec![number(), number()], vec![cond(relation, 1, 2)]);
        assert_eq!(
            kinds(&cs, &[at_limit.clone(), json!(1)]),
            [],
            "{relation:?}"
        );
        assert_eq!(
            kinds(&cs, &[over.clone(), json!(1)]),
            [ViolationKind::Condition],
            "{relation:?}"
        );
    }
}

/// Triage r2 #1: a JSON text whose exponent does not fit an `i64` (`serde_json` writes one only
/// with `arbitrary_precision`, off in this workspace, so the text path is tested directly) is
/// not read, and an operand that cannot be read breaks every relation: fail closed.
#[test]
fn an_operand_that_cannot_be_read_exactly_breaks_the_condition() {
    for text in ["1e99999999999999999999", "-5e-99999999999999999999", "1x"] {
        assert_eq!(Decimal::from_text(text), None, "{text}");
    }
    // Codex r2 #1: only the final exponent must fit, so equal texts at the `i64` edge are
    // read (and equal), and a zero is zero at any exponent.
    let edge = Decimal::from_text("1e-9223372036854775808");
    assert!(edge.is_some());
    assert_eq!(Decimal::from_text("1.0e-9223372036854775808"), edge);
    assert_eq!(
        Decimal::from_text("10e9223372036854775806"),
        Decimal::from_text("1e9223372036854775807")
    );
    assert_eq!(Decimal::from_text("1.5e-9223372036854775808"), None);
    assert_eq!(
        Decimal::from_text("0.0e-9223372036854775808"),
        Some(Decimal::zero())
    );
    let one = || operand(&number(), &json!(1));
    assert!(one().is_some());
    for relation in [
        Relation::AtMost,
        Relation::IntegralProduct,
        Relation::IntegralQuotient,
    ] {
        assert!(decide(relation, one(), one()), "{relation:?}: 1, 1 holds");
        assert!(!decide(relation, None, one()), "{relation:?}: first unread");
        assert!(
            !decide(relation, one(), None),
            "{relation:?}: second unread"
        );
        assert!(!decide(relation, None, None), "{relation:?}: both unread");
    }
}

/// Triage r3 #2 (tests r2-m1): malformed text is refused, never read as zero: an empty or
/// digit-free mantissa, an empty side of the `.`, or a leading zero JSON does not write.
#[test]
fn from_text_refuses_a_mantissa_with_no_digit() {
    for text in [
        "", "-", ".", "e5", "-.e3", "-e1", ".5", "1.", "1.e2", "00", "01", "-01.5",
    ] {
        assert_eq!(Decimal::from_text(text), None, "{text:?}");
    }
    for (text, zero) in [("0", true), ("-0", true), ("0.0", true), ("0.5", false)] {
        let d = Decimal::from_text(text);
        assert!(d.is_some(), "{text:?}");
        assert_eq!(d == Some(Decimal::zero()), zero, "{text:?}");
    }
}

/// Triage r3 #1 (Codex r2 B1): two equal percents at exponent `i64::MIN` (readable only with
/// `arbitrary_precision`, so through the text parser) compare equal: the percent shift is
/// carried in the wide exponent, not refused for leaving `i64`.
#[test]
fn at_most_accepts_equal_min_exponent_percents() {
    let read = |text: &str| Decimal::from_text(text).map(|d| Operand::new(d.over_100(true)));
    let a = read("1e-9223372036854775808");
    assert!(a.is_some());
    assert!(decide(Relation::AtMost, a.clone(), a.clone()));
    let bigger = read("2e-9223372036854775808");
    assert!(decide(Relation::AtMost, a.clone(), bigger.clone()));
    assert!(!decide(Relation::AtMost, bigger, a));
    // Codex r3 #1: the shift is a real division by 100 (not clamped at the edge): against
    // the same value as a plain number, 99x % is below it and 101x % above it.
    let x = Decimal::from_text("1e-9223372036854775808").map(Operand::new);
    let p99 = read("99e-9223372036854775808");
    let p101 = read("101e-9223372036854775808");
    assert!(decide(Relation::AtMost, p99.clone(), x.clone()));
    assert!(!decide(Relation::AtMost, x.clone(), p99));
    assert!(decide(Relation::AtMost, x.clone(), p101.clone()));
    assert!(!decide(Relation::AtMost, p101, x));
}
