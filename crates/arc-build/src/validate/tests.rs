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
    assert_eq!(isolation(&iso("How many apples?", "7")), NONE);
}

#[test]
fn isolation_rejects_empty_input() {
    one_problem(&isolation(&iso("  ", "7")), &["input"]);
}

#[test]
fn isolation_rejects_empty_expected_output() {
    one_problem(&isolation(&iso("How many?", "\n")), &["expected_output"]);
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
    one_problem(&decomposition(&d, &cfg()), &["empty id"]);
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
        parameters(&params("Ann picks {{1}} then {{2}} apples.", two())),
        NONE
    );
    assert_eq!(
        parameters(&params("{{1}} and {{2}}, total of {{1}}+{{2}}", two())),
        NONE
    );
}

#[test]
fn parameters_reject_missing_slot() {
    one_problem(
        &parameters(&params("Ann picks {{1}} apples.", two())),
        &["{{2}}", "missing"],
    );
}

#[test]
fn parameters_reject_slot_out_of_range() {
    one_problem(
        &parameters(&params("{{1}} {{2}} {{3}}", two())),
        &["{{3}}", "1..=2"],
    );
    one_problem(&parameters(&params("{{0}} {{1}} {{2}}", two())), &["{{0}}"]);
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
        let p = parameters(&params(&t, two()));
        assert_eq!(p.len(), 1, "{bad}: {p:?}");
        assert!(p[0].contains("malformed"), "{bad}: {p:?}");
    }
}

#[test]
fn parameters_reject_stray_closing_braces() {
    one_problem(
        &parameters(&params("{{1}} {{2}} oops }}", two())),
        &["stray", "}}"],
    );
}

#[test]
fn parameters_reject_zero_parameters() {
    one_problem(&parameters(&params("no slots", vec![])), &["no parameters"]);
}

#[test]
fn parameters_reject_duplicate_descriptions() {
    let ps = vec![param("apples", json!(3)), param("apples", json!(4))];
    one_problem(
        &parameters(&params("{{1}} {{2}}", ps)),
        &["duplicate", "\"apples\""],
    );
}

#[test]
fn parameters_reject_empty_description() {
    let ps = vec![param("apples", json!(3)), param(" ", json!(4))];
    one_problem(
        &parameters(&params("{{1}} {{2}}", ps)),
        &["{{2}}", "description"],
    );
}

#[test]
fn parameters_reject_empty_format_example() {
    let mut ps = two();
    ps[0].format_example = String::new();
    one_problem(
        &parameters(&params("{{1}} {{2}}", ps)),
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
