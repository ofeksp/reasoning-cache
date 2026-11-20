//! The Context: a stack of memory layers (paper §2.1; D11, D12).
//!
//! §2.1: "The Context object maintains a stack of memory layers"; `load` "searches
//! the layers top-down, returning the best match from the most local scope"; "Each
//! invocation of `do()` pushes a new layer and pops it upon completion", and the callee
//! "accesses its inputs via `load()`" and "stores its outputs into the same layer".
//! The paper leaves the match threshold and miss behaviour unspecified: Decision D12
//! (`docs/ARCHITECTURE.md`).

use std::sync::Arc;

use arc_embed::{EmbedError, Embedder};

use crate::error::ContextError;
use crate::layer::Layer;
use crate::value::{Outputs, Value};

/// Tuning for a [`Context`] (D12).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextConfig {
    /// Minimum cosine score (inclusive) for [`Context::load`] to count an entry as a
    /// match (D12). Must lie in `[-1, 1]`.
    ///
    /// Default 0.5, **uncalibrated**: a placeholder until calibrated with the real
    /// embedder on a dev split.
    pub load_min_score: f32,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            load_min_score: 0.5,
        }
    }
}

/// A successful [`Context::load`]: an owned copy of the matching entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    /// The stored description that matched.
    pub description: String,
    /// The value stored under it.
    pub value: Value,
    /// Cosine similarity between the query and the description.
    pub score: f32,
    /// Index of the layer it came from, counted from the root (0 = root).
    pub layer: usize,
}

/// The Context (§2.1): a stack of memory [`Layer`]s that always holds at least the
/// root layer. `store` writes to the top layer; `load` searches top-down (D12).
///
/// `Debug` prints only the embedder, config and layer shapes, never stored values.
///
/// ```
/// use std::sync::Arc;
/// use arc_core::{Context, ContextConfig, ContextError, Outputs, Value};
/// use arc_embed::FakeEmbedder;
///
/// let mut ctx = Context::new(Arc::new(FakeEmbedder::new(256)?), ContextConfig::default())?;
/// let mut payload = Outputs::new();
/// payload.insert("the width of the rectangle".into(), Value::from(3));
///
/// let (width, callee) = ctx.with_payload(&payload, |ctx| {
///     let width = ctx.load_required("rectangle width")?.value;
///     ctx.store("the area of the rectangle", Value::from(12))?;
///     Ok::<_, ContextError>(width)
/// })?;
/// assert_eq!(width, Value::from(3));
/// assert_eq!(callee.get_exact("the area of the rectangle"), Some(&Value::from(12)));
/// assert_eq!(ctx.depth(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Context {
    embedder: Arc<dyn Embedder>,
    config: ContextConfig,
    /// The root layer, held apart so the stack can never be empty.
    root: Layer,
    /// Layers above the root, bottom to top.
    above: Vec<Layer>,
    /// Lowest depth reached since [`Context::with_payload`] last reset it, so it can
    /// tell whether the callee popped its own layer (even if it pushed another).
    low_water: usize,
}

impl Context {
    /// A context with one empty root layer of the embedder's dimension.
    ///
    /// # Errors
    /// [`ContextError::InvalidThreshold`] if `config.load_min_score` is NaN or outside
    /// `[-1, 1]`.
    pub fn new(embedder: Arc<dyn Embedder>, config: ContextConfig) -> Result<Self, ContextError> {
        let min_score = config.load_min_score;
        if !(-1.0..=1.0).contains(&min_score) {
            return Err(ContextError::InvalidThreshold { min_score });
        }
        let root = Layer::new(embedder.dim());
        Ok(Self {
            embedder,
            config,
            root,
            above: Vec::new(),
            low_water: 1,
        })
    }

    /// The number of layers, root included (always ≥ 1).
    pub fn depth(&self) -> usize {
        self.above.len() + 1
    }

    /// The top (most local) layer.
    pub fn top(&self) -> &Layer {
        self.above.last().unwrap_or(&self.root)
    }

    /// The embedder used for every description and query.
    pub fn embedder(&self) -> &Arc<dyn Embedder> {
        &self.embedder
    }

