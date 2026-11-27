// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

use serde_json::json;

use super::*;
use crate::artifacts::{Operation, Parameter, PlannedFunction};
use crate::config::Granularity;

const NONE: Vec<String> = Vec::new();

fn cfg() -> BuilderConfig {
    BuilderConfig::default()
}

fn check_params(p: &Parameters) -> Vec<String> {
    parameters(p, &cfg())
}

/// Exactly one problem, and it mentions every `needles` (the offending id/slot/...).
#[track_caller]
fn one_problem(problems: &[String], needles: &[&str]) {
    assert_eq!(problems.len(), 1, "{problems:?}");
    for n in needles {
        assert!(problems[0].contains(n), "{:?} lacks {n:?}", problems[0]);
    }
}

// ---- Phase 1 ----

fn iso(input: &str, out: &str) -> Isolation {
    Isolation {
        input: input.into(),
        expected_output: out.into(),
    }
}

#[test]
fn isolation_valid() {
    assert_eq!(isolation(&iso("How many apples?", "7"), &cfg()), NONE);
}

#[test]
fn isolation_rejects_empty_input() {
    one_problem(&isolation(&iso("  ", "7"), &cfg()), &["input"]);
}

#[test]
fn isolation_rejects_empty_expected_output() {
    one_problem(
        &isolation(&iso("How many?", "\n"), &cfg()),
        &["expected_output"],
    );
}

// ---- Phase 2 ----

fn op(id: &str, children: Vec<Operation>) -> Operation {
    Operation {
        id: id.into(),
        description: format!("do {id}"),
        inputs: vec![],
        children,
        reusable: false,
    }
}

fn decomp(ops: Vec<Operation>) -> Decomposition {
    Decomposition { operations: ops }
}

/// A chain `o1 > o2 > … > on`, `n` deep.
fn chain(n: usize) -> Operation {
    let mut cur = op(&format!("o{n}"), vec![]);
    for i in (1..n).rev() {
        cur = op(&format!("o{i}"), vec![cur]);
    }
    cur
}

#[test]
fn decomposition_valid() {
    let d = decomp(vec![op("a", vec![op("a1", vec![])]), op("b", vec![])]);
    assert_eq!(decomposition(&d, &cfg()), NONE);
}

#[test]
fn decomposition_rejects_no_operations() {
    one_problem(&decomposition(&decomp(vec![]), &cfg()), &["no operations"]);
}

#[test]
fn decomposition_rejects_duplicate_ids_across_levels() {
    let d = decomp(vec![op("a", vec![op("dup", vec![])]), op("dup", vec![])]);
    one_problem(&decomposition(&d, &cfg()), &["duplicate", "\"dup\""]);
}

#[test]
fn decomposition_rejects_blank_id() {
    let d = decomp(vec![op(" ", vec![])]);
    one_problem(
        &decomposition(&d, &cfg()),
        &["operation id \" \" is not of the form"],
    );
}

#[test]
fn decomposition_depth_cap() {
    let mut c = cfg();
    c.max_depth = 3;
    assert_eq!(decomposition(&decomp(vec![chain(3)]), &c), NONE);
    one_problem(
        &decomposition(&decomp(vec![chain(4)]), &c),
        &["\"o4\"", "depth 4", "3"],
    );
}

#[test]
fn decomposition_count_cap() {
    let mut c = cfg();
    c.max_operations = 3;
    let ok = decomp(vec![op("a", vec![op("b", vec![])]), op("c", vec![])]);
    assert_eq!(decomposition(&ok, &c), NONE);
    let over = decomp(vec![
        op("a", vec![op("b", vec![])]),
        op("c", vec![]),
        op("d", vec![]),
    ]);
    one_problem(&decomposition(&over, &c), &["4 operations", "3"]);
}

// ---- Phase 3 ----

fn param(desc: &str, value: Value) -> Parameter {
    Parameter {
        description: desc.into(),
        value,
        format_example: "12".into(),
        valid_range: "a non-negative integer".into(),
    }
}

fn params(template: &str, ps: Vec<Parameter>) -> Parameters {
    Parameters {
        template: template.into(),
        parameters: ps,
    }
}

fn two() -> Vec<Parameter> {
    vec![
        param("apples in the morning", json!(3)),
        param("apples in the afternoon", json!(4)),
    ]
}

#[test]
fn parameters_valid_including_repeated_slot() {
    assert_eq!(
        check_params(&params("Ann picks {{1}} then {{2}} apples.", two())),
        NONE
    );
    assert_eq!(
        check_params(&params("{{1}} and {{2}}, total of {{1}}+{{2}}", two())),
        NONE
    );
}

