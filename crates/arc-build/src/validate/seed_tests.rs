// `BuilderConfig` is `#[non_exhaustive]`; tests set fields on defaults.
#![allow(clippy::field_reassign_with_default)]

//! 09c C1: the seed match (D68 d), through the build's seeded Phase 3 rule
//! ([`parameters_seeded`]).

use serde_json::{Value, json};

use super::*;
use crate::artifacts::Parameter;

/// The seeded Phase 3 rule for `template` with `values` over `query` (the input is the query,
/// one sentence, so the slots-only rule never fires).
fn seeded(template: &str, values: &[Value], query: &str) -> Vec<String> {
    let parameters = (values.iter().enumerate())
        .map(|(i, v)| Parameter {
            description: format!("value {}", i + 1),
            value: v.clone(),
            format_example: "3".into(),
            valid_range: String::new(),
        })
        .collect();
    let p = Parameters {
        template: template.into(),
        parameters,
    };
    parameters_seeded(&p, query, query, &BuilderConfig::default(), &MARKERS)
}

/// The marker scan, as a scan argument.
const MARKERS: fn(&str) -> bool = arc_llm::has_secret_marker;

const MISMATCH: &str = "does not give back the query";

#[track_caller]
fn matches(template: &str, values: &[Value], query: &str) {
    assert_eq!(seeded(template, values, query), Vec::<String>::new());
}

/// The one seed-match problem.
#[track_caller]
fn refused(template: &str, values: &[Value], query: &str) -> String {
    let problems = seeded(template, values, query);
    let found: Vec<&String> = problems.iter().filter(|p| p.contains(MISMATCH)).collect();
    assert_eq!(found.len(), 1, "{template:?} over {query:?}: {problems:?}");
    found[0].clone()
}

#[test]
fn a_changed_operator_is_refused_and_the_right_template_accepted() {
    let q = "What is the sum of 5 and 3?";
    let v = [json!(5), json!(3)];
    let p = refused("What is the difference between {{1}} and {{2}}?", &v, q);
    assert!(p.contains("byte 12"), "{p}");
    matches("What is the sum of {{1}} and {{2}}?", &v, q);
}

#[test]
fn swapped_values_are_refused() {
    refused("{{1}} minus {{2}}", &[json!(3), json!(5)], "5 minus 3");
    matches("{{1}} minus {{2}}", &[json!(5), json!(3)], "5 minus 3");
}