    /// This context's configuration.
    pub fn config(&self) -> ContextConfig {
        self.config
    }

    /// Stores `value` under `description` in the top layer (§2.1 `store`;
    /// overwrite semantics per D11, see [`Layer::store`]).
    ///
    /// # Blocking
    /// Embeds synchronously on the CPU (D10); async callers should use
    /// `spawn_blocking`.
    ///
    /// # Errors
    /// [`ContextError::Embed`] if embedding fails; the layer is then unchanged.
    pub fn store(&mut self, description: &str, value: Value) -> Result<(), ContextError> {
        let top = self.above.last_mut().unwrap_or(&mut self.root);
        top.store(self.embedder.as_ref(), description, value)
    }

    /// Searches the layers top-down for `query` (§2.1 `load`; D12).
    ///
    /// The query is embedded once. The result is the best entry of the **first**
    /// layer, from the top, that has any entry scoring at least
    /// [`ContextConfig::load_min_score`], even if a deeper layer scores higher (most
    /// local scope wins). A miss is `Ok(None)`.
    ///
    /// # Blocking
    /// Embeds synchronously on the CPU (D10); async callers should use
    /// `spawn_blocking`.
    ///
    /// # Errors
    /// [`ContextError::Embed`] if embedding the query fails or has the wrong
    /// dimension.
    pub fn load(&self, query: &str) -> Result<Option<Loaded>, ContextError> {
        let q = self.embedder.embed_one(query)?;
        let top_down = self
            .above
            .iter()
            .enumerate()
            .rev()
            .map(|(i, layer)| (i + 1, layer))
            .chain(std::iter::once((0, &self.root)));
        for (index, layer) in top_down {
            if let Some(hit) = layer.load(&q, self.config.load_min_score)? {
                return Ok(Some(Loaded {
                    description: hit.description.to_owned(),
                    value: hit.value.clone(),
                    score: hit.score,
                    layer: index,
                }));
            }
        }
        Ok(None)
    }

    /// Like [`Context::load`], but a miss is an error (D12).
    ///
    /// # Blocking
    /// As [`Context::load`].
    ///
    /// # Errors
    /// [`ContextError::NotFound`] on a miss (its message names the query, never
    /// values); otherwise as [`Context::load`].
    pub fn load_required(&self, query: &str) -> Result<Loaded, ContextError> {
        self.load(query)?.ok_or_else(|| ContextError::NotFound {
            query: query.to_owned(),
        })
    }

    /// Pushes `layer` as the new top and returns the new depth.
    ///
    /// # Errors
    /// [`ContextError::Embed`] with [`EmbedError::DimensionMismatch`] if the layer's
    /// dimension differs from the embedder's; the stack is then unchanged.
    pub fn push_layer(&mut self, layer: Layer) -> Result<usize, ContextError> {
        let expected = self.embedder.dim();
        if layer.dim() != expected {
            return Err(EmbedError::DimensionMismatch {
                expected,
                got: layer.dim(),
            }
            .into());
        }
        self.above.push(layer);
        Ok(self.depth())
    }

    /// Pushes a layer pre-populated with `payload` (§2.1 `do`; D11, see
    /// [`Layer::from_map`]) and returns the new depth.
    ///
    /// # Blocking
    /// Embeds the payload keys synchronously on the CPU (D10), in one batch; async
    /// callers should use `spawn_blocking`.
    ///
    /// # Errors
    /// [`ContextError::Embed`] if embedding fails; the stack is then unchanged.
    pub fn push_payload(&mut self, payload: &Outputs) -> Result<usize, ContextError> {
        let layer = Layer::from_map(self.embedder.as_ref(), payload)?;
        self.push_layer(layer)
    }

    /// Pops and returns the top layer (§2.1: `do` pops the callee's layer).
    ///
    /// # Errors
    /// [`ContextError::PopRoot`] if only the root layer remains.
    pub fn pop_layer(&mut self) -> Result<Layer, ContextError> {
        let layer = self.above.pop().ok_or(ContextError::PopRoot)?;
        self.note_depth();
        Ok(layer)
    }