/// M4/15b A (C10): the slots-only template rule (D57 f): refused only when no letter or digit
/// is left outside the slots and the isolated input has a sentence end followed by more text.
#[test]
fn slots_only_template_rules() {
    let one = || vec![param("the problem", json!("x"))];
    let refused = "the template has no text besides its slots";
    // (template, input, refused)
    let cases: &[(&str, &str, bool)] = &[
        // Two sentences.
        ("{{1}}", "Maya picks 3 apples. How many?", true),
        ("{{1}}", "Maya picks 3 apples! How many?", true),
        ("{{1}}", "Maya picks 3 apples?! How many?", true),
        ("{{1}}", "She said \"stop.\" Then she left.", true),
        ("{{1}}", "Maya picks (3 apples.) How many?", true),
        ("{{1}}", "Maya picks 3 apples.\nHow many?", true),
        // Punctuation and whitespace are not literal text.
        ("  {{1}} ?!", "Maya picks 3 apples. How many?", true),
        ("({{1}}), [{{1}}].", "Maya picks 3 apples. How many?", true),
        // Full-width ends need no whitespace.
        ("{{1}}", "玛雅摘了3个苹果。她有多少个？", true),
        ("{{1}}", "玛雅摘了3个苹果！她有多少个", true),
        ("{{1}}", "玛雅摘了3个苹果？她呢", true),
        // Closing brackets and quotes by Unicode category (Pe, Pf), not a list (round 1).
        ("{{1}}", "〈答えは三つ。〉", false),
        ("{{1}}", "〈答えは三つ。〉次の文です。", true),
        ("{{1}}", "She said “stop.” Then she left.", true),
        ("{{1}}", "She said “stop.”", false),
        // Initial quotes close a sentence too in some languages (Pi; round 2).
        ("{{1}}", "„Hallo.“ Er ging.", true),
        ("{{1}}", "„Hallo.“", false),
        ("{{1}}", "»Hallo.« Er ging.", true),
        ("{{1}}", "«Bonjour.» Il part.", true),
        // An abbreviation followed by a space counts as a sentence end (accepted).
        ("{{1}}", "Mr. Lee buys 3 apples", true),
        // One sentence: no end followed by more text.
        ("{{1}}", "Maya picks 3.5 apples", false),
        ("{{1}}", "Maya pays $2.50 for apples", false),
        ("{{1}}", "Sort the list, e.g.", false),
        ("{{1}}", "How many apples does Maya pick?", false),
        ("{{1}}", "How many apples does Maya pick?!  ", false),
        ("{{1}}", "How many apples?\"", false),
        ("{{1}}", "玛雅摘了几个苹果？", false),
        ("{{1}}", "玛雅摘了几个苹果。」", false),
        ("{{1}}", "Maya picks 3...5 apples", false),
        // Literal text left in the template.
        (
            "Sort {{1}} in ascending order.",
            "Sort these. 3, 1, 2",
            false,
        ),
        ("{{1}} x", "Maya picks 3 apples. How many?", false),
        ("{{1}} 2", "Maya picks 3 apples. How many?", false),
        ("{{1}}。多少", "玛雅摘了3个苹果。她有多少个？", false),
        ("{{1}} é", "Maya picks 3 apples. How many?", false),
        ("{{1}} ٣", "Maya picks 3 apples. How many?", false),
    ];
    for &(template, input, refuse) in cases {
        let ps = if template.contains("{{2}}") {
            two()
        } else {
            one()
        };
        let problems = parameters_for(&params(template, ps), input, &cfg());
        let got = problems.iter().any(|p| p.contains(refused));
        assert_eq!(got, refuse, "{template:?} for {input:?}: {problems:?}");
        assert_eq!(
            several_sentences(input) && !literal_text_left(template),
            refuse
        );
    }
    // The rule names what to do.
    let problems = parameters_for(&params("{{1}}", one()), "A b. C d?", &cfg());
    one_problem(
        &problems,
        &[refused, "several sentences", "never the whole problem"],
    );
    // A slot written wrongly is not a slot: its digits are literal text (and the template is
    // refused for the malformed slot anyway).
    assert!(literal_text_left("{{01}}"));
    assert!(literal_text_left("{{1"));
    assert!(!literal_text_left("{{1}}{{2}}"));
    assert!(!literal_text_left("{{10}}"));
    // A two-digit slot in a slots-only template is still only slots (round 1, tests m1).
    let ten: Vec<Parameter> = (1..=10)
        .map(|k| param(&format!("value {k}"), json!(k)))
        .collect();
    let slots: Vec<String> = (1..=10).map(|k| format!("{{{{{k}}}}}")).collect();
    let problems = parameters_for(&params(&slots.join(" "), ten), "A b. C d?", &cfg());
    one_problem(&problems, &[refused]);
    // The plain Phase 3 check (store loads) does not apply the rule.
    assert_eq!(check_params(&params("{{1}}", one())), NONE);
}

/// M4/15b B (C12): at most `max_function_io` parameters (D57 g).
#[test]
fn parameter_count_is_capped() {
    let n_params = |n: usize| {
        let ps = (1..=n)
            .map(|k| param(&format!("value {k}"), json!(k)))
            .collect::<Vec<_>>();
        let slots: Vec<String> = (1..=n).map(|k| format!("x {{{{{k}}}}}")).collect();
        let template = slots.join(" ");
        params(&template, ps)
    };
    assert_eq!(check_params(&n_params(16)), NONE);
    one_problem(
        &check_params(&n_params(17)),
        &["17 parameters", "cap of 16", "every parameter as an input"],
    );
    let mut c = cfg();
    c.max_function_io = 2;
    assert_eq!(parameters(&n_params(2), &c), NONE);
    one_problem(&parameters(&n_params(3), &c), &["3 parameters", "cap of 2"]);
    one_problem(
        &parameters_for(&n_params(3), "one sentence", &c),
        &["3 parameters"],
    );
}

/// M4/15b F (spec m1): Phase 1's expected output is J's expected answer for the root, so it
/// fits J's cap as sent (D57 k).
#[test]
fn isolation_caps_the_expected_output_as_j_does() {
    let mut c = cfg();
    c.max_query_bytes = 8;
    assert_eq!(isolation(&iso("How many?", "12345678"), &c), NONE);
    one_problem(
        &isolation(&iso("How many?", "123456789"), &c),
        &["expected_output", "9 bytes as sent", "cap of 8"],
    );
    // Measured as sent: each `<` is six bytes.
    one_problem(
        &isolation(&iso("How many?", "<<"), &c),
        &["expected_output", "12 bytes as sent"],
    );
    assert_eq!(judge::expected_answer_cap(&c), 8);
}

