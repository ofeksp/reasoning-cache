//! D66 A5: the stop rule on hand-made records.

use super::*;

use FunctionOutcome::{Accepted, Failed, Interrupted};

fn record(attempt: u8, outcome: FunctionOutcome, tries: usize) -> FunctionRecord {
    let mut t = vec![TryOutcome::Judge; tries];
    if let Some(last) = t.last_mut() {
        *last = match outcome {
            Accepted => TryOutcome::Accepted,
            Failed => TryOutcome::Build,
            Interrupted => TryOutcome::Interrupted,
        };
    }
    FunctionRecord {
        attempt,
        function: format!("f{tries}"),
        outcome,
        tries: t,
        wall: Duration::ZERO,
    }
}

fn attempt(attempt: u8, planned: usize) -> AttemptSummary {
    AttemptSummary {
        attempt,
        wall: Duration::ZERO,
        planned: Some(planned),
        phases: PhaseTimes::default(),
        root: None,
    }
}

fn accepted(tries: &[usize]) -> Vec<FunctionRecord> {
    tries.iter().map(|&t| record(1, Accepted, t)).collect()
}

/// A rule that only the median can trip (the share limit at 100%).
fn median_only(limit: u32) -> StopRule {
    StopRule {
        median_tries_limit: limit,
        failing_tries: 5,
        failing_share_percent: 100,
    }
}

fn stop(reasons: Vec<StopReason>) -> StopVerdict {
    StopVerdict::Stop { reasons }
}

const CONTINUE: StopVerdict = StopVerdict::Continue {
    nothing_to_judge: false,
};

#[test]
fn defaults_are_the_documented_limits() {
    let rule = StopRule::default();
    assert_eq!(
        (
            rule.median_tries_limit,
            rule.failing_tries,
            rule.failing_share_percent
        ),
        (3, 5, 30)
    );
    assert_eq!(crate::BuilderConfig::default().stop_rule, rule);
}

#[test]
fn the_median_of_odd_and_even_counts() {
    assert_eq!(MedianTries::of(&[]).map(|m| m.halves), None);
    assert_eq!(MedianTries::of(&[4]).map(|m| m.halves), Some(8));
    assert_eq!(MedianTries::of(&[5, 1, 3]).map(|m| m.halves), Some(6));
    assert_eq!(MedianTries::of(&[1, 9, 2, 8, 3]).map(|m| m.halves), Some(6));
    // Even: the mean of the two middle values, unsorted input.
    assert_eq!(MedianTries::of(&[4, 1, 3, 9]).map(|m| m.halves), Some(7));
    assert_eq!(MedianTries::of(&[2, 2]).map(|m| m.halves), Some(4));
}

#[test]
fn the_median_arm_is_strictly_above_its_limit() {
    let a = [attempt(1, 4)];
    // 3 and 4: median 3.5 > 3.
    let v = verdict(&median_only(3), &accepted(&[3, 4]), &a);
    assert_eq!(
        v,
        stop(vec![StopReason::MedianTries {
            median: MedianTries { halves: 7 }
        }])
    );
    assert!(v.to_string().contains("median tries 3.5"), "{v}");
    // Exactly 3: continue.
    assert_eq!(verdict(&median_only(3), &accepted(&[3, 3]), &a), CONTINUE);
    assert_eq!(
        verdict(&median_only(3), &accepted(&[1, 3, 5]), &a),
        CONTINUE
    );
    // Odd count, 4 > 3.
    let v = verdict(&median_only(3), &accepted(&[1, 4, 9]), &a);
    assert_eq!(
        v,
        stop(vec![StopReason::MedianTries {
            median: MedianTries { halves: 8 }
        }])
    );
    // Interrupted records are not samples: (1, 1) and a 9-try interrupted one.
    let mut f = accepted(&[1, 1]);
    f.push(record(1, Interrupted, 9));
    f.push(record(1, Interrupted, 9));
    assert_eq!(verdict(&median_only(1), &f, &a), CONTINUE);
    // Failed records are samples.
    let mut f = accepted(&[1]);
    f.push(record(1, Failed, 5));
    f.push(record(1, Failed, 5));
    let v = verdict(&median_only(3), &f, &[attempt(1, 100)]);
    assert_eq!(
        v,
        stop(vec![StopReason::MedianTries {
            median: MedianTries { halves: 10 }
        }])
    );
}

#[test]
fn the_share_arm_counts_planned_functions_and_is_strict() {
    let rule = StopRule {
        median_tries_limit: 100,
        ..StopRule::default()
    };
    // 3 failing of 10 planned (7 not started): exactly 30%, continue.
    let f: Vec<FunctionRecord> = (0..3).map(|_| record(1, Failed, 5)).collect();
    assert_eq!(verdict(&rule, &f, &[attempt(1, 10)]), CONTINUE);
    // 3 of 9: 33% > 30%, stop.
    assert_eq!(
        verdict(&rule, &f, &[attempt(1, 9)]),
        stop(vec![StopReason::FailingShare {
            attempt: 1,
            failing: 3,
            planned: 9
        }])
    );
    assert!(rule.share_over(31, 100) && !rule.share_over(30, 100));
    assert!(!rule.share_over(0, 0));
}