    /// Pops layers until at most `depth` remain (never below the root), e.g. to unwind
    /// after a failed callee.
    pub fn truncate(&mut self, depth: usize) {
        self.above.truncate(depth.saturating_sub(1));
        self.note_depth();
    }

    /// Runs `f` in a new layer pre-populated with `payload`: the shape `do` (§2.1,
    /// M3) uses to run a callee. Returns `f`'s value together with the callee's layer,
    /// which holds the payload plus anything `f` [`store`](Context::store)d (D11).
    ///
    /// The depth from before the push is **always** restored: on success, when `f`
    /// returns `Err` (the callee layer is then dropped), and when `f` pushed extra
    /// layers without popping them (they are discarded).
    ///
    /// # Blocking
    /// As [`Context::push_payload`], plus whatever `f` does.
    ///
    /// # Errors
    /// Pushing the payload fails as [`Context::push_payload`] (nothing is pushed and
    /// `f` does not run); `f`'s own error is passed through; and
    /// [`ContextError::Internal`] if `f` popped the payload layer itself (even if it
    /// pushed another in its place), since the callee layer is lost. In that last case
    /// the pre-push depth is restored unless `f` popped below it, which cannot be
    /// undone.
    pub fn with_payload<R, E: From<ContextError>>(
        &mut self,
        payload: &Outputs,
        f: impl FnOnce(&mut Context) -> Result<R, E>,
    ) -> Result<(R, Layer), E> {
        let before = self.depth();
        let pushed = self.push_payload(payload)?;
        let outer_low_water = std::mem::replace(&mut self.low_water, pushed);

        let result = f(self);

        let callee_intact = self.low_water >= pushed;
        self.low_water = outer_low_water.min(self.low_water);
        if !callee_intact {
            self.truncate(before);
            return Err(ContextError::Internal("callee popped its own payload layer").into());
        }
        self.truncate(pushed);
        let layer = self.pop_layer()?;
        result.map(|r| (r, layer))
    }