/// M4/15b C (C13): a blank valid range leaves Phase 3 as `""`.
#[test]
fn blank_valid_range_is_canonical() {
    assert_eq!(canonical_range(""), "");
    assert_eq!(canonical_range("  "), "");
    assert_eq!(canonical_range(&"\n".repeat(1025)), "");
    assert_eq!(canonical_range(" a "), " a ");
}

#[test]
fn parameters_reject_missing_slot() {
    one_problem(
        &check_params(&params("Ann picks {{1}} apples.", two())),
        &["{{2}}", "missing"],
    );
}

#[test]
fn parameters_reject_slot_out_of_range() {
    one_problem(
        &check_params(&params("{{1}} {{2}} {{3}}", two())),
        &["{{3}}", "1..=2"],
    );
    one_problem(
        &check_params(&params("{{0}} {{1}} {{2}}", two())),
        &["{{0}}", "outside"],
    );
}

#[test]
fn parameters_reject_malformed_slot() {
    for bad in [
        "{{x}}",
        "{{1",
        "{{}}",
        "{{01}}",
        "{{ 1}}",
        "{{99999999999999999999999}}",
    ] {
        let t = format!("{{{{1}}}} {{{{2}}}} {bad}");
        let p = check_params(&params(&t, two()));
        assert_eq!(p.len(), 1, "{bad}: {p:?}");
        assert!(p[0].contains("malformed"), "{bad}: {p:?}");
    }
}

#[test]
fn parameters_reject_stray_closing_braces() {
    one_problem(
        &check_params(&params("{{1}} {{2}} oops }}", two())),
        &["stray", "}}"],
    );
}

/// D57 e (C14): the template check is linear for every template and records at most
/// `MAX_PROBLEMS` problems plus one line counting the rest exactly; stray `}}` is reported
/// once. Each case runs on a helper thread and fails, not hangs, past a generous bound.
#[test]
fn template_scan_is_linear_and_its_problems_bounded() {
    use std::sync::mpsc;
    use std::time::Duration;
    const LEN: usize = 4 * 1024 * 1024;
    let check = |template: String| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(check_params(&params(&template, two())));
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("the template check took more than 10 s")
    };
    let missing = |k: usize| format!("slot {{{{{k}}}}} is missing from the template");
    let stray = "the template has a stray \"}}\" outside a slot".to_owned();
    // Only `}}`: one stray problem, then the two missing slots.
    let p = check("}}".repeat(LEN / 2));
    assert_eq!(p, vec![stray.clone(), missing(1), missing(2)]);
    let p = check("}} {{1}} }} {{2}} }}".to_owned());
    assert_eq!(p, vec![stray]);
    // Every `{{` (or slot) a problem: 20 kept, then the exact count of the rest.
    for (unit, first) in [
        ("{{", "malformed slot"),
        ("{{}}", "malformed slot"),
        ("{{99}}", "outside 1..=2"),
    ] {
        let units = LEN / unit.len();
        let p = check(unit.repeat(units));
        let total = units + 2;
        assert_eq!(p.len(), MAX_PROBLEMS + 1, "{unit}: {:?}", &p[..3]);
        assert!(
            p[..MAX_PROBLEMS].iter().all(|m| m.contains(first)),
            "{unit}"
        );
        let more = format!("… and {} more problems", total - MAX_PROBLEMS);
        assert_eq!(p[MAX_PROBLEMS], more, "{unit}");
    }
    // At the cap: every problem kept, no counting line; one more: counted.
    let few = format!("{{{{1}}}} {}", "{{x}} ".repeat(19));
    let p = check(few);
    assert_eq!(p.len(), 20, "{p:?}");
    assert_eq!(p[19], missing(2));
    let over = format!("{{{{1}}}} {}", "{{x}} ".repeat(20));
    let p = check(over);
    assert_eq!(p.len(), 21, "{p:?}");
    assert_eq!(p[20], "… and 1 more problems");
}

/// Round 1 (reviewer-tests m2): the scan resumes right after a slot's `}}`: a lone `}` after
/// a slot is plain text, and a 3-digit slot does not swallow the slot after it.
#[test]
fn template_scan_resumes_after_each_slot() {
    assert_eq!(
        check_params(&params("Ann has {{1}}} apples and {{2}}.", two())),
        NONE
    );
    let p = check_params(&params("{{123}}{{1}} {{2}}", two()));
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(
        p[0].contains("{{123}}") && p[0].contains("outside 1..=2"),
        "{p:?}"
    );
    let p = check_params(&params("{{12}}}}{{1}}{{2}}", two()));
    assert_eq!(p.len(), 2, "{p:?}");
    assert!(p[1].contains("stray"), "{p:?}");
}