#[test]
fn failing_is_failed_or_accepted_above_n() {
    let rule = StopRule {
        median_tries_limit: 100,
        failing_tries: 5,
        failing_share_percent: 30,
    };
    let a = [attempt(1, 3)];
    // Accepted at try 6 with N = 5 is failing (1 of 3 > 30%); at try 5 it is not.
    let one = |outcome, tries| verdict(&rule, &[record(1, outcome, tries)], &a);
    let tripped = stop(vec![StopReason::FailingShare {
        attempt: 1,
        failing: 1,
        planned: 3,
    }]);
    assert_eq!(one(Accepted, 6), tripped);
    assert_eq!(one(Accepted, 5), CONTINUE);
    // Failed (exhausted or refused) at any try count is failing.
    assert_eq!(one(Failed, 1), tripped);
    // Interrupted is excluded, whatever its tries.
    assert_eq!(
        one(Interrupted, 9),
        StopVerdict::Continue {
            nothing_to_judge: true
        }
    );
    let r = record(1, Failed, 2);
    assert!(r.counted() && r.failing(5));
    let r = record(1, Interrupted, 9);
    assert!(!r.counted() && !r.failing(5));
}

#[test]
fn nothing_counted_is_continue_with_a_note() {
    let v = verdict(&StopRule::default(), &[], &[attempt(1, 3)]);
    assert_eq!(
        v,
        StopVerdict::Continue {
            nothing_to_judge: true
        }
    );
    assert!(v.to_string().contains("nothing to judge"), "{v}");
    let empty = BuildSummary::empty(StopRule::default(), Duration::from_millis(7));
    assert_eq!(empty.verdict, v);
    assert!(empty.functions.is_empty() && empty.attempts.is_empty());
}

#[test]
fn both_reasons_and_every_attempt_are_reported() {
    let rule = StopRule::default();
    // Attempt 1: 2 failed of 3; attempt 2: 1 accepted at 4 tries of 2 planned. Tries 5, 5, 4:
    // median 5 > 3.
    let f = vec![
        record(1, Failed, 5),
        record(1, Failed, 5),
        record(2, Accepted, 4),
    ];
    let v = verdict(&rule, &f, &[attempt(1, 3), attempt(2, 2)]);
    assert_eq!(
        v,
        stop(vec![
            StopReason::MedianTries {
                median: MedianTries { halves: 10 }
            },
            StopReason::FailingShare {
                attempt: 1,
                failing: 2,
                planned: 3
            },
        ])
    );
    // A share is per attempt: attempt 2's 0 of 2 does not trip.
    let f = vec![record(1, Accepted, 1), record(2, Failed, 1)];
    let v = verdict(&rule, &f, &[attempt(1, 1), attempt(2, 4)]);
    assert_eq!(v, CONTINUE);
}

#[test]
fn the_recorder_keeps_open_records_as_interrupted() {
    let rule = StopRule::default();
    let rec = Recorder::new(Instant::now(), rule);
    // Nothing reached a model call yet: empty.
    rec.attempt_started(1);
    assert_eq!(rec.summary().attempts.len(), 0);
    let budget = crate::test_support::budget(&crate::BuilderConfig::default());
    rec.begin(Instant::now(), rule, Arc::clone(&budget));
    budget.mark_reached();
    rec.attempt_started(1);
    drop(rec.phase(Phase::Isolation));
    rec.planned(2);
    rec.function_started("first");
    rec.try_started();
    rec.try_ended(TryOutcome::Build);
    rec.try_started();
    rec.try_ended(TryOutcome::Accepted);
    rec.function_ended(Accepted);
    rec.function_started("second");
    rec.try_started();
    // Dropped here: the second function stays interrupted with its one try.
    let s = rec.summary();
    assert_eq!(s.functions.len(), 2);
    assert_eq!(
        s.functions[0].tries,
        [TryOutcome::Build, TryOutcome::Accepted]
    );
    assert_eq!(s.functions[0].outcome, Accepted);
    assert_eq!(s.functions[1].tries, [TryOutcome::Interrupted]);
    assert_eq!(s.functions[1].outcome, Interrupted);
    let a = &s.attempts[0];
    assert!(a.phases.isolation.is_some());
    assert_eq!(a.phases.decomposition, None);
    assert_eq!(a.planned, Some(2));
    assert_eq!(s.save, None);
    assert_eq!(rec.early_stop(), None);
}

/// D66 "Function record": a function ended by a refused try (B's reply invalid, truncated or a
/// model refusal) is `failed`; one ended by a transport, budget or judge error is `interrupted`.
#[test]
fn a_refused_try_fails_the_function_and_other_errors_interrupt_it() {
    let builder = |source: PhaseError| -> Result<(), ImplementError> {
        Err(ImplementError::Builder {
            function: "f".into(),
            source: Box::new(source),
        })
    };
    let phase = Phase::Implementation;
    let invalid = PhaseError::Invalid {
        phase,
        attempts: 3,
        problems: vec![],
    };
    assert_eq!(FunctionOutcome::of(&builder(invalid)), Failed);
    assert_eq!(
        FunctionOutcome::of(&builder(PhaseError::Truncated { phase })),
        Failed
    );
    let transport = PhaseError::Llm {
        phase,
        source: arc_llm::LlmError::Setup(arc_llm::SetupError::NoRuntime),
    };
    assert_eq!(FunctionOutcome::of(&builder(transport)), Interrupted);
    let judge: Result<(), ImplementError> = Err(ImplementError::Judge {
        function: "f".into(),
        source: Box::new(PhaseError::Truncated { phase }),
    });
    assert_eq!(FunctionOutcome::of(&judge), Interrupted);
    let exhausted: Result<(), ImplementError> = Err(ImplementError::Exhausted {
        function: "f".into(),
        iterations: 5,
        feedback: vec![],
    });
    assert_eq!(FunctionOutcome::of(&exhausted), Failed);
    assert_eq!(FunctionOutcome::of(&Ok::<(), ImplementError>(())), Accepted);
}
