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
/// Iteration order is whatever [`serde_json::Map`] yields. Under the current
/// workspace features (no `serde_json/preserve_order`, which M2 record/replay
/// relies on) that is key order, not insertion order. It is set by Cargo feature
/// unification, so do not rely on either order.
pub type Outputs = serde_json::Map<String, Value>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outputs_map_is_key_ordered() {
        // If this fails, serde_json/preserve_order got unified on (e.g. via an M2
        // dependency); revisit D6 and payload tie-breaking.
        let mut o = Outputs::new();
        o.insert("b".into(), Value::from(1));
        o.insert("a".into(), Value::from(2));
        let keys: Vec<&str> = o.keys().map(String::as_str).collect();
        assert_eq!(keys, ["a", "b"]);
    }
}
