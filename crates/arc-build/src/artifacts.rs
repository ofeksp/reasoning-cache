//! B's phase artifacts (§2.2.1 Phases 1–4). B writes them as strict JSON: every struct
//! rejects unknown fields, and all fields are required (D37). [`crate::validate`] checks the
//! rules serde cannot.

use arc_core::Value;
use serde::{Deserialize, Serialize};

use crate::config::Granularity;

/// Phase 1, input–output isolation (§2.2.1): the user input and the final answer, separated
/// from S's transcript. `expected_output` is the correctness reference of Phase 5: J judges
/// the plan's root against it (`Reference::expected_answer`, D41 d); helpers are judged against
/// the transcript alone, and root validation checks the root against the golden label (D44 c).
/// Phase 1 refuses one over J's expected-answer cap (D57 k).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Isolation {
    /// The problem as the user gave it, without S's working.
    pub input: String,
    /// The final answer S reached.
    pub expected_output: String,
}

/// Phase 2, decomposition (§2.2.1): S's reasoning as a hierarchy of imperative operations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decomposition {
    /// Top-level operations, in order.
    pub operations: Vec<Operation>,
}

/// One imperative operation of a [`Decomposition`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    /// Unique id within the whole decomposition.
    pub id: String,
    /// What to do, in the imperative ("add the morning and afternoon apples").
    pub description: String,
    /// The basic inputs (values from the user input) this operation consumes.
    pub inputs: Vec<String>,
    /// Sub-operations, in order. Absent at the deepest level Phase 2's schema allows, read as
    /// none (D61 e); an empty list is not written either, so the artifact handed on is never
    /// larger than the reply it came from (the reply cap measures both).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<Operation>,
    /// Whether this is a reusable sub-computation (a candidate for its own function).
    pub reusable: bool,
}

/// Phase 3, parameter recognition (§2.2.1): the template `q({{1}}, …, {{n}})` and its
/// parameters. `parameters[i]` fills slot `{{i+1}}`. A collection is one parameter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameters {
    /// The input with each parameter value replaced by its slot `{{k}}` (ASCII form of the
    /// paper's `•k`, D37).
    pub template: String,
    /// One per slot, in slot order.
    pub parameters: Vec<Parameter>,
}

/// One parameter of a [`Parameters`] template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    /// What the value is ("apples picked in the morning"); unique within the template.
    pub description: String,
    /// The concrete value in this input.
    pub value: Value,
    /// An example of the format ("12", "[3, 4]").
    pub format_example: String,
    /// Which values are valid ("a non-negative integer").
    pub valid_range: String,
}

/// A tool of the source model that Phase 4 may plan around (§2.2.1 Phase 4; none in the
/// demo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolDescription {
    /// Tool name.
    pub name: String,
    /// What it does.
    pub description: String,
}

/// Phase 4, planning (§2.2.1): the functions to implement, bottom-up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// The functions, in any order.
    pub functions: Vec<PlannedFunction>,
    /// Implementation order: every callee before its callers, ending with `root`.
    pub order: Vec<String>,
    /// The entry function's id.
    pub root: String,
    /// The granularity it was planned at (set by the host, not by B).
    pub granularity: Granularity,
}

/// What B writes in Phase 4: a [`Plan`] without the granularity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanReply {
    pub(crate) functions: Vec<PlannedFunction>,
    pub(crate) order: Vec<String>,
    pub(crate) root: String,
}

impl PlanReply {
    pub(crate) fn at(self, granularity: Granularity) -> Plan {
        Plan {
            functions: self.functions,
            order: self.order,
            root: self.root,
            granularity,
        }
    }
}

/// One function of a [`Plan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedFunction {
    /// Unique id within the plan.
    pub id: String,
    /// What it computes, in natural language: its future registry key. Must not mention a
    /// parameter's concrete value (§2.2.1 Phase 4).
    pub description: String,
    /// Descriptions of the inputs it loads.
    pub inputs: Vec<String>,
    /// Descriptions of the outputs it stores.
    pub outputs: Vec<String>,
    /// Ids of the functions it calls.
    pub calls: Vec<String>,
}

/// All four artifacts of one analysis, as [`crate::Builder::analyze`] returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Analysis {
    /// Phase 1.
    pub isolation: Isolation,
    /// Phase 2.
    pub decomposition: Decomposition,
    /// Phase 3.
    pub parameters: Parameters,
    /// Phase 4.
    pub plan: Plan,
}
