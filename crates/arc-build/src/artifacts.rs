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

/// The machine-checkable side of Phase 3 (D67 a): one [`Contract`] per parameter, in slot
/// order, the answer's contract and the conditions between parameters. §2.2.1 Phase 3 gives a
/// parameter a description, a format example and a valid range in prose; these contracts are
/// this project's addition, so the host can check a value with no model (Stage 2 here, serve
/// later: [`crate::validate::contract`]). They are kept apart from [`Parameters`], so what
/// Phases 4 and 5 send about the parameters is unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contracts {
    /// `parameters[i]` is the contract of slot `{{i+1}}`.
    pub parameters: Vec<Contract>,
    /// What every valid instance's final answer is (e.g. a whole number of apples, at least 0).
    pub answer: Contract,
    /// Conditions between parameters that the host checks.
    pub conditions: Vec<Condition>,
    /// Whether a `valid_range` states any restriction, on one parameter or between several,
    /// that the contracts and the listed [`Relation`]s cannot express ("a multiple of 5"), so
    /// the host cannot check it.
    pub other_conditions: bool,
}

/// The kind, shape and inclusive bounds of a value (D67 a): of every scalar leaf of a
/// parameter's value, or of the final answer. Only numeric kinds have bounds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contract {
    /// The kind of every scalar leaf.
    pub kind: Kind,
    /// How the leaves are arranged.
    pub shape: Shape,
    /// Inclusive lower bound of every leaf, if any (a manifest must write it, null for none:
    /// D45 b, D67 b).
    #[serde(deserialize_with = "Option::deserialize")]
    pub min: Option<serde_json::Number>,
    /// Inclusive upper bound of every leaf, if any (required as `min`).
    #[serde(deserialize_with = "Option::deserialize")]
    pub max: Option<serde_json::Number>,
}

/// The kind of a scalar leaf (D67 a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A JSON number with no fractional part, within ±2^53.
    Integer,
    /// A finite number.
    Number,
    /// A finite number in currency units (2.5 for "$2.50").
    Money,
    /// A finite number: the number before `%` (25 for "25%").
    Percent,
    /// A non-blank string of at most 256 bytes, without `{{` or control characters.
    Text,
    /// `true` or `false`.
    Boolean,
    /// A list, table or record whose leaves differ (a name column beside counts): each leaf
    /// a number or a text leaf; no bounds.
    Mixed,
}

/// How a value's scalar leaves are arranged (D67 a; the value shapes of D61 e).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    /// One scalar.
    Scalar,
    /// A list of scalars.
    List,
    /// Rows of scalars (a list of lists).
    Table,
    /// Named scalar fields (an object).
    Record,
}

/// A relation between two numeric scalar parameters that the host checks (D67 a).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    /// `first × second` is a whole number.
    IntegralProduct,
    /// `first ÷ second` is a whole number (`second` is not 0).
    IntegralQuotient,
    /// `first ≤ second`.
    AtMost,
}

/// `relation(first, second)`, the parameters named by slot number (`{{first}}`, from 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// The relation.
    pub relation: Relation,
    /// The first slot, from 1.
    pub first: usize,
    /// The second slot, from 1.
    pub second: usize,
}

impl Kind {
    /// Every kind.
    pub const ALL: [Self; 7] = [
        Self::Integer,
        Self::Number,
        Self::Money,
        Self::Percent,
        Self::Text,
        Self::Boolean,
        Self::Mixed,
    ];

    /// The name B writes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Money => "money",
            Self::Percent => "percent",
            Self::Text => "text",
            Self::Boolean => "boolean",
            Self::Mixed => "mixed",
        }
    }

    /// Whether its leaves are numbers (and may have bounds).
    pub fn is_numeric(self) -> bool {
        !matches!(self, Self::Text | Self::Boolean | Self::Mixed)
    }
}

impl Shape {
    /// Every shape.
    pub const ALL: [Self; 4] = [Self::Scalar, Self::List, Self::Table, Self::Record];

    /// The name B writes.
    pub fn name(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::List => "list",
            Self::Table => "table",
            Self::Record => "record",
        }
    }
}

impl Relation {
    /// Every relation.
    pub const ALL: [Self; 3] = [Self::IntegralProduct, Self::IntegralQuotient, Self::AtMost];

    /// The name B writes.
    pub fn name(self) -> &'static str {
        match self {
            Self::IntegralProduct => "integral_product",
            Self::IntegralQuotient => "integral_quotient",
            Self::AtMost => "at_most",
        }
    }
}

/// What B writes in Phase 3 (D67 a, amending D37 and D61 e): [`Parameters`] and [`Contracts`]
/// in one object. Every name (kind, shape, relation) and slot number is read as written and
/// checked by the host ([`crate::validate::contract`]), so a wrong one is re-asked; D61's
/// reply checker refuses the schema `enum` keyword.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParametersReply {
    pub(crate) template: String,
    pub(crate) parameters: Vec<ParameterReply>,
    pub(crate) answer: ContractReply,
    pub(crate) conditions: Vec<ConditionReply>,
    pub(crate) other_conditions: bool,
}

/// One parameter of a [`ParametersReply`]: a [`Parameter`]'s fields and its contract's.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ParameterReply {
    pub(crate) description: String,
    pub(crate) value: Value,
    pub(crate) format_example: String,
    pub(crate) valid_range: String,
    pub(crate) kind: String,
    pub(crate) shape: String,
    pub(crate) min: Option<serde_json::Number>,
    pub(crate) max: Option<serde_json::Number>,
}

/// A [`Contract`] as B writes it (names unchecked).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContractReply {
    pub(crate) kind: String,
    pub(crate) shape: String,
    pub(crate) min: Option<serde_json::Number>,
    pub(crate) max: Option<serde_json::Number>,
}

/// A [`Condition`] as B writes it (name and slot numbers unchecked).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConditionReply {
    pub(crate) name: String,
    pub(crate) first: serde_json::Number,
    pub(crate) second: serde_json::Number,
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
    /// Phase 3's contracts (D67 a).
    pub contracts: Contracts,
    /// Phase 4.
    pub plan: Plan,
}