    /// Lowers the low-water mark to the current depth if needed.
    fn note_depth(&mut self) {
        self.low_water = self.low_water.min(self.depth());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use arc_embed::{EmbedError, Embedding, FakeEmbedder};
    use serde_json::json;

    use super::*;

    const DIM: usize = 256;

    /// Wraps [`FakeEmbedder`] and counts `embed` calls.
    #[derive(Debug)]
    struct CountingEmbedder {
        inner: FakeEmbedder,
        calls: AtomicUsize,
    }

    impl CountingEmbedder {
        fn new(dim: usize) -> Arc<Self> {
            Arc::new(Self {
                inner: FakeEmbedder::new(dim).unwrap(),
                calls: AtomicUsize::new(0),
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl Embedder for CountingEmbedder {
        fn dim(&self) -> usize {
            self.inner.dim()
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.inner.embed(texts)
        }
    }

    fn ctx() -> Context {
        Context::new(
            Arc::new(FakeEmbedder::new(DIM).unwrap()),
            ContextConfig::default(),
        )
        .unwrap()
    }

    fn outputs(pairs: &[(&str, Value)]) -> Outputs {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    /// The test error type for `with_payload` callees.
    #[derive(Debug)]
    enum CalleeError {
        Context(ContextError),
        Failed,
    }

    impl From<ContextError> for CalleeError {
        fn from(e: ContextError) -> Self {
            Self::Context(e)
        }
    }

    #[test]
    fn new_context_has_root_and_cannot_pop_it() {
        let mut c = ctx();
        assert_eq!(c.depth(), 1);
        assert_eq!(c.top().dim(), DIM);
        assert!(c.top().is_empty());
        assert_eq!(c.config(), ContextConfig::default());
        assert_eq!(c.embedder().dim(), DIM);
        assert!(matches!(c.pop_layer(), Err(ContextError::PopRoot)));
        assert_eq!(c.depth(), 1);
        // truncate clamps to the root.
        c.truncate(0);
        assert_eq!(c.depth(), 1);
    }

    #[test]
    fn default_threshold_is_half() {
        assert!((ContextConfig::default().load_min_score - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn invalid_threshold_rejected() {
        let e: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
        for bad in [f32::NAN, -1.01, 1.01, f32::INFINITY, f32::NEG_INFINITY] {
            let err = Context::new(
                Arc::clone(&e),
                ContextConfig {
                    load_min_score: bad,
                },
            )
            .unwrap_err();
            match err {
                ContextError::InvalidThreshold { min_score } => {
                    assert_eq!(min_score.is_nan(), bad.is_nan());
                    if !bad.is_nan() {
                        assert_eq!(min_score, bad);
                    }
                }
                other => panic!("expected InvalidThreshold, got {other:?}"),
            }
        }
        for ok in [-1.0, 0.0, 0.5, 1.0] {
            let c = Context::new(Arc::clone(&e), ContextConfig { load_min_score: ok }).unwrap();
            assert_eq!(c.config().load_min_score, ok);
        }
    }

    #[test]
    fn most_local_scope_wins_over_higher_score() {
        let mut c = ctx();
        c.store("the area of the rectangle", json!(12)).unwrap();
        c.push_payload(&outputs(&[(
            "the area of the rectangle in square metres",
            json!(99),
        )]))
        .unwrap();

        let hit = c.load("the area of the rectangle").unwrap().unwrap();
        assert_eq!(hit.value, json!(99));
        assert_eq!(
            hit.description,
            "the area of the rectangle in square metres"
        );
        assert_eq!(hit.layer, 1);
        // The root holds an exact match (score 1), so the top one won on locality.
        assert!(
            hit.score < 0.99,
            "top score {} must be below root's",
            hit.score
        );
        assert!(hit.score >= 0.5);

        // With the top layer gone, the root's exact match is found.
        c.pop_layer().unwrap();
        let hit = c.load("the area of the rectangle").unwrap().unwrap();
        assert_eq!(hit.value, json!(12));
        assert_eq!(hit.layer, 0);
        assert!((hit.score - 1.0).abs() < 1e-5);
    }

    #[test]
    fn falls_through_to_lower_layers() {
        let mut c = ctx();
        c.store("the number of apples in the basket", json!(7))
            .unwrap();
        c.push_payload(&outputs(&[("the colour of the sky", json!("blue"))]))
            .unwrap();
        c.push_layer(Layer::new(DIM)).unwrap();
        c.store("a list of prime numbers", json!([2, 3, 5]))
            .unwrap();
        assert_eq!(c.depth(), 3);

        let hit = c.load("number of apples in the basket").unwrap().unwrap();
        assert_eq!(hit.value, json!(7));
        assert_eq!(hit.layer, 0);

        let hit = c.load("the colour of the sky").unwrap().unwrap();
        assert_eq!(hit.value, json!("blue"));
        assert_eq!(hit.layer, 1);
    }

    #[test]
    fn threshold_from_config_is_applied() {
        let e: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let mut strict = Context::new(
            Arc::clone(&e),
            ContextConfig {
                load_min_score: 0.999,
            },
        )
        .unwrap();
        strict
            .store("the area of the rectangle", json!(12))
            .unwrap();
        assert!(strict.load("area of rectangle").unwrap().is_none());
        assert!(strict.load("the area of the rectangle").unwrap().is_some());

        let mut lax = Context::new(
            e,
            ContextConfig {
                load_min_score: -1.0,
            },
        )
        .unwrap();
        lax.store("the area of the rectangle", json!(12)).unwrap();
        assert!(lax.load("zebra").unwrap().is_some());
    }

    #[test]
    fn query_embedded_once() {
        let e = CountingEmbedder::new(DIM);
        let mut c = Context::new(e.clone(), ContextConfig::default()).unwrap();
        for i in 0..5 {
            c.push_payload(&outputs(&[(&format!("unrelated thing {i}"), json!(i))]))
                .unwrap();
        }
        c.push_layer(Layer::new(DIM)).unwrap();
        assert_eq!(c.depth(), 7);

        let before = e.calls();
        assert!(c.load("zebra stripe count").unwrap().is_none());
        assert_eq!(e.calls() - before, 1, "one embed call for a full miss");

        let before = e.calls();
        assert!(c.load("unrelated thing 0").unwrap().is_some());
        assert_eq!(e.calls() - before, 1, "one embed call for a deep hit");
    }

    #[test]
    fn miss_is_none_and_required_errors() {
        let mut c = ctx();
        c.store("the area of the rectangle", json!(12)).unwrap();
        assert!(c.load("zebra stripe count").unwrap().is_none());

        let err = c.load_required("zebra stripe count").unwrap_err();
        match &err {
            ContextError::NotFound { query } => assert_eq!(query, "zebra stripe count"),
            other => panic!("expected NotFound, got {other:?}"),
        }
        let msg = err.to_string();
        assert!(msg.contains("zebra stripe count"));
        assert!(!msg.contains("12"), "message must not echo values: {msg}");

        let hit = c.load_required("the area of the rectangle").unwrap();
        assert_eq!(hit.value, json!(12));
    }

    #[test]
    fn store_goes_to_top_and_pops_with_it() {
        let mut c = ctx();
        c.push_layer(Layer::new(DIM)).unwrap();
        c.store("the area of the rectangle", json!(12)).unwrap();
        assert_eq!(c.top().len(), 1);
        assert!(c.load("the area of the rectangle").unwrap().is_some());

        let popped = c.pop_layer().unwrap();
        assert_eq!(c.depth(), 1);
        assert!(c.top().is_empty(), "root untouched by store");
        assert!(c.load("the area of the rectangle").unwrap().is_none());
        assert_eq!(
            popped.get_exact("the area of the rectangle"),
            Some(&json!(12))
        );
    }

    #[test]
    fn with_payload_restores_depth_on_ok_err_and_leak() {
        let mut c = ctx();
        c.store("blue sky colour", json!("blue")).unwrap();
        let payload = outputs(&[("the width of the rectangle", json!(3))]);

        // Ok: payload visible, store lands in the callee layer, depth restored.
        let (r, layer) = c
            .with_payload(&payload, |c| -> Result<_, CalleeError> {
                assert_eq!(c.depth(), 2);
                let w = c.load_required("the width of the rectangle")?;
                assert_eq!(w.layer, 1);
                // Outer scope still visible below.
                assert_eq!(c.load_required("blue sky colour")?.layer, 0);
                c.store("the area of the rectangle", json!(12))?;
                Ok(w.value)
            })
            .unwrap();
        assert_eq!(r, json!(3));
        assert_eq!(c.depth(), 1);
        let out = layer.into_outputs();
        assert_eq!(
            out,
            outputs(&[
                ("the width of the rectangle", json!(3)),
                ("the area of the rectangle", json!(12)),
            ])
        );
        assert!(c.load("the width of the rectangle").unwrap().is_none());

        // Err: depth restored, error passed through.
        let res = c.with_payload(&payload, |c| -> Result<(), CalleeError> {
            c.store("partial work", json!(1))?;
            Err(CalleeError::Failed)
        });
        assert!(matches!(res, Err(CalleeError::Failed)));
        assert_eq!(c.depth(), 1);
        assert!(c.load("partial work").unwrap().is_none());

        // Leak: f pushes extra layers and does not pop them.
        let ((), layer) = c
            .with_payload(&payload, |c| -> Result<(), CalleeError> {
                c.store("the area of the rectangle", json!(12))?;
                c.push_layer(Layer::new(DIM))?;
                c.store("leaked", json!(0))?;
                c.push_layer(Layer::new(DIM))?;
                Ok(())
            })
            .unwrap();
        assert_eq!(c.depth(), 1);
        assert_eq!(layer.len(), 2, "callee layer, not a leaked one");
        assert_eq!(
            layer.get_exact("the area of the rectangle"),
            Some(&json!(12))
        );
        assert!(layer.get_exact("leaked").is_none());

        // Leak + Err.
        let res = c.with_payload(&payload, |c| -> Result<(), CalleeError> {
            c.push_layer(Layer::new(DIM))?;
            Err(CalleeError::Failed)
        });
        assert!(matches!(res, Err(CalleeError::Failed)));
        assert_eq!(c.depth(), 1);
        assert!(c.load("blue sky colour").unwrap().is_some());
    }

    #[test]
    fn with_payload_rejects_callee_that_popped_its_layer() {
        let mut c = ctx();
        c.push_layer(Layer::new(DIM)).unwrap();
        c.store("outer", json!("o")).unwrap();
        let payload = outputs(&[("the width of the rectangle", json!(3))]);

        // Pops the payload layer only.
        let res = c.with_payload(&payload, |c| -> Result<(), CalleeError> {
            c.pop_layer()?;
            Ok(())
        });
        assert!(matches!(
            res,
            Err(CalleeError::Context(ContextError::Internal(_)))
        ));
        assert_eq!(c.depth(), 2);
        assert_eq!(c.top().get_exact("outer"), Some(&json!("o")));

        // Pops it and pushes an impostor at the same depth.
        let res = c.with_payload(&payload, |c| -> Result<(), CalleeError> {
            c.pop_layer()?;
            c.push_layer(Layer::new(DIM))?;
            c.store("impostor", json!(1))?;
            Ok(())
        });
        assert!(matches!(
            res,
            Err(CalleeError::Context(ContextError::Internal(_)))
        ));
        assert_eq!(c.depth(), 2);
        assert!(c.load("impostor").unwrap().is_none());

        // Truncates below the pushed layer, also on the Err path.
        let res = c.with_payload(&payload, |c| -> Result<(), CalleeError> {
            c.truncate(2);
            c.push_layer(Layer::new(DIM))?;
            Err(CalleeError::Failed)
        });
        assert!(matches!(
            res,
            Err(CalleeError::Context(ContextError::Internal(_)))
        ));
        assert_eq!(c.depth(), 2);

        // A well-behaved call afterwards still works (tracking was reset).
        let ((), layer) = c
            .with_payload(&payload, |_| -> Result<(), CalleeError> { Ok(()) })
            .unwrap();
        assert_eq!(layer.len(), 1);
        assert_eq!(c.depth(), 2);
    }

    #[test]
    fn nested_payloads_shadow_and_restore() {
        let mut c = ctx();
        let outer = outputs(&[("the width of the rectangle", json!(3))]);
        let inner = outputs(&[("the width of the rectangle", json!(5))]);

        let ((), outer_layer) = c
            .with_payload(&outer, |c| -> Result<(), CalleeError> {
                let w = c.load_required("the width of the rectangle")?;
                assert_eq!(w.value, json!(3));

                let (inner_w, inner_layer) = c.with_payload(&inner, |c| {
                    assert_eq!(c.depth(), 3);
                    let w = c.load_required("the width of the rectangle")?;
                    assert_eq!(w.layer, 2);
                    c.store("the inner result", json!("done"))?;
                    Ok::<_, CalleeError>(w.value)
                })?;
                assert_eq!(inner_w, json!(5));
                assert_eq!(
                    inner_layer.get_exact("the inner result"),
                    Some(&json!("done"))
                );

                assert_eq!(c.depth(), 2);
                let w = c.load_required("the width of the rectangle")?;
                assert_eq!(w.value, json!(3), "outer payload restored");
                assert!(c.load("the inner result").unwrap().is_none());
                Ok(())
            })
            .unwrap();
        assert_eq!(c.depth(), 1);
        assert_eq!(outer_layer.len(), 1);
    }

    #[test]
    fn push_wrong_dim_rejected() {
        let mut c = ctx();
        c.push_layer(Layer::new(DIM)).unwrap();
        let err = c.push_layer(Layer::new(DIM / 2)).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::DimensionMismatch {
                expected: DIM,
                got: 128
            })
        ));
        assert_eq!(c.depth(), 2);
        assert_eq!(c.push_layer(Layer::new(DIM)).unwrap(), 3);
        assert_eq!(c.push_payload(&Outputs::new()).unwrap(), 4);
    }

    #[test]
    fn debug_omits_values() {
        let mut c = ctx();
        c.store("a secret description", json!("hunter2")).unwrap();
        let dbg = format!("{c:?}");
        assert!(!dbg.contains("hunter2"), "{dbg}");
        assert!(!dbg.contains("secret"), "{dbg}");
    }
}