/// Round 1 (Codex 2): a repeated valid slot costs O(1): many parameters, every slot used,
/// then one slot repeated over 4 MiB, checked well within the time bound.
#[test]
fn repeated_valid_slots_are_cheap() {
    let n = 2000;
    let ps: Vec<Parameter> = (1..=n).map(|k| param(&format!("p{k}"), json!(k))).collect();
    let slots: Vec<String> = (1..=n).map(|k| format!("{{{{{k}}}}}")).collect();
    let mut template = slots.concat();
    template.push_str(&"{{1}}".repeat(4 * 1024 * 1024 / 5));
    let start = std::time::Instant::now();
    // Above the default parameter cap (D57 g), which this test is not about.
    let mut c = cfg();
    c.max_function_io = n;
    assert_eq!(parameters(&params(&template, ps), &c), NONE);
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn parameters_reject_zero_parameters() {
    one_problem(
        &check_params(&params("no slots", vec![])),
        &["no parameters"],
    );
}

#[test]
fn parameters_reject_duplicate_descriptions() {
    let ps = vec![param("apples", json!(3)), param("apples", json!(4))];
    one_problem(
        &check_params(&params("{{1}} {{2}}", ps)),
        &["duplicate", "\"apples\""],
    );
}

#[test]
fn parameters_reject_empty_description() {
    let ps = vec![param("apples", json!(3)), param(" ", json!(4))];
    one_problem(
        &check_params(&params("{{1}} {{2}}", ps)),
        &["{{2}}", "description"],
    );
}

#[test]
fn parameters_reject_empty_format_example() {
    let mut ps = two();
    ps[0].format_example = String::new();
    one_problem(
        &check_params(&params("{{1}} {{2}}", ps)),
        &["{{1}}", "format_example"],
    );
}

// ---- Phase 4 ----

fn func(id: &str, desc: &str, calls: &[&str]) -> PlannedFunction {
    PlannedFunction {
        id: id.into(),
        description: desc.into(),
        inputs: vec!["apples in the morning".into()],
        outputs: vec![format!("result of {id}")],
        calls: calls.iter().map(|s| (*s).to_owned()).collect(),
    }
}

fn plan_of(functions: Vec<PlannedFunction>, order: &[&str], root: &str) -> Plan {
    Plan {
        functions,
        order: order.iter().map(|s| (*s).to_owned()).collect(),
        root: root.into(),
        granularity: Granularity::Medium,
    }
}

/// `root` calls `add` and `mul`; `mul` calls `add`.
fn good_plan() -> Plan {
    plan_of(
        vec![
            func("root", "compute the total apples picked", &["add", "mul"]),
            func("add", "add two counts", &[]),
            func("mul", "multiply a count by a factor", &["add"]),
        ],
        &["add", "mul", "root"],
        "root",
    )
}

fn p2() -> Parameters {
    params("{{1}} {{2}}", two())
}

#[track_caller]
fn plan_problem(p: &Plan, needles: &[&str]) {
    let problems = plan(p, &p2(), &cfg());
    assert_ne!(problems, NONE, "expected a problem with {needles:?}");
    assert!(
        problems
            .iter()
            .any(|p| needles.iter().all(|n| p.contains(n))),
        "no problem mentions all of {needles:?}: {problems:?}"
    );
}

#[test]
fn plan_valid() {
    assert_eq!(plan(&good_plan(), &p2(), &cfg()), Vec::<String>::new());
}

#[test]
fn function_io_count_capped() {
    let cap = cfg().max_function_io;
    let at_cap: Vec<String> = (0..cap).map(|i| format!("value number {i}")).collect();
    let mut p = good_plan();
    p.functions[1].inputs.clone_from(&at_cap);
    p.functions[1].outputs = at_cap;
    assert_eq!(plan(&p, &p2(), &cfg()), NONE, "exactly the cap is allowed");
    p.functions[1].inputs.push("one value too many".into());
    plan_problem(&p, &["\"add\"", "17 inputs", "cap of 16"]);
    let mut p = good_plan();
    p.functions[2].outputs = (0..=cap).map(|i| format!("value number {i}")).collect();
    plan_problem(&p, &["\"mul\"", "17 outputs", "cap of 16"]);
}

/// M5/13 A3 (D72 a): the root stores exactly one output, the final answer; zero or two are a
/// plan problem (B is re-asked). A helper may list several.
#[test]
fn plan_root_lists_exactly_one_output() {
    let mut p = good_plan();
    p.functions[2].outputs = vec!["the product".into(), "the remainder".into()];
    assert_eq!(
        plan(&p, &p2(), &cfg()),
        NONE,
        "a helper may list two outputs"
    );
    let mut p = good_plan();
    p.functions[0].outputs = vec!["total hours".into(), "whole hours and minutes".into()];
    plan_problem(
        &p,
        &[
            "the root \"root\"",
            "2 outputs",
            "exactly one output, the final answer",
        ],
    );
    let problems = plan(&p, &p2(), &cfg());
    assert_eq!(problems.len(), 1, "{problems:?}");
    p.functions[0].outputs = vec![];
    plan_problem(
        &p,
        &[
            "the root \"root\"",
            "0 outputs",
            "exactly one output, the final answer",
        ],
    );
}

#[test]
fn plan_rejects_duplicate_ids() {
    let mut p = good_plan();
    p.functions[2].id = "add".into();
    plan_problem(&p, &["duplicate function id", "\"add\""]);
}

#[test]
fn plan_rejects_duplicate_descriptions() {
    let mut p = good_plan();
    p.functions[2].description = "add two counts".into();
    plan_problem(&p, &["duplicate", "description", "\"add two counts\""]);
}

#[test]
fn plan_rejects_unknown_callee() {
    let mut p = good_plan();
    p.functions[1].calls = vec!["ghost".into()];
    plan_problem(&p, &["\"add\"", "unknown", "\"ghost\""]);
}

#[test]
fn plan_rejects_self_call() {
    let mut p = good_plan();
    p.functions[1].calls = vec!["add".into()];
    plan_problem(&p, &["cycle", "\"add\""]);
}

#[test]
fn plan_rejects_cycle() {
    let mut p = good_plan();
    p.functions[1].calls = vec!["mul".into()];
    plan_problem(&p, &["cycle", "\"mul\""]);
}

#[test]
fn plan_rejects_missing_root() {
    let mut p = good_plan();
    p.root = "nope".into();
    plan_problem(&p, &["root", "\"nope\"", "not a function"]);
}

#[test]
fn plan_rejects_called_root() {
    let mut p = good_plan();
    p.functions[1].calls = vec!["root".into()];
    plan_problem(&p, &["root \"root\"", "called by \"add\""]);
}

#[test]
fn plan_rejects_unreachable_function() {
    let mut p = good_plan();
    p.functions.push(func("orphan", "count the pears", &[]));
    p.order.insert(0, "orphan".into());
    let problems = plan(&p, &p2(), &cfg());
    one_problem(&problems, &["\"orphan\"", "not reachable"]);
}

#[test]
fn plan_rejects_order_not_a_permutation() {
    let mut p = good_plan();
    p.order = vec!["add".into(), "root".into()];
    plan_problem(&p, &["order", "\"mul\"", "missing"]);
    let mut p = good_plan();
    p.order = vec!["add".into(), "add".into(), "mul".into(), "root".into()];
    plan_problem(&p, &["order", "\"add\"", "more than once"]);
    let mut p = good_plan();
    p.order = vec!["add".into(), "mul".into(), "ghost".into(), "root".into()];
    plan_problem(&p, &["order", "\"ghost\"", "unknown"]);
}

#[test]
fn plan_rejects_callee_after_caller() {
    let mut p = good_plan();
    p.order = vec!["mul".into(), "add".into(), "root".into()];
    one_problem(&plan(&p, &p2(), &cfg()), &["\"add\"", "after", "\"mul\""]);
}

#[test]
fn plan_rejects_order_not_ending_with_root() {
    let mut p = good_plan();
    p.functions[0].calls = vec!["add".into()];
    p.functions[2].calls = vec!["add".into()];
    p.functions
        .push(func("top", "sum everything", &["root", "mul"]));
    p.root = "top".into();
    p.order = vec!["add".into(), "root".into(), "top".into(), "mul".into()];
    plan_problem(&p, &["order", "end with the root \"top\""]);
}

#[test]
fn plan_function_cap() {
    let mut c = cfg();
    c.max_functions = 3;
    assert_eq!(plan(&good_plan(), &p2(), &c), NONE);
    c.max_functions = 2;
    let problems = plan(&good_plan(), &p2(), &c);
    one_problem(&problems, &["3 functions", "2"]);
}

#[test]
fn plan_rejects_parameter_value_in_description() {
    let mut p = good_plan();
    p.functions[1].description = "add 3 to the count".into();
    one_problem(
        &plan(&p, &p2(), &cfg()),
        &["\"add\"", "\"3\"", "apples in the morning"],
    );
}

#[test]
fn plan_value_must_be_a_standalone_token() {
    let ps = params(
        "{{1}} {{2}}",
        vec![param("a count", json!(2)), param("a name", json!("Ann"))],
    );
    for ok in [
        "compute 12 sums",
        "compute 2.5 percent",
        "compute 1.2 percent",
        "plan x2",
        "for Annie",
        "the 2nd count",
    ] {
        let mut p = good_plan();
        p.functions[1].description = ok.into();
        assert_eq!(plan(&p, &ps, &cfg()), NONE, "{ok}");
    }
    for bad in [
        "add 2 counts",
        "(2)",
        "2",
        "greet ann now",
        "greet ANN now",
        "count: 2.",
    ] {
        let mut p = good_plan();
        p.functions[1].description = bad.into();
        assert_eq!(plan(&p, &ps, &cfg()).len(), 1, "{bad}");
    }
}

#[test]
fn plan_ignores_non_scalar_and_empty_values() {
    let ps = params(
        "{{1}} {{2}} {{3}} {{4}}",
        vec![
            param("the counts", json!([2, 3])),
            param("a flag", json!(true)),
            param("nothing", json!(null)),
            param("blank", json!("")),
        ],
    );
    let mut p = good_plan();
    p.functions[1].description = "add 2 and 3 when true".into();
    assert_eq!(plan(&p, &ps, &cfg()), NONE);
}

#[test]
fn plan_rejects_empty_plan() {
    let p = plan_of(vec![], &[], "root");
    plan_problem(&p, &["no functions"]);
}

// ---- round 1: numerals, ids, text, calls ----

fn one_param(value: Value) -> Parameters {
    params("{{1}}", vec![param("the price", value)])
}

fn plan_with_desc(desc: &str) -> Plan {
    let mut p = good_plan();
    p.functions[1].description = desc.into();
    p
}

#[test]
fn numeric_value_matches_however_written() {
    let cases: [(Value, &[&str]); 5] = [
        // `,3456` is not a thousands group, so the numeral is 12.
        (json!(12), &["sizes 12,3456"]),
        (
            json!(2.5),
            &[
                "multiply the count by 2.50 dollars",
                "pay $2.50 each",
                "use 2.5",
            ],
        ),
        (
            json!(1000),
            &[
                "round 1000 up",
                "round 1,000 up",
                "cap at 1000.0",
                "cap at 1000.00.",
            ],
        ),
        (json!(1000.0), &["round 1000 up", "over 1,000"]),
        (json!(-3), &["add -3 to it"]),
    ];
    for (value, descs) in cases {
        let ps = one_param(value.clone());
        for d in descs {
            let problems = plan(&plan_with_desc(d), &ps, &cfg());
            assert_eq!(problems.len(), 1, "{value} in {d:?}: {problems:?}");
            assert!(problems[0].contains("the price"), "{problems:?}");
        }
    }
}

#[test]
fn numeric_value_does_not_match_other_numbers() {
    let cases: [(Value, &[&str]); 3] = [
        (
            json!(2),
            &[
                "compute 12 sums",
                "take 2.5",
                "take 1.2",
                "x2",
                "the 2nd",
                "2,000 items",
            ],
        ),
        (
            json!(1000),
            &["10000 items", "1,0000 items", "100.0", "v1000"],
        ),
        (json!(2.5), &["take 2.55", "take 12.5", "take 2,5"]),
    ];
    for (value, descs) in cases {
        let ps = one_param(value.clone());
        for d in descs {
            assert_eq!(
                plan(&plan_with_desc(d), &ps, &cfg()),
                NONE,
                "{value} in {d:?}"
            );
        }
    }
}

#[test]
fn string_value_overlapping_occurrence_is_found() {
    let ps = one_param(json!("2 2"));
    assert_eq!(plan(&plan_with_desc("x2 2 2"), &ps, &cfg()).len(), 1);
}

#[test]
fn ids_must_be_lowercase_identifiers() {
    for bad in [
        "Root",
        "a b",
        "../x",
        "1a",
        "a-b",
        "a.b",
        "",
        "\u{e9}t\u{e9}",
    ] {
        let d = decomp(vec![op(bad, vec![])]);
        one_problem(
            &decomposition(&d, &cfg()),
            &["operation id", "is not of the form"],
        );
        let mut p = good_plan();
        p.functions[1].id = bad.into();
        plan_problem(&p, &["function id", "is not of the form"]);
    }
    let long = "a".repeat(MAX_ID_BYTES + 1);
    one_problem(
        &decomposition(&decomp(vec![op(&long, vec![])]), &cfg()),
        &["is not of the form"],
    );
    let ok = "a".repeat(MAX_ID_BYTES);
    assert_eq!(
        decomposition(&decomp(vec![op(&ok, vec![]), op("o_1", vec![])]), &cfg()),
        NONE
    );
}

#[test]
fn texts_reject_control_and_format_characters() {
    for bad in [
        "add\u{202E} counts",
        "add\ncounts",
        "add\u{0}counts",
        "add\u{200B}counts",
    ] {
        let mut o = op("a", vec![]);
        o.description = bad.into();
        one_problem(
            &decomposition(&decomp(vec![o.clone()]), &cfg()),
            &["\"a\": description", "U+"],
        );
        o.description = "ok".into();
        o.inputs = vec![bad.into()];
        one_problem(&decomposition(&decomp(vec![o]), &cfg()), &["input", "U+"]);

        let mut ps = two();
        ps[1].description = bad.into();
        one_problem(
            &check_params(&params("{{1}} {{2}}", ps)),
            &["{{2}} description", "U+"],
        );
        let mut ps = two();
        ps[0].valid_range = bad.into();
        one_problem(
            &check_params(&params("{{1}} {{2}}", ps)),
            &["{{1}} valid_range", "U+"],
        );

        let mut p = good_plan();
        p.functions[1].description = bad.into();
        plan_problem(&p, &["\"add\": description", "U+"]);
        let mut p = good_plan();
        p.functions[1].outputs = vec![bad.into()];
        plan_problem(&p, &["\"add\": output", "U+"]);
        let mut p = good_plan();
        p.functions[1].inputs = vec![bad.into()];
        plan_problem(&p, &["\"add\": input", "U+"]);
    }
}

#[test]
fn texts_have_a_byte_cap() {
    let mut c = cfg();
    c.max_text_bytes = 10;
    let mut o = op("a", vec![]);
    o.description = "x".repeat(10);
    assert_eq!(decomposition(&decomp(vec![o.clone()]), &c), NONE);
    o.description = "x".repeat(11);
    one_problem(
        &decomposition(&decomp(vec![o]), &c),
        &["11 bytes", "cap of 10"],
    );
    let mut ps = two();
    ps[0].format_example = "x".repeat(11);
    ps[0].description = "apples".into();
    ps[0].valid_range = String::new();
    ps[1].description = "pears".into();
    ps[1].valid_range = String::new();
    one_problem(
        &parameters(&params("{{1}} {{2}}", ps), &c),
        &["format_example", "11 bytes"],
    );
    let mut p = good_plan();
    for f in &mut p.functions {
        f.description = f.id.clone();
        f.inputs = vec![];
        f.outputs = vec!["y".repeat(11)];
    }
    assert_eq!(plan(&p, &p2(), &c).len(), 3);
}

#[test]
fn plan_rejects_duplicate_callee() {
    let mut p = good_plan();
    p.functions[0].calls = vec!["add".into(), "mul".into(), "add".into()];
    one_problem(
        &plan(&p, &p2(), &cfg()),
        &["\"root\" calls \"add\" more than once"],
    );
}

#[test]
fn plan_reports_cycle_away_from_the_first_function() {
    let p = plan_of(
        vec![
            func("leaf", "count leaves", &[]),
            func("root", "compute the total", &["a", "leaf"]),
            func("a", "step a", &["b"]),
            func("b", "step b", &["a"]),
        ],
        &["leaf", "a", "b", "root"],
        "root",
    );
    plan_problem(&p, &["call cycle"]);
}

#[test]
fn blank_descriptions_are_rejected() {
    let mut o = op("a", vec![]);
    o.description = " ".into();
    one_problem(
        &decomposition(&decomp(vec![o]), &cfg()),
        &["\"a\": description is empty"],
    );
    let mut p = good_plan();
    p.functions[1].description = String::new();
    plan_problem(&p, &["\"add\": description is empty"]);
}

// ---- round 2 ----

#[test]
fn leading_dot_decimal_value_is_found() {
    let ps = one_param(json!(0.5));
    assert_eq!(
        plan(&plan_with_desc("multiply the count by .5"), &ps, &cfg()).len(),
        1
    );
}

#[test]
fn leading_dot_decimal_is_not_another_value() {
    let ps = one_param(json!(5));
    assert_eq!(
        plan(&plan_with_desc("multiply the count by .5"), &ps, &cfg()),
        NONE
    );
}

#[test]
fn minus_after_a_word_is_not_a_sign() {
    let ps = one_param(json!(3));
    assert_eq!(
        plan(&plan_with_desc("compute n-3 for the row"), &ps, &cfg()).len(),
        1
    );
    let ps = one_param(json!(-3));
    assert_eq!(
        plan(&plan_with_desc("compute n-3 for the row"), &ps, &cfg()),
        NONE
    );
}

/// One code point from each Unicode Cf range (start and end), plus U+2028/U+2029.
const FORMAT_CHARS: [u32; 32] = [
    0xAD, 0x600, 0x605, 0x61C, 0x6DD, 0x70F, 0x890, 0x891, 0x8E2, 0x180E, 0x200B, 0x200F, 0x202A,
    0x202E, 0x2060, 0x2064, 0x2066, 0x206F, 0xFEFF, 0xFFF9, 0xFFFB, 0x110BD, 0x110CD, 0x13430,
    0x1343F, 0x1BCA0, 0x1BCA3, 0x1D173, 0x1D17A, 0xE0001, 0x2028, 0x2029,
];

#[test]
fn every_format_range_is_rejected() {
    let tags = [0xE0020_u32, 0xE0041, 0xE007F];
    for cp in FORMAT_CHARS.iter().chain(&tags) {
        let c = char::from_u32(*cp).unwrap();
        let mut p = good_plan();
        p.functions[1].description = format!("add two co{c}unts");
        let problems = plan(&p, &p2(), &cfg());
        assert_eq!(problems.len(), 1, "U+{cp:04X}: {problems:?}");
        assert!(problems[0].contains(&format!("U+{cp:04X}")), "{problems:?}");
    }
    // Ordinary non-ASCII text is fine.
    let mut p = good_plan();
    p.functions[1].description = "add two counts — café, naïve, 日本".into();
    assert_eq!(plan(&p, &p2(), &cfg()), NONE);
}

#[test]
fn whitespace_valid_range_is_treated_like_empty() {
    let mut ps = two();
    ps[0].valid_range = "   ".into();
    ps[1].valid_range = String::new();
    assert_eq!(check_params(&params("{{1}} {{2}}", ps)), NONE);
}

/// M4/15b H (C11): value independence finds numerals written with an exponent and compares
/// integers exactly (D57 o).
#[test]
fn exponents_and_large_integers_in_value_independence() {
    let found = |value: Value, desc: &str| plan(&plan_with_desc(desc), &one_param(value), &cfg());
    for (value, desc) in [
        (json!(1000), "add 1e3 units"),
        (json!(1000), "add 1E3 units"),
        (json!(1000), "add 1e+3 units"),
        (json!(1000), "add 1.0e3 units"),
        (json!(0.001), "add 1e-3 units"),
        (json!(-1000), "add -1e3 units"),
        (json!(1000.0), "add 1e3 units"),
        (json!(9_007_199_254_740_993_u64), "cap at 9007199254740993"),
        (
            json!(9_007_199_254_740_993_u64),
            "cap at 9,007,199,254,740,993",
        ),
        (json!(0), "start at -0"),
        // Integral decimal and exponent forms are compared exactly (round 1, Codex 5).
        (
            json!(9_007_199_254_740_993_u64),
            "cap at 9007199254740993e0",
        ),
        (
            json!(9_007_199_254_740_993_u64),
            "cap at 9007199254740993.0",
        ),
        (
            json!(9_007_199_254_740_993_u64),
            "cap at 90071992547409.93e2",
        ),
        (json!(1000), "cap at 10000e-1"),
        // Zero however written (round 2).
        (json!(0), "start at 0e-5"),
        (json!(0), "start at 0.0e-3"),
        (json!(0), "start at 0.000"),
        (json!(0), "start at 0e999"),
    ] {
        assert_eq!(found(value.clone(), desc).len(), 1, "{value} in {desc:?}");
    }
    for (value, desc) in [
        // 2^53 + 1 is not 2^53, though both are the same f64.
        (json!(9_007_199_254_740_993_u64), "cap at 9007199254740992"),
        (json!(9_007_199_254_740_992_u64), "cap at 9007199254740993"),
        (
            json!(9_007_199_254_740_993_u64),
            "cap at 9007199254740992e0",
        ),
        (
            json!(9_007_199_254_740_993_u64),
            "cap at 9007199254740992.0",
        ),
        (json!(1000), "cap at 1000.5"),
        (json!(1000), "cap at 1e999"),
        (json!(1000), "add 1e4 units"),
        (json!(1000), "add 1e3x units"),
        (json!(3), "add 3eggs"),
        (json!(1000), "the e3 key"),
        (json!(1), "add 1e units"),
    ] {
        assert_eq!(found(value.clone(), desc), NONE, "{value} in {desc:?}");
    }
}

/// D67 b (Codex r1 B2): tuple equality by value: numbers exactly (`2` is `2.0`, 2^53 + 1 is not
/// 2^53 as a float), arrays and objects element by element, other values as written.
#[test]
fn same_value_compares_numbers_by_value_recursively() {
    use contract::{same_tuple, same_value};
    let same = [
        (json!(2), json!(2.0)),
        (json!([1, [2, 3.0]]), json!([1.0, [2, 3]])),
        (json!({"a": 1, "b": [2]}), json!({"b": [2.0], "a": 1.0})),
        (json!("x"), json!("x")),
        (json!(true), json!(true)),
    ];
    for (a, b) in &same {
        assert!(same_value(a, b), "{a} = {b}");
    }
    let differ = [
        (json!(2), json!(3)),
        (
            json!(9_007_199_254_740_993_u64),
            json!(9_007_199_254_740_992.0),
        ),
        (json!([1, 2]), json!([1, 3])),
        (json!([1, 2]), json!([1, 2, 3])),
        (json!([1]), json!({"a": 1})),
        (json!({"a": 1}), json!({"a": 2})),
        (json!({"a": 1}), json!({"b": 1})),
        (json!({"a": 1}), json!({"a": 1, "b": 2})),
        (json!({"a": 1, "b": 2}), json!({"a": 1})),
        (json!("x"), json!("y")),
        (json!(1), json!("1")),
    ];
    for (a, b) in &differ {
        assert!(!same_value(a, b), "{a} != {b}");
    }
    assert!(same_tuple(&[json!(12), json!(2)], &[json!(12), json!(2.0)]));
    assert!(!same_tuple(&[json!(12)], &[json!(12), json!(2)]));
}

// ---- 09a A3: a slot glued to a word or another slot ----

/// The build's Phase 3 rule ([`parameters_for`]) for `template` over two parameters, with a
/// one-sentence input (so the slots-only rule never fires).
fn build_check(template: &str) -> Vec<String> {
    parameters_for(&params(template, two()), "How many apples?", &cfg())
}

/// 09a A3: a slot directly before or after a word character (Unicode alphanumeric or `_`) or
/// another slot is one problem naming the slot; the loader's rule ([`parameters`]) is unchanged.
#[test]
fn glued_slots_are_refused_by_the_build_rule_only() {
    let cases: &[(&str, &str)] = &[
        ("Ann picks {{1}}kg and {{2}} more.", "{{1}}"),
        ("Ann picks x{{1}} and {{2}} more.", "{{1}}"),
        ("Ann picks {{1}}_ and {{2}} more.", "{{1}}"),
        ("Ann picks {{1}} and {{2}}é more.", "{{2}}"),
        ("Ann picks {{1}}2 and {{2}} more.", "{{1}}"),
        ("Ann picks 中{{1}} and {{2}} more.", "{{1}}"),
        ("Ann picks {{1}}{{2}} apples.", "{{2}}"),
        // Joined to a digit by one `.` or `,` (R1): one numeral once rendered.
        ("Ann picks {{1}}.5 kg and {{2}} more.", "{{1}}"),
        ("Ann picks 0.{{1}} kg and {{2}} more.", "{{1}}"),
        ("Ann picks 3,{{1}} kg and {{2}} more.", "{{1}}"),
        ("Ann picks {{1}},5 kg and {{2}} more.", "{{1}}"),
        // Two slots joined by one `.` or `,` (09a r3, T-m1): one numeral once rendered
        // (`$3.25`), named by the second slot.
        ("Ann pays ${{1}}.{{2}} in total.", "{{2}}"),
        ("Ann pays {{1}},{{2}} euros.", "{{2}}"),
    ];
    for (template, slot) in cases {
        let p = build_check(template);
        assert_eq!(p.len(), 1, "{template}: {p:?}");
        assert!(
            p[0].contains(slot) && p[0].contains("glued"),
            "{template}: {p:?}"
        );
        assert_eq!(check_params(&params(template, two())), NONE, "{template}");
    }
    // A slot glued on both sides is still one problem.
    assert_eq!(build_check("a{{1}}b {{2}}.").len(), 1);
}

/// 09a A3: slots next to spaces, punctuation or symbols, or at either end, are accepted.
#[test]
fn slots_next_to_punctuation_or_symbols_are_accepted() {
    for template in [
        "Ann picks {{1}} kg, then {{2}} kg.",
        "Ann pays ${{1}}, then {{2}}% more.",
        "Ann picks ({{1}}) apples, then {{2}}.",
        "Ann picks {{1}}, then {{2}}.",
        "{{1}} apples, then {{2}}",
        "Ann picks {{1}}\u{a0}apples and {{2}}\napples.",
        // A `.` or `,` with no digit on its far side (R1).
        "Ann picks {{1}}. Then {{2}}.",
        "Ann picks {{1}}, 5 more and {{2}}.",
        "Ann picks x. {{1}} and {{2}}.",
        "Ann picks {{1}}.. {{2}}.",
        // Two slots joined by a hyphen or by `.`/`,` and a space stay two values (09a r3).
        "Ann picks {{1}}-{{2}} apples.",
        "Ann picks {{1}}, {{2}} apples.",
    ] {
        assert_eq!(build_check(template), NONE, "{template}");
    }
    // A stray `}}` right after a slot is its own problem, not a glued one.
    let p = build_check("Ann picks {{1}}}} apples and {{2}}.");
    one_problem(&p, &["stray"]);
}

/// 09a A3: glued-slot problems count toward the template's capped problems (D57 e): with 25
/// glued occurrences, 20 are kept and one line counts the rest exactly.
#[test]
fn glued_slot_problems_count_in_the_template_cap() {
    let template = format!("{} {{{{2}}}}.", "x{{1}} ".repeat(25));
    let p = build_check(&template);
    assert_eq!(p.len(), MAX_PROBLEMS + 1, "{p:?}");
    assert!(p[..MAX_PROBLEMS].iter().all(|m| m.contains("glued")));
    assert_eq!(p[MAX_PROBLEMS], "… and 5 more problems");
    // Shared with the other template problems: 19 malformed slots and two glued ones.
    let mixed = format!("{} x{{{{1}}}} x{{{{2}}}}", "{{x}} ".repeat(19));
    let p = build_check(&mixed);
    assert_eq!(p.len(), MAX_PROBLEMS + 1, "{p:?}");
    assert_eq!(p[MAX_PROBLEMS], "… and 1 more problems");
}
