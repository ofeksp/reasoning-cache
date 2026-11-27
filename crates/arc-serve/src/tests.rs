//! 08d's tests (spec `docs/slices/M5/08-invocation-serve.md`, "Tests to add first", 08d).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod calibration;
mod calls;
mod checks;
mod dispatch;
mod inspected;
mod is1;
mod r3;
mod r3_calls;
mod r4;
mod review;
mod review2;
mod review3;
mod serve;

use std::sync::Arc;

use arc_build::{
    Condition, Contract, Contracts, EntryRecord, Kind, ParameterSpec, Relation, Shape,
};
use arc_core::{Outputs, Value};
use serde_json::json;

/// A profile id (64 lower hex) for tests.
const PROFILE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn contract(kind: Kind, shape: Shape, min: Option<i64>, max: Option<i64>) -> Contract {
    Contract {
        kind,
        shape,
        min: min.map(Into::into),
        max: max.map(Into::into),
    }
}

fn scalar(kind: Kind) -> Contract {
    contract(kind, Shape::Scalar, None, None)
}

fn spec(description: &str) -> ParameterSpec {
    serde_json::from_value(json!({
        "description": description,
        "format_example": "1",
        "valid_range": "any",
    }))
    .unwrap()
}

/// An entry with parameters `p1`, `p2`, ... under `contracts`, answer output `answer` (a
/// non-negative integer), and the given tested tuples.
struct EntryBuilder {
    template: String,
    contracts: Vec<Contract>,
    conditions: Vec<Condition>,
    other_conditions: bool,
    answer: Contract,
    answer_output: Option<&'static str>,
    tested: Vec<Vec<Value>>,
}

fn entry(template: &str, contracts: Vec<Contract>) -> EntryBuilder {
    EntryBuilder {
        template: template.to_owned(),
        contracts,
        conditions: Vec::new(),
        other_conditions: false,
        answer: contract(Kind::Integer, Shape::Scalar, Some(0), None),
        answer_output: Some("answer"),
        tested: vec![vec![json!("never")]],
    }
}

impl EntryBuilder {
    fn tested(mut self, tested: Vec<Vec<Value>>) -> Self {
        self.tested = tested;
        self
    }

    fn other_conditions(mut self) -> Self {
        self.other_conditions = true;
        self
    }

    fn condition(mut self, relation: Relation, first: usize, second: usize) -> Self {
        self.conditions.push(Condition {
            relation,
            first,
            second,
        });
        self
    }

    fn answer(mut self, answer: Contract, output: Option<&'static str>) -> Self {
        self.answer = answer;
        self.answer_output = output;
        self
    }

    fn build(self) -> Arc<EntryRecord> {
        let n = self.contracts.len();
        let parameters = (1..=n).map(|i| spec(&format!("p{i}"))).collect();
        let contracts = Contracts {
            parameters: self.contracts,
            answer: self.answer,
            conditions: self.conditions,
            other_conditions: self.other_conditions,
        };
        Arc::new(EntryRecord::for_tests(
            &self.template,
            parameters,
            contracts,
            self.answer_output,
            self.tested,
        ))
    }
}

/// T's payload: `p1`, `p2`, ... in order.
/// A temporary directory only its owner can use (0700), whatever the process umask: the
/// store key (D45) and the guard's ledger (D18) refuse a group- or world-writable directory,
/// and `tempfile::tempdir()` follows the umask (group-writable under Ubuntu's 002).
fn private_tempdir() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let mut builder = tempfile::Builder::new();
    builder.permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir().unwrap()
}

fn outputs(values: &[Value]) -> Outputs {
    (values.iter().enumerate())
        .map(|(i, v)| (format!("p{}", i + 1), v.clone()))
        .collect()
}

#[test]
fn reason_codes_are_distinct_kebab_case() {
    use crate::Reason as R;
    let all = [
        R::NoEntry,
        R::BelowThreshold,
        R::AmbiguousMatch,
        R::ExtractionInvalid,
        R::ExtractionError,
        R::ValueType,
        R::ValueRange,
        R::Condition,
        R::UncheckedCondition,
        R::RenderTooLarge,
        R::UnexplainedNumber,
        R::ValueNotInQuestion,
        R::RunFailed,
        R::CacheFault,
        R::AnswerMissing,
        R::AnswerKind,
        R::NotEquivalent,
        R::EquivalenceUncertain,
        R::CacheCap,
    ];
    let codes: Vec<&str> = all.iter().map(|r| r.code()).collect();
    assert_eq!(codes.len(), 19, "the spec lists 19 codes");
    for code in &codes {
        assert!(
            code.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'),
            "{code}"
        );
    }
    let mut sorted = codes.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), codes.len());
    assert_eq!(
        crate::Reason::UnexplainedNumber.to_string(),
        "unexplained-number"
    );
    assert_eq!(
        crate::Reason::ValueNotInQuestion.code(),
        "value-not-in-question"
    );
}