#[test]
fn a_whitespace_difference_in_a_literal_is_refused() {
    let p = refused("Ann has {{1}}  apples.", &[json!(3)], "Ann has 3 apples.");
    // The excerpts are JSON strings, so the difference shows.
    assert!(p.contains("byte 10"), "{p}");
    assert!(p.contains(r#"the query has "apples.""#), "{p}");
    assert!(p.contains(r#"the template has " apples.""#), "{p}");
    refused("Ann\nhas {{1}} apples.", &[json!(3)], "Ann has 3 apples.");
    // Leading and trailing whitespace of both texts does not count.
    matches(
        " Ann has {{1}} apples.\n",
        &[json!(3)],
        "\tAnn has 3 apples. ",
    );
}

/// D68 d (amended after round-1 Codex #2): a sign is the value's (`{{1}}` with -5) or literal
/// text (`-{{1}}` with 5); either renders the query exactly.
#[test]
fn a_sign_is_the_values_or_literal_text() {
    matches("Take {{1}} now.", &[json!(-5)], "Take -5 now.");
    matches("Take -{{1}} now.", &[json!(5)], "Take -5 now.");
    refused("Take {{1}} now.", &[json!(5)], "Take -5 now.");
    refused("Take -{{1}} now.", &[json!(-5)], "Take -5 now.");
    refused("Take {{1}} now.", &[json!(-5)], "Take -$5 now.");
    matches("Go -{{1}} now.", &[json!("x")], "Go -x now.");
}

/// D68 d's residual: a number slot stands for its value's shortest JSON form only, so a seed
/// that writes the number another way cannot match.
#[test]
fn a_number_slot_stands_for_its_shortest_form_only() {
    matches("It costs ${{1}}.", &[json!(2.5)], "It costs $2.5.");
    refused("It costs ${{1}}.", &[json!(2.5)], "It costs $2.50.");
    refused("{{1}} people", &[json!(1000)], "1,000 people");
    refused("{{1}} people", &[json!(1000)], "1e3 people");
    refused("Add {{1}} now", &[json!(5)], "Add 5.0 now");
    refused("Add {{1}} now", &[json!(2.5)], "Add 2.51 now");
    // The slot stands for the whole numeral: a longer one does not match its prefix.
    refused("{{1}} items", &[json!(1)], "1,500 items");
    refused("Add {{1}} now", &[json!(5)], "Add 5kg now");
}

/// Round-1 Codex #2 (blocker): a number's spelling can carry meaning its value loses. With
/// the value 2.5 this seed's template would serve "How many decimal places does 2.5 have?"
/// with the seed's answer (2), so it is refused.
#[test]
fn a_seed_whose_number_spelling_differs_is_refused() {
    let p = refused(
        "How many decimal places does {{1}} have?",
        &[json!(2.5)],
        "How many decimal places does 2.50 have?",
    );
    // "2.5" renders and matches; the query goes on with "0".
    assert!(p.contains(r#"byte 32, the query has "0 have?""#), "{p}");
    matches(
        "How many decimal places does {{1}} have?",
        &[json!(2.5)],
        "How many decimal places does 2.5 have?",
    );
}

#[test]
fn text_repeated_and_list_slots_render_exactly() {
    matches(
        "{{1}} has {{2}} apples; {{1}} eats one.",
        &[json!("Ann  Lee"), json!(3)],
        "Ann  Lee has 3 apples; Ann  Lee eats one.",
    );
    refused(
        "{{1}} has {{2}} apples.",
        &[json!("Ann Lee"), json!(3)],
        "Ann  Lee has 3 apples.",
    );
    matches(
        "Sum {{1}} please",
        &[json!([3, 4, 5])],
        "Sum [3,4,5] please",
    );
    // The residual (D68 d): a list written as prose cannot match.
    refused(
        "Sum {{1}} please",
        &[json!([3, 4, 5])],
        "Sum 3, 4 and 5 please",
    );
    // A rendering of the right length but other text is compared, not skipped over.
    refused("{{1}} picks apples.", &[json!("Bob")], "Ann picks apples.");
    refused(
        "Sum {{1}} please",
        &[json!([3, 4, 6])],
        "Sum [3,4,5] please",
    );
    refused("Is it {{1}}?", &[json!(false)], "Is it true?");
}

#[test]
fn extra_or_missing_query_text_is_refused() {
    refused(
        "Ann has {{1}} apples.",
        &[json!(3)],
        "Ann has 3 apples. How many?",
    );
    refused(
        "Ann has {{1}} apples. How many?",
        &[json!(3)],
        "Ann has 3 apples.",
    );
}

#[test]
fn a_rendering_longer_than_the_query_is_a_problem_not_a_panic() {
    let long = "x".repeat(10_000);
    refused("Say {{1}}", &[json!(long)], "Say x");
    let mut cfg = BuilderConfig::default();
    cfg.max_query_bytes = 16;
    let p = Parameters {
        template: "Say {{1}}".into(),
        parameters: vec![Parameter {
            description: "word".into(),
            value: json!("y".repeat(100)),
            format_example: "y".into(),
            valid_range: String::new(),
        }],
    };
    let problems = parameters_seeded(&p, "Say y", "Say y", &cfg, &MARKERS);
    assert!(
        problems.iter().any(|p| p.contains(MISMATCH)),
        "{problems:?}"
    );
}

#[test]
fn the_problem_quotes_capped_excerpts_never_the_whole_query() {
    let tail = "é".repeat(200);
    let q = format!("Ann has 3 pears and {tail}");
    let p = refused(
        "Ann has {{1}} apples and {{2}}",
        &[json!(3), json!(tail)],
        &q,
    );
    assert!(!p.contains(&q) && !p.contains(&tail), "{p}");
    for excerpt in p.split('"').skip(1).step_by(2) {
        assert!(excerpt.len() <= 64, "{excerpt:?} in {p}");
    }
    assert!(p.contains("pears and éé"), "{p}");
}

#[test]
fn at_most_three_failure_points_then_a_note() {
    // After a failure the walk resumes at the next literal piece's first occurrence.
    let q = "a 1 b 2 c 3 d 4 e 5 f 6 g";
    let v: Vec<Value> = (1..=6).map(|i| json!(i)).collect();
    let p = refused("A {{1}} b {{2}} C {{3}} d {{4}} E {{5}} f {{6}} G", &v, q);
    assert_eq!(p.matches("byte ").count(), 3, "{p}");
    assert!(p.contains("more"), "{p}");
    let q = "a 1 b 2 c 3 d 4 e 5 f";
    let p = refused("A {{1}} b {{2}} C {{3}} d {{4}} e {{5}} f", &v[..5], q);
    assert_eq!(p.matches("byte ").count(), 2, "{p}");
    assert!(p.contains("byte 0") && p.contains("byte 8"), "{p}");
    assert!(!p.contains("more"), "{p}");
}

/// Codex r2 8: after a failure the walk resumes from the failure point, never at an earlier
/// copy of the next literal, so a slot that matches is not reported.
#[test]
fn recovery_never_moves_back_before_the_failure() {
    let p = refused(
        "A x then Y {{1}} x {{2}}",
        &[json!(1), json!(2)],
        "A x then Z 1 x 2",
    );
    assert_eq!(p.matches("byte ").count(), 1, "{p}");
    assert!(p.contains("byte 9") && !p.contains("(slot"), "{p}");
}

/// Codex r2 1 (D68 b): a template that may hold a secret is not quoted back; the query
/// excerpt (scanned at input, D67 b) still is.
#[test]
fn a_template_holding_a_secret_marker_is_not_quoted() {
    let marker = ["sk", "ant", "api03", "SYNTHETIC"].join("-");
    let template = format!("Ann has {{{{1}}}} apples. {marker}");
    let p = refused(&template, &[json!(3)], "Ann has 3 apples. How many?");
    assert!(!p.contains(&marker) && !p.contains("sk-ant"), "{p}");
    assert!(
        p.contains("not quoted") && p.contains(r#""How many?""#),
        "{p}"
    );
    // A scan the caller supplies (a live client's) withholds it too.
    let params = Parameters {
        template: "Ann has {{1}} apples. KEY".into(),
        parameters: vec![Parameter {
            description: "n".into(),
            value: json!(3),
            format_example: "3".into(),
            valid_range: String::new(),
        }],
    };
    let q = "Ann has 3 apples. How many?";
    let quoted = seed_match(&params, q, 4096, &|_| false).join(" ");
    assert!(quoted.contains("KEY"), "{quoted}");
    let withheld = seed_match(&params, q, 4096, &|t| t.contains("KEY")).join(" ");
    assert!(
        !withheld.contains("KEY") && withheld.contains("not quoted"),
        "{withheld}"
    );
}

#[test]
fn a_failing_slot_is_named() {
    let p = refused("Ann has {{1}} apples.", &[json!(4)], "Ann has 3 apples.");
    assert!(p.contains("byte 8") && p.contains("slot {{1}}"), "{p}");
}

#[test]
fn the_unseeded_rules_do_not_apply_it() {
    let p = Parameters {
        template: "What is the difference of {{1}}?".into(),
        parameters: vec![Parameter {
            description: "n".into(),
            value: json!(5),
            format_example: "5".into(),
            valid_range: String::new(),
        }],
    };
    let cfg = BuilderConfig::default();
    assert_eq!(parameters(&p, &cfg), Vec::<String>::new());
    assert_eq!(
        parameters_for(&p, "What is the sum of 5?", &cfg),
        Vec::<String>::new()
    );
    assert_eq!(
        parameters_seeded(
            &p,
            "What is the sum of 5?",
            "What is the sum of 5?",
            &cfg,
            &MARKERS
        )
        .len(),
        1
    );
}

/// r3 Codex 3: the match is the rendering against the query under the fast accept's
/// comparison, so a text value's own edge whitespace at either end of the template is
/// trimmed with the rendering, as serve trims it.
#[test]
fn edge_text_slot_whitespace_matches_the_rendered_seed() {
    matches("Ask {{1}}", &[json!("Ann ")], "Ask Ann ");
    matches("{{1}} asks", &[json!(" Ann")], " Ann asks");
    // Inside the query a value's whitespace still counts.
    refused("Ask {{1}} now", &[json!("Ann ")], "Ask Ann now");
}

/// r3 Codex 4: the template is rendered as serve renders it, edge whitespace included, under
/// `max_query_bytes`; a rendering serve would refuse as over cap is a problem here too.
#[test]
fn seed_and_serve_agree_at_render_cap() {
    let mut cfg = BuilderConfig::default();
    cfg.max_query_bytes = 8;
    let p = |template: &str| Parameters {
        template: template.into(),
        parameters: vec![Parameter {
            description: "n".into(),
            value: json!(5),
            format_example: "5".into(),
            valid_range: String::new(),
        }],
    };
    assert_eq!(
        parameters_seeded(&p("   Add {{1}}"), "Add 5", "Add 5", &cfg, &MARKERS),
        Vec::<String>::new()
    );
    let problems = parameters_seeded(&p("    Add {{1}}"), "Add 5", "Add 5", &cfg, &MARKERS);
    assert!(
        problems.len() == 1 && problems[0].contains("cap of 8 bytes"),
        "{problems:?}"
    );
}

/// Reviewer tests m2 (09c r1): an excerpt whose 64th byte falls inside a character is cut back
/// to the previous boundary (63 bytes here, `"pears "` and 19 three-byte characters), never
/// past it.
#[test]
fn excerpt_cuts_back_inside_a_multibyte_char() {
    let tail = "日".repeat(30);
    let q = format!("Ann has 3 pears {tail}");
    let p = refused("Ann has {{1}} apples", &[json!(3)], &q);
    let want = format!("the query has \"pears {}\"…", "日".repeat(19));
    assert!(p.contains(&want), "{p}");
}

/// Reviewer tests m2 (09c r1): only a cut excerpt carries the `…` mark.
#[test]
fn only_a_cut_excerpt_is_marked() {
    let p = refused("Ann has {{1}} apples", &[json!(3)], "Ann has 3 pears");
    assert!(
        p.contains("the query has \"pears\" where") && !p.contains('…'),
        "{p}"
    );
}

/// Reviewer tests m3 (09c r1): the walk resumes only at a non-empty literal piece; the empty
/// piece after a final slot is not a resume point, so one difference is reported once.
#[test]
fn resume_skips_the_empty_piece_after_a_final_slot() {
    let p = refused("Add {{1}} to {{2}}", &[json!(5), json!(3)], "Add 5 plus 3");
    assert_eq!(p.matches("byte ").count(), 1, "{p}");
    assert!(p.contains("byte 6") && !p.contains("its end"), "{p}");
}

/// Reviewer tests m4 (09c r1): a `{{` that starts no slot is text, both in the rendering and
/// in the walk that places the failure points.
#[test]
fn stray_braces_are_text_in_the_seed_match() {
    let one = Parameter {
        description: "n".into(),
        value: json!(5),
        format_example: "5".into(),
        valid_range: String::new(),
    };
    let p = Parameters {
        template: "Say {{x } {{1}} now".into(),
        parameters: vec![one],
    };
    assert_eq!(
        seed_match(&p, "Say {{x } 5 now", 4096, &MARKERS),
        Vec::<String>::new()
    );
    let got = seed_match(&p, "Say {{x } 6 now", 4096, &MARKERS);
    assert!(got.len() == 1 && got[0].contains("slot {{1}}"), "{got:?}");
}

/// Codex r1 M4, rust m1 (09c): a slot at an edge of the rendering loses its value's
/// whitespace at that edge, as `same_text` trims the whole rendering, so the walk does not
/// blame a correct edge slot and reports the real difference.
#[test]
fn edge_slot_whitespace_reports_the_actual_literal_difference() {
    let p = refused("{{1}} pays", &[json!(" Ann")], " Ann plays");
    assert!(p.contains("byte 6") && !p.contains("(slot"), "{p}");
    let p = refused("{{1}} x", &[json!(" a")], "a y");
    assert!(p.contains("byte 2") && !p.contains("(slot"), "{p}");
    let p = refused("x {{1}}", &[json!("a ")], "y a");
    assert!(p.contains("byte 0") && !p.contains("(slot"), "{p}");
    // After a resume, a correct last slot whose value ends in whitespace is not blamed.
    let p = refused("A b {{1}} d {{2}}", &[json!(1), json!("e ")], "A z 1 d e");
    assert_eq!(p.matches("byte ").count(), 1, "{p}");
    assert!(p.contains("byte 2") && !p.contains("(slot"), "{p}");
    // A last slot's trailing whitespace goes, its leading whitespace stays.
    let p = refused("Ask {{1}}", &[json!(" Ann ")], "Ask Bob");
    assert!(p.contains("byte 4") && p.contains("(slot {{1}})"), "{p}");
}

/// Codex r1 M5 (09c, spec C1 as amended in round-1 triage): the excerpts are budgeted by their
/// size as sent, so the problem, with its offsets, fits the smallest supported
/// `max_reply_bytes` however escape-heavy the texts are.
#[test]
fn escape_heavy_excerpts_fit_the_smallest_reply_cap() {
    for unit in ["<", "\\", "\"", "\u{1}"] {
        let noise = unit.repeat(64);
        let q = format!("{noise} a 1 b 2 c 3 d 4 e");
        let template = format!("X{noise} A {{{{1}}}} b {{{{2}}}} C {{{{3}}}} d {{{{4}}}} E");
        let v: Vec<Value> = (1..=4).map(|i| json!(i)).collect();
        let p = refused(&template, &v, &q);
        let sent = prompts::sent_text_len(&p);
        assert!(sent <= crate::phases::LONE_PROBLEM_BYTES, "{sent}: {p}");
        assert_eq!(p.matches("byte ").count(), 3, "{p}");
        assert!(p.contains("at query byte 0,"), "{p}");
    }
    // A single short failure keeps its excerpts whole.
    let p = refused("Ann has {{1}} apples.", &[json!(4)], "Ann has 3 apples.");
    assert!(p.contains(r#"the query has "3 apples.""#), "{p}");
}

/// 09c r2 G3 (reviewer-tests r2-m3): the budget invariant itself. Three failure points, each
/// with escape-heavy text on both sides and the template quoted, so all six excerpts fill
/// their share: the problem as sent still stays within `LONE_PROBLEM_BYTES`.
#[test]
fn three_escape_heavy_failure_points_stay_within_the_lone_problem_bound() {
    for unit in ["<", "\\", "\"", "\u{1}", "日本"] {
        let n = unit.repeat(200);
        let template =
            format!("{n}A{n} {{{{1}}}} b {{{{2}}}} {n}C{n} {{{{3}}}} d {{{{4}}}} {n}E{n}");
        let q = format!("{n}a{n} 1 b 2 {n}c{n} 3 d 4 {n}e{n}");
        let v: Vec<Value> = (1..=4).map(|i| json!(i)).collect();
        let p = refused(&template, &v, &q);
        assert_eq!(p.matches("byte ").count(), 3, "{p}");
        // All six excerpts quoted, each from its failure point (none withheld).
        assert!(!p.contains("not quoted"), "{p}");
        for (t, q) in [("A", "a"), ("C", "c"), ("E", "e")] {
            assert!(
                p.contains(&format!("the query has \"{q}"))
                    && p.contains(&format!("the template has \"{t}")),
                "{unit:?}: {p}"
            );
        }
        let sent = prompts::sent_text_len(&p);
        assert!(
            sent <= crate::phases::LONE_PROBLEM_BYTES,
            "{unit:?}: {sent}: {p}"
        );
    }
}

/// 09c r2 G7 (reviewer-tests n3): a slot right after a stray brace (`{{{1}}}`) renders as a slot
/// with the stray braces as text, while Phase 3 refuses such a template as a malformed slot
/// before the seed match walks it (so the walk's `pieces` never sees one).
#[test]
fn a_slot_after_a_stray_brace() {
    let five = [json!(5)];
    let r = crate::render::render("Pay {{{1}}} now", &five, 64).unwrap();
    assert_eq!(r.text, "Pay {5} now");
    // A query the rendering does not give back: a seed match run anyway would add a mismatch.
    let problems = seeded("Pay {{{1}}} now", &five, "Pay {6} now");
    assert!(
        problems.iter().any(|p| p.contains("malformed slot"))
            && !problems.iter().any(|p| p.contains(MISMATCH)),
        "{problems:?}"
    );
}
