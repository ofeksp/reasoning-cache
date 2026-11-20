//! The slice-03 types are reachable from the crate root.

use arc_core::{ContextError, Layer, LoadHit, Outputs, Value};
use arc_embed::{Embedder, FakeEmbedder};

#[test]
fn value_outputs_layer_are_reexported_from_root() -> Result<(), ContextError> {
    let e = FakeEmbedder::new(64)?;
    let mut o = Outputs::new();
    o.insert("x".into(), Value::from(1));
    let layer = Layer::from_map(&e, &o)?;
    let hit: Option<LoadHit<'_>> = layer.load(&e.embed_one("x")?, 0.0)?;
    assert_eq!(hit.map(|h| h.value), Some(&Value::from(1)));
    // `Value` and `Outputs` are serde_json's types (D6), not wrappers.
    let out = layer.into_outputs();
    let _: &serde_json::Map<String, Value> = &out;
    Ok(())
}
