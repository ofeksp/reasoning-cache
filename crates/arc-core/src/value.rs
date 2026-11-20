//! Values that semantic functions consume and produce.
//!
//! Paper §2.1: a semantic function is `f: Context → dict[str, Any]`, "a dictionary
//! mapping natural-language descriptions to values". Decision D6
//! (`docs/ARCHITECTURE.md`): `Any` is [`serde_json::Value`] and the dictionary is a
//! [`serde_json::Map`], exposed here as [`Outputs`].

pub use serde_json::Value;

/// The `dict[str, Any]` a semantic function returns and a `do` payload carries
/// (§2.1; D6): natural-language description → value.
///
/// The workspace builds `serde_json` without `preserve_order` (M2 record/replay
/// relies on sorted keys), so an `Outputs` map iterates in key order, not
/// insertion order.
pub type Outputs = serde_json::Map<String, Value>;
