//! The Context: a stack of memory layers (paper §2.1; D11, D12, D23).
//!
//! §2.1: "The Context object maintains a stack of memory layers"; `load` "searches
//! the layers top-down, returning the best match from the most local scope"; "Each
//! invocation of `do()` pushes a new layer and pops it upon completion", and the callee
//! "accesses its inputs via `load()`" and "stores its outputs into the same layer".
//! The paper leaves the match threshold and miss behaviour unspecified: Decision D12
//! (`docs/ARCHITECTURE.md`). How `do` pushes and pops is Decision D23: callers get a
//! move-only [`Frame`] from [`Context::enter`] and hand it back to [`Context::exit`];
//! raw push/pop is not public.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_embed::Embedder;

use crate::error::ContextError;
use crate::layer::{EmbedMeter, Layer, LoadHit, MAX_EMBED_BATCH};
use crate::value::{Outputs, Value};

/// Source of process-unique [`Context`] ids, so a [`Frame`] can name its context.
static NEXT_CONTEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Tuning for a [`Context`] (D12).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextConfig {
    /// Minimum cosine score (inclusive) for [`Context::load`] to count an entry as a
    /// match (D12), applied with [`meets_threshold`](crate::meets_threshold), which
    /// allows [`SCORE_TOLERANCE`](crate::SCORE_TOLERANCE) for f32 rounding (D49 b).
    /// Must lie in `[-1, 1]`.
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

impl ContextConfig {
    /// Checks the config as [`Context::new`] does (the one copy of the rule), so a caller can
    /// refuse it before any work (M4/15b, D57 i).
    ///
    /// # Errors
    /// [`ContextError::InvalidThreshold`] if `load_min_score` is NaN or outside `[-1, 1]`.
    pub fn validate(&self) -> Result<(), ContextError> {
        let min_score = self.load_min_score;
        if (-1.0..=1.0).contains(&min_score) {
            Ok(())
        } else {
            Err(ContextError::InvalidThreshold { min_score })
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

/// A handle to a layer pushed by [`Context::enter`], redeemed by [`Context::exit`]
/// (D23).
///
/// Plain data with no lifetimes, so native, async and wasm-host callers can all hold
/// it across calls. It is deliberately not `Clone`/`Copy`, so a frame cannot be
/// exited twice. Dropping it without exiting leaves its layer on the stack until an
/// enclosing frame is exited.
///
/// ```compile_fail,E0382
/// # use std::sync::Arc;
/// # use arc_core::{Context, ContextConfig, Outputs};
/// # use arc_embed::FakeEmbedder;
/// # let mut ctx = Context::new(Arc::new(FakeEmbedder::new(8).unwrap()), ContextConfig::default()).unwrap();
/// let frame = ctx.enter(Outputs::new()).unwrap();
/// ctx.exit(frame).unwrap();
/// ctx.exit(frame).unwrap(); // use of moved value
/// ```
#[must_use = "pass to Context::exit"]
#[derive(Debug)]
pub struct Frame {
    ctx_id: u64,
    /// Depth of the context (root included) right after this frame's push.
    depth: usize,
    layer_id: u64,
}

/// The Context (§2.1): a stack of memory [`Layer`]s that always holds the root
/// layer. `store` writes to the top layer; `load` searches top-down (D12);
/// `enter`/`exit` push and pop callee layers (D23).
///
/// `Debug` prints only ids, the embedder, config and layer shapes, never stored
/// values.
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
/// // `do` as a closure ...
/// let (width, callee) = ctx.with_payload(payload.clone(), |ctx| {
///     let width = ctx.load_required("rectangle width")?.value;
///     ctx.store("the area of the rectangle", Value::from(12))?;
///     Ok::<_, ContextError>(width)
/// })?;
/// assert_eq!(width, Value::from(3));
/// assert_eq!(callee.get_exact("the area of the rectangle"), Some(&Value::from(12)));
///
/// // ... or as an explicit frame (async bodies, wasm host imports).
/// let frame = ctx.enter(payload)?;
/// ctx.store("the area of the rectangle", Value::from(12))?;
/// let callee = ctx.exit(frame)?;
/// assert_eq!(callee.len(), 2);
/// assert_eq!(ctx.depth(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub struct Context {
    id: u64,
    embedder: Arc<dyn Embedder>,
    config: ContextConfig,
    /// The root layer, held apart so the stack can never be empty.
    root: Layer,
    /// Layers above the root, bottom to top, each with its generation id.
    above: Vec<(u64, Layer)>,
    /// Generation id for the next pushed layer.
    next_layer_id: u64,
}

impl Context {
    /// A context with one empty root layer of the embedder's dimension.
    ///
    /// # Errors
    /// [`ContextError::InvalidThreshold`] if `config.load_min_score` is NaN or outside
    /// `[-1, 1]`.
    pub fn new(embedder: Arc<dyn Embedder>, config: ContextConfig) -> Result<Self, ContextError> {
        config.validate()?;
        let root = Layer::new(embedder.dim());
        Ok(Self {
            id: NEXT_CONTEXT_ID.fetch_add(1, Ordering::Relaxed),
            embedder,
            config,
            root,
            above: Vec::new(),
            next_layer_id: 0,
        })
    }

    /// The number of layers, root included (always ≥ 1).
    pub fn depth(&self) -> usize {
        self.above.len() + 1
    }

    /// The top (most local) layer.
    pub fn top(&self) -> &Layer {
        self.above.last().map_or(&self.root, |(_, layer)| layer)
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
        let top = self
            .above
            .last_mut()
            .map_or(&mut self.root, |(_, layer)| layer);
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
        Ok(self.load_ref(query)?.map(|(layer, hit)| Loaded {
            description: hit.description.to_owned(),
            value: hit.value.clone(),
            score: hit.score,
            layer,
        }))
    }

    /// [`Context::load`] without copying: the hit borrows the matching entry, with the index
    /// of its layer counted from the root (0 = root). Same semantics (D12, D49): the query is
    /// embedded once and the first layer from the top with a hit wins. A caller that may not
    /// use the value (a host whose byte budget refuses it, slice M4/13) pays no copy for it.
    ///
    /// # Blocking
    /// As [`Context::load`].
    ///
    /// # Errors
    /// As [`Context::load`].
    pub fn load_ref(&self, query: &str) -> Result<Option<(usize, LoadHit<'_>)>, ContextError> {
        let q = self.embedder.embed_one(query)?;
        let top_down = self
            .above
            .iter()
            .enumerate()
            .rev()
            .map(|(i, (_, layer))| (i + 1, layer))
            .chain(std::iter::once((0, &self.root)));
        for (index, layer) in top_down {
            if let Some(hit) = layer.load(&q, self.config.load_min_score)? {
                return Ok(Some((index, hit)));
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

    /// Pushes a layer pre-populated with `payload`, moved into it (§2.1 `do`; D11), and
    /// returns the [`Frame`] that exits it (D23). [`Layer::from_map`] states how the keys are
    /// batched and why a failure leaves no layer.
    ///
    /// # Blocking
    /// Embeds the payload keys synchronously on the CPU (D10); async callers should use
    /// `spawn_blocking`.
    ///
    /// # Errors
    /// [`ContextError::Embed`] if embedding fails; nothing is pushed.
    pub fn enter(&mut self, payload: Outputs) -> Result<Frame, ContextError> {
        self.push_payload(payload, MAX_EMBED_BATCH, None)
    }

    /// As [`Context::enter`], with this context's own embedder called on at most
    /// `max_batch` keys at a time (clamped to `1..=MAX_EMBED_BATCH`) and `meter` around each
    /// call, so a caller can bound the time the keys take (arc-host's embedding budget,
    /// D60 e). An `Err` from `meter` stops the embedding; nothing is pushed.
    ///
    /// # Errors
    /// As [`Context::enter`], plus `meter`'s error as [`ContextError::Embed`].
    pub fn enter_metered(
        &mut self,
        payload: Outputs,
        max_batch: usize,
        meter: &dyn EmbedMeter,
    ) -> Result<Frame, ContextError> {
        self.push_payload(payload, max_batch, Some(meter))
    }

    fn push_payload(
        &mut self,
        payload: Outputs,
        max_batch: usize,
        meter: Option<&dyn EmbedMeter>,
    ) -> Result<Frame, ContextError> {
        let layer_id = self.next_layer_id;
        // Checked before embedding, so an overflow never spends an embed call.
        let next_layer_id = layer_id
            .checked_add(1)
            .ok_or(ContextError::Internal("layer id counter overflowed"))?;
        // `from_map` builds the layer at the embedder's dimension and rejects vectors
        // of any other, so every pushed layer matches the root.
        let layer = Layer::from_map_metered(self.embedder.as_ref(), payload, max_batch, meter)?;
        self.next_layer_id = next_layer_id;
        self.above.push((layer_id, layer));
        Ok(Frame {
            ctx_id: self.id,
            depth: self.depth(),
            layer_id,
        })
    }

    /// Pops `frame`'s layer and returns it, with everything the callee
    /// [`store`](Context::store)d (D11, D23).
    ///
    /// Every layer above it is discarded first, whether its frame is still live or
    /// was dropped: exiting an outer frame cleans up after inner ones (a live inner
    /// frame then gets [`ContextError::FrameGone`]).
    ///
    /// # Errors
    /// The stack is unchanged on error.
    /// - [`ContextError::ForeignFrame`] if `frame` came from another context. The
    ///   error gives `frame` back, so its owner context can still exit it (D49 d).
    /// - [`ContextError::FrameGone`] if its layer is no longer on the stack, because
    ///   an enclosing frame was exited first (even if another layer has since been
    ///   pushed at the same depth).
    pub fn exit(&mut self, frame: Frame) -> Result<Layer, ContextError> {
        if frame.ctx_id != self.id {
            return Err(ContextError::ForeignFrame(frame));
        }
        // `above[i]` sits at depth `i + 2` (the root is depth 1).
        let index = frame.depth.checked_sub(2).ok_or(ContextError::FrameGone)?;
        match self.above.get(index) {
            Some((id, _)) if *id == frame.layer_id => {}
            _ => return Err(ContextError::FrameGone),
        }
        self.above.truncate(index + 1);
        self.above
            .pop()
            .map(|(_, layer)| layer)
            .ok_or(ContextError::Internal("frame layer vanished during exit"))
    }

    /// Runs `f` in a new layer pre-populated with `payload`: [`Context::enter`],
    /// `f`, then [`Context::exit`]. Returns `f`'s value together with the callee's
    /// layer, which holds the payload plus anything `f` stored (§2.1 `do`; D11, D23).
    ///
    /// The depth from before the call is restored when `f` returns (succeeded,
    /// failed, or entered frames it did not exit) and when `f` panics: the frame is
    /// exited, then the panic resumes. The one exception: if `f` exits a frame that
    /// encloses this call (one it did not create), this call's layer is already gone,
    /// and anything `f` entered afterwards and did not exit stays on the stack as an
    /// orphan that no frame can exit. Callers must not let a callee exit frames it did
    /// not create (D23).
    ///
    /// # Blocking
    /// As [`Context::enter`], plus whatever `f` does.
    ///
    /// # Errors
    /// [`Context::enter`]'s error (`f` does not run); otherwise `f`'s own error,
    /// unchanged even if the exit also failed (so it can hide a `FrameGone`);
    /// otherwise [`Context::exit`]'s error (`FrameGone` if `f` exited an enclosing
    /// frame).
    pub fn with_payload<R, E: From<ContextError>>(
        &mut self,
        payload: Outputs,
        f: impl FnOnce(&mut Context) -> Result<R, E>,
    ) -> Result<(R, Layer), E> {
        let frame = self.enter(payload)?;
        // `AssertUnwindSafe` is sound: on unwind, `exit` below discards the callee's
        // layer (and everything above it) before the panic resumes, so no state `f`
        // may have left half-written stays reachable.
        let result = std::panic::catch_unwind(AssertUnwindSafe(|| f(self)));
        let exited = self.exit(frame);
        let r = match result {
            Ok(r) => r?,
            Err(panic) => std::panic::resume_unwind(panic),
        };
        Ok((r, exited?))
    }
}

#[cfg(test)]
mod tests {

    use arc_embed::{EmbedError, Embedding, FakeEmbedder};
    use serde_json::json;

    use super::*;
    use crate::test_support::{CountingEmbedder, DIM, outputs};

    /// Reports [`DIM`] but returns half-length vectors.
    #[derive(Debug)]
    struct LyingDimEmbedder(FakeEmbedder);

    impl Embedder for LyingDimEmbedder {
        fn dim(&self) -> usize {
            DIM
        }

        fn embed(&self, texts: &[&str]) -> Result<Vec<Embedding>, EmbedError> {
            self.0.embed(texts)
        }
    }

    fn ctx() -> Context {
        Context::new(
            Arc::new(FakeEmbedder::new(DIM).unwrap()),
            ContextConfig::default(),
        )
        .unwrap()
    }

    fn empty() -> Outputs {
        Outputs::new()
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

    /// M4/15b D (C9): `ContextConfig::validate` is the rule `Context::new` applies, so a
    /// preflight that calls it refuses exactly what a dispatch would.
    #[test]
    fn context_config_check_matches_context_new() {
        let embedder: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
        for score in [
            -1.0,
            -0.25,
            0.0,
            0.5,
            1.0,
            f32::NAN,
            1.000_001,
            -1.000_001,
            2.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ] {
            let config = ContextConfig {
                load_min_score: score,
            };
            let checked = config.validate();
            let built = Context::new(Arc::clone(&embedder), config);
            assert_eq!(checked.is_ok(), built.is_ok(), "{score}");
            let valid = (-1.0..=1.0).contains(&score);
            assert_eq!(checked.is_ok(), valid, "{score}");
            if let (Err(a), Err(b)) = (checked, built) {
                assert_eq!(a.to_string(), b.to_string());
                assert!(matches!(a, ContextError::InvalidThreshold { .. }));
            }
        }
    }

    #[test]
    fn frame_is_plain_data() {
        fn assert_plain<T: Send + Sync + Unpin + 'static>() {}
        assert_plain::<Frame>();
        assert_plain::<Context>();
    }

    #[test]
    fn new_context_has_only_root() {
        let c = ctx();
        assert_eq!(c.depth(), 1);
        assert_eq!(c.top().dim(), DIM);
        assert!(c.top().is_empty());
        assert_eq!(c.config(), ContextConfig::default());
        assert_eq!(c.embedder().dim(), DIM);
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
        let frame = c
            .enter(outputs(&[(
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
        c.exit(frame).unwrap();
        let hit = c.load("the area of the rectangle").unwrap().unwrap();
        assert_eq!(hit.value, json!(12));
        assert_eq!(hit.layer, 0);
        assert!((hit.score - 1.0).abs() < 1e-5);
    }

    #[test]
    fn same_layer_best_wins() {
        let mut c = ctx();
        c.store("the area of the rectangle", json!(12)).unwrap();
        c.store("the area of the circle", json!(3)).unwrap();
        c.store("the radius of the circle", json!(1)).unwrap();
        let hit = c.load("area of the circle").unwrap().unwrap();
        assert_eq!(hit.description, "the area of the circle");
        assert_eq!(hit.value, json!(3));
        let hit = c.load("area of the rectangle").unwrap().unwrap();
        assert_eq!(hit.value, json!(12));
    }

    #[test]
    fn empty_query_is_handled() {
        let mut c = ctx();
        assert!(c.load("").unwrap().is_none(), "empty context");
        c.store("the area of the rectangle", json!(12)).unwrap();
        assert!(c.load("").unwrap().is_none());
        c.store("", json!("blank")).unwrap();
        let hit = c.load("").unwrap().unwrap();
        assert_eq!(hit.value, json!("blank"));
    }

    #[test]
    fn falls_through_to_lower_layers() {
        let mut c = ctx();
        c.store("the number of apples in the basket", json!(7))
            .unwrap();
        let _f1 = c
            .enter(outputs(&[("the colour of the sky", json!("blue"))]))
            .unwrap();
        let _f2 = c.enter(empty()).unwrap();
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
        let e = Arc::new(CountingEmbedder::new(DIM));
        let mut c = Context::new(e.clone(), ContextConfig::default()).unwrap();
        // Layer 1 holds the target; the layers above share no token with the query,
        // so only layer 1 can answer it (M1-triage m5).
        let descriptions = [
            "the width of the rectangle",
            "apples in a basket",
            "celsius temperature",
            "a list of colours",
            "whether a door is open",
        ];
        let mut frames = Vec::new();
        for (i, d) in descriptions.iter().enumerate() {
            frames.push(c.enter(outputs(&[(d, json!(i))])).unwrap());
        }
        frames.push(c.enter(empty()).unwrap());
        assert_eq!(c.depth(), 7);

        let before = e.calls();
        assert!(c.load("zebra stripe count").unwrap().is_none());
        assert_eq!(e.calls() - before, 1, "one embed call for a full miss");

        let before = e.calls();
        let hit = c.load("rectangle width").unwrap().unwrap();
        assert_eq!(e.calls() - before, 1, "one embed call for a deep hit");
        assert_eq!((hit.layer, hit.value), (1, json!(0)));
        assert_eq!(hit.description, descriptions[0]);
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
    fn store_goes_to_top_and_exits_with_it() {
        let mut c = ctx();
        let frame = c.enter(empty()).unwrap();
        c.store("the area of the rectangle", json!(12)).unwrap();
        assert_eq!(c.top().len(), 1);
        assert!(c.load("the area of the rectangle").unwrap().is_some());

        let layer = c.exit(frame).unwrap();
        assert_eq!(c.depth(), 1);
        assert!(c.top().is_empty(), "root untouched by store");
        assert!(c.load("the area of the rectangle").unwrap().is_none());
        assert_eq!(
            layer.get_exact("the area of the rectangle"),
            Some(&json!(12))
        );
    }

    #[test]
    fn outer_exit_truncates_live_inner_frames() {
        let mut c = ctx();
        let outer = c
            .enter(outputs(&[("the width of the rectangle", json!(3))]))
            .unwrap();
        c.store("outer result", json!("o")).unwrap();
        let inner = c.enter(outputs(&[("inner input", json!(1))])).unwrap();
        let _innermost = c.enter(empty()).unwrap();
        assert_eq!(c.depth(), 4);

        let layer = c.exit(outer).unwrap();
        assert_eq!(c.depth(), 1);
        assert_eq!(layer.len(), 2, "the outer layer, not an inner one");
        assert_eq!(layer.get_exact("outer result"), Some(&json!("o")));

        assert!(matches!(c.exit(inner), Err(ContextError::FrameGone)));
        assert_eq!(c.depth(), 1);
    }

    #[test]
    fn dropped_frame_cleaned_up_by_enclosing_exit() {
        let mut c = ctx();
        let base = c.enter(empty()).unwrap();
        let before = c.depth();
        let outer = c.enter(outputs(&[("x", json!(1))])).unwrap();
        let inner = c.enter(outputs(&[("y", json!(2))])).unwrap();
        drop(inner);
        assert_eq!(c.depth(), before + 2, "dropping does not pop");

        let layer = c.exit(outer).unwrap();
        assert_eq!(c.depth(), before);
        assert_eq!(layer.get_exact("x"), Some(&json!(1)));
        c.exit(base).unwrap();
        assert_eq!(c.depth(), 1);
    }

    #[test]
    fn stale_frame_at_reused_depth_is_gone() {
        let mut c = ctx();
        let outer = c.enter(empty()).unwrap();
        let stale = c.enter(outputs(&[("old", json!(0))])).unwrap();
        c.exit(outer).unwrap(); // removes `stale`'s layer too

        // New layers at the same depths as `outer` and `stale`.
        let outer2 = c.enter(empty()).unwrap();
        let fresh = c.enter(outputs(&[("new", json!(1))])).unwrap();
        assert_eq!(c.depth(), 3);

        assert!(matches!(c.exit(stale), Err(ContextError::FrameGone)));
        assert_eq!(c.depth(), 3, "stack unchanged");
        assert_eq!(c.top().get_exact("new"), Some(&json!(1)));

        let layer = c.exit(fresh).unwrap();
        assert_eq!(layer.get_exact("new"), Some(&json!(1)));
        c.exit(outer2).unwrap();
        assert_eq!(c.depth(), 1);
    }

    #[test]
    fn foreign_frame_rejected() {
        let mut a = ctx();
        let mut b = ctx();
        let fa = a.enter(outputs(&[("a", json!(1))])).unwrap();
        let fb = b.enter(outputs(&[("b", json!(2))])).unwrap();

        let Err(ContextError::ForeignFrame(fa)) = b.exit(fa) else {
            panic!("expected ForeignFrame");
        };
        assert_eq!(a.depth(), 2);
        assert_eq!(b.depth(), 2);
        assert_eq!(b.top().get_exact("b"), Some(&json!(2)));
        assert_eq!(a.top().get_exact("a"), Some(&json!(1)));

        // The frame comes back, so its owner can still exit it (M1-triage m4).
        assert_eq!(a.exit(fa).unwrap().get_exact("a"), Some(&json!(1)));
        assert_eq!(a.depth(), 1);
        assert_eq!(b.depth(), 2);
        assert_eq!(b.exit(fb).unwrap().get_exact("b"), Some(&json!(2)));
    }

    #[test]
    fn with_payload_restores_depth_on_ok_err_and_leak() {
        let mut c = ctx();
        c.store("blue sky colour", json!("blue")).unwrap();
        let payload = outputs(&[("the width of the rectangle", json!(3))]);

        // Ok: payload visible, store lands in the callee layer, depth restored.
        let (r, layer) = c
            .with_payload(payload.clone(), |c| -> Result<_, CalleeError> {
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
        assert_eq!(
            layer.into_outputs(),
            outputs(&[
                ("the width of the rectangle", json!(3)),
                ("the area of the rectangle", json!(12)),
            ])
        );
        assert!(c.load("the width of the rectangle").unwrap().is_none());

        // Err: depth restored, error passed through.
        let res = c.with_payload(payload.clone(), |c| -> Result<(), CalleeError> {
            c.store("partial work", json!(1))?;
            Err(CalleeError::Failed)
        });
        assert!(matches!(res, Err(CalleeError::Failed)));
        assert_eq!(c.depth(), 1);
        assert!(c.load("partial work").unwrap().is_none());

        // Leak: f enters frames and never exits them.
        let ((), layer) = c
            .with_payload(payload.clone(), |c| -> Result<(), CalleeError> {
                c.store("the area of the rectangle", json!(12))?;
                let _leaked = c.enter(empty())?;
                c.store("leaked", json!(0))?;
                drop(c.enter(empty())?);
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
        let res = c.with_payload(payload, |c| -> Result<(), CalleeError> {
            let _leaked = c.enter(empty())?;
            Err(CalleeError::Failed)
        });
        assert!(matches!(res, Err(CalleeError::Failed)));
        assert_eq!(c.depth(), 1);
        assert!(c.load("blue sky colour").unwrap().is_some());
    }

    #[test]
    fn with_payload_keeps_callee_error_when_exit_fails() {
        let mut c = ctx();
        let payload = outputs(&[("x", json!(1))]);

        // f exits a captured enclosing frame, which removes with_payload's layer.
        let outer = c.enter(empty()).unwrap();
        let res = c.with_payload(payload.clone(), move |c| -> Result<(), CalleeError> {
            c.exit(outer)?;
            Err(CalleeError::Failed)
        });
        assert!(matches!(res, Err(CalleeError::Failed)), "f's error kept");
        assert_eq!(c.depth(), 1);

        // Same misuse with Ok: the exit error surfaces.
        let outer = c.enter(empty()).unwrap();
        let res = c.with_payload(payload, move |c| -> Result<(), CalleeError> {
            c.exit(outer)?;
            Ok(())
        });
        assert!(matches!(
            res,
            Err(CalleeError::Context(ContextError::FrameGone))
        ));
        assert_eq!(c.depth(), 1);
    }

    #[test]
    fn nested_payloads_shadow_and_restore() {
        let mut c = ctx();
        let outer = outputs(&[("the width of the rectangle", json!(3))]);
        let inner = outputs(&[("the width of the rectangle", json!(5))]);

        let ((), outer_layer) = c
            .with_payload(outer, |c| -> Result<(), CalleeError> {
                let w = c.load_required("the width of the rectangle")?;
                assert_eq!(w.value, json!(3));

                let (inner_w, inner_layer) = c.with_payload(inner, |c| {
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
    fn enter_embed_failure_pushes_nothing_and_skips_f() {
        let e = Arc::new(CountingEmbedder::new(DIM));
        let mut c = Context::new(e.clone(), ContextConfig::default()).unwrap();
        let payload = outputs(&[("x", json!(1))]);
        e.set_ok_calls(0);

        assert!(matches!(
            c.enter(payload.clone()),
            Err(ContextError::Embed(_))
        ));
        assert_eq!(c.depth(), 1);

        let mut ran = false;
        let res = c.with_payload(payload, |_| -> Result<(), CalleeError> {
            ran = true;
            Ok(())
        });
        assert!(matches!(
            res,
            Err(CalleeError::Context(ContextError::Embed(_)))
        ));
        assert!(!ran, "f must not run");
        assert_eq!(c.depth(), 1);
    }

    #[test]
    fn enter_moves_payload_into_the_layer() {
        let mut c = ctx();
        let big = "x".repeat(4096);
        let ptr = big.as_ptr();
        let mut payload = Outputs::new();
        payload.insert("a big payload input".into(), Value::String(big));
        let frame = c.enter(payload).unwrap();
        let Some(Value::String(s)) = c.top().get_exact("a big payload input") else {
            panic!("payload missing")
        };
        assert!(
            std::ptr::eq(s.as_ptr(), ptr),
            "Context::enter copied the payload"
        );
        let out = c.exit(frame).unwrap().into_outputs();
        assert!(matches!(
            out.get("a big payload input"),
            Some(Value::String(s)) if std::ptr::eq(s.as_ptr(), ptr)
        ));
    }

    #[test]
    fn enter_rejects_wrong_dim_embeddings() {
        let e = Arc::new(LyingDimEmbedder(FakeEmbedder::new(DIM / 2).unwrap()));
        let mut c = Context::new(e, ContextConfig::default()).unwrap();
        let err = c.enter(outputs(&[("x", json!(1))])).unwrap_err();
        assert!(matches!(
            err,
            ContextError::Embed(EmbedError::DimensionMismatch { .. })
        ));
        assert_eq!(c.depth(), 1);
    }

    #[test]
    fn store_embed_failure_leaves_layer_unchanged() {
        let e = Arc::new(CountingEmbedder::new(DIM));
        let mut c = Context::new(e.clone(), ContextConfig::default()).unwrap();
        let frame = c.enter(outputs(&[("x", json!(1))])).unwrap();
        e.set_ok_calls(0);
        assert!(matches!(
            c.store("y", json!(2)),
            Err(ContextError::Embed(_))
        ));
        assert_eq!(c.top().len(), 1);
        assert!(c.top().get_exact("y").is_none());
        e.set_ok_calls(usize::MAX);
        assert_eq!(c.exit(frame).unwrap().len(), 1);
    }

    #[test]
    fn stale_frame_below_top_leaves_stack_unchanged() {
        let mut c = ctx();
        let outer = c.enter(empty()).unwrap();
        let stale = c.enter(empty()).unwrap(); // depth 3
        c.exit(outer).unwrap();

        let a = c.enter(outputs(&[("a", json!(1))])).unwrap();
        let b = c.enter(outputs(&[("b", json!(2))])).unwrap();
        let d = c.enter(outputs(&[("d", json!(3))])).unwrap();
        assert_eq!(c.depth(), 4);

        // `stale` points at depth 3, below the top, now held by `b`.
        assert!(matches!(c.exit(stale), Err(ContextError::FrameGone)));
        assert_eq!(c.depth(), 4, "FrameGone must not truncate");
        assert_eq!(c.top().get_exact("d"), Some(&json!(3)));

        assert_eq!(c.exit(d).unwrap().get_exact("d"), Some(&json!(3)));
        assert_eq!(c.exit(b).unwrap().get_exact("b"), Some(&json!(2)));
        assert_eq!(c.exit(a).unwrap().get_exact("a"), Some(&json!(1)));
    }

    #[test]
    fn foreign_frame_below_top_leaves_stack_unchanged() {
        // Same depth and same layer id as B's bottom layer: only the context id
        // tells them apart.
        let mut a = ctx();
        let mut b = ctx();
        let fa = a.enter(empty()).unwrap(); // depth 2, layer id 0
        let b_frames: Vec<Frame> = (0..3).map(|_| b.enter(empty()).unwrap()).collect();
        assert_eq!(b.depth(), 4);
        assert!(matches!(b.exit(fa), Err(ContextError::ForeignFrame(_))));
        assert_eq!(b.depth(), 4, "ForeignFrame must not truncate");
        assert_eq!(a.depth(), 2);

        // A layer id that matches none of B's.
        let mut a2 = ctx();
        for _ in 0..5 {
            let f = a2.enter(empty()).unwrap();
            a2.exit(f).unwrap();
        }
        let fa2 = a2.enter(empty()).unwrap(); // depth 2, layer id 5
        assert!(matches!(b.exit(fa2), Err(ContextError::ForeignFrame(_))));
        assert_eq!(b.depth(), 4);
        assert_eq!(a2.depth(), 2);

        for f in b_frames.into_iter().rev() {
            b.exit(f).unwrap();
        }
        assert_eq!(b.depth(), 1);
    }

    #[test]
    fn with_payload_exits_frame_when_f_panics() {
        let mut c = ctx();
        let base = c.enter(outputs(&[("base input", json!(0))])).unwrap();
        let before = c.depth();

        let caught = std::panic::catch_unwind(AssertUnwindSafe(|| {
            c.with_payload(
                outputs(&[("x", json!(1))]),
                |c| -> Result<(), CalleeError> {
                    c.store("half-written", json!(1))?;
                    let _inner = c.enter(empty())?;
                    panic!("callee panicked");
                },
            )
        }));
        assert!(caught.is_err(), "the panic resumes");
        assert_eq!(c.depth(), before);
        assert!(c.load("half-written").unwrap().is_none());

        c.exit(base).unwrap();
        c.store("the area of the rectangle", json!(12)).unwrap();
        let hit = c.load_required("the area of the rectangle").unwrap();
        assert_eq!((hit.layer, hit.value), (0, json!(12)));
    }

    #[test]
    fn callee_exiting_enclosing_frame_leaves_orphan() {
        // Pins documented misuse (D23): f exits a frame it did not create, then
        // enters again without exiting. The new layer is orphaned.
        let mut c = ctx();
        let payload = outputs(&[("x", json!(1))]);

        let outer = c.enter(empty()).unwrap();
        let res = c.with_payload(payload.clone(), move |c| -> Result<(), CalleeError> {
            c.exit(outer)?;
            drop(c.enter(outputs(&[("orphan one", json!(1))]))?);
            Err(CalleeError::Failed)
        });
        assert!(matches!(res, Err(CalleeError::Failed)), "hides FrameGone");
        assert_eq!(c.depth(), 2, "orphan remains");
        assert_eq!(c.top().get_exact("orphan one"), Some(&json!(1)));

        let outer = c.enter(empty()).unwrap(); // depth 3
        let res = c.with_payload(payload, move |c| -> Result<(), CalleeError> {
            c.exit(outer)?;
            drop(c.enter(outputs(&[("orphan two", json!(2))]))?);
            Ok(())
        });
        assert!(matches!(
            res,
            Err(CalleeError::Context(ContextError::FrameGone))
        ));
        assert_eq!(c.depth(), 3, "both orphans remain");
        assert_eq!(c.top().get_exact("orphan two"), Some(&json!(2)));
    }

    #[test]
    fn threshold_is_inclusive_at_context_level() {
        let e: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(DIM).unwrap());
        let stored = "the area of the rectangle";
        let query = "area of the rectangle in metres";
        let score = {
            let mut probe = Context::new(
                Arc::clone(&e),
                ContextConfig {
                    load_min_score: -1.0,
                },
            )
            .unwrap();
            probe.store(stored, json!(12)).unwrap();
            probe.load(query).unwrap().unwrap().score
        };
        assert!(score > 0.0 && score < 1.0, "score {score}");

        let at = |min_score: f32| {
            let mut c = Context::new(
                Arc::clone(&e),
                ContextConfig {
                    load_min_score: min_score,
                },
            )
            .unwrap();
            c.store(stored, json!(12)).unwrap();
            c.load(query).unwrap()
        };
        assert!(at(score).is_some(), "score == threshold hits");
        assert!(at(score + 1e-4).is_none(), "1e-4 above the score misses");
    }

    #[test]
    fn load_hits_a_few_ulps_below_threshold() {
        // M1-triage M2 at the context level (D12 through Layer, D49 tolerance).
        let e: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(768).unwrap());
        let mut c = Context::new(Arc::clone(&e), ContextConfig::default()).unwrap();
        c.store("side length", json!(5)).unwrap();
        let callee = c.enter(outputs(&[("side length", json!(7))])).unwrap();
        // 0.49999997 against the default 0.5: the callee's own layer must win.
        let hit = c.load("length apples").unwrap().unwrap();
        assert_eq!(hit.score.to_bits(), 0x3eff_ffff, "{}", hit.score);
        assert_eq!((hit.layer, hit.value), (1, json!(7)));
        c.exit(callee).unwrap();

        let mut exact = Context::new(
            e,
            ContextConfig {
                load_min_score: 1.0,
            },
        )
        .unwrap();
        exact.store("side length", json!(5)).unwrap();
        let hit = exact.load("side length").unwrap().unwrap();
        assert!(hit.score < 1.0, "{}", hit.score);
        assert_eq!(hit.value, json!(5));
    }

    #[test]
    fn query_embed_failure_is_an_error_not_a_miss() {
        let e = Arc::new(CountingEmbedder::new(DIM));
        let mut c = Context::new(e.clone(), ContextConfig::default()).unwrap();
        c.store("the area of the rectangle", json!(12)).unwrap();
        e.set_ok_calls(0);
        assert!(matches!(
            c.load("the area of the rectangle"),
            Err(ContextError::Embed(_))
        ));
        assert!(matches!(
            c.load_required("the area of the rectangle"),
            Err(ContextError::Embed(_))
        ));
    }

    #[test]
    fn debug_omits_values() {
        let mut c = ctx();
        c.store("a secret description", json!("hunter2")).unwrap();
        let frame = c
            .enter(outputs(&[("another secret", json!("swordfish"))]))
            .unwrap();
        let dbg = format!("{c:?} {frame:?}");
        assert!(!dbg.contains("hunter2"), "{dbg}");
        assert!(!dbg.contains("swordfish"), "{dbg}");
        assert!(!dbg.contains("secret"), "{dbg}");
        let _ = c.exit(frame);
    }

    /// `load_ref` as an owned [`Loaded`], for comparing with [`Context::load`].
    fn owned_ref(c: &Context, query: &str) -> Option<Loaded> {
        c.load_ref(query).unwrap().map(|(layer, hit)| Loaded {
            description: hit.description.to_owned(),
            value: hit.value.clone(),
            score: hit.score,
            layer,
        })
    }

    #[test]
    fn load_ref_matches_load() {
        // M1-triage M3 (slice M4/13 A1): the borrowed lookup has `load`'s D12 semantics.
        let e = Arc::new(CountingEmbedder::new(DIM));
        let mut c = Context::new(e.clone(), ContextConfig::default()).unwrap();
        c.store("the area of the rectangle", json!(12)).unwrap();
        c.store("crimson apple hue", json!("red")).unwrap();
        let mid = c
            .enter(outputs(&[("the area of the square", json!(9))]))
            .unwrap();
        let top = c
            .enter(outputs(&[("an unrelated basket count", json!(3))]))
            .unwrap();
        let queries = [
            "the area of the rectangle", // most local scope wins: the square, layer 1
            "crimson apple hue",         // falls through to the root
            "an unrelated basket count", // top layer
            "zebra quantum harmonica",   // miss
        ];
        for q in queries {
            let before = e.calls();
            let borrowed = owned_ref(&c, q);
            assert_eq!(e.calls(), before + 1, "{q}: embedded once");
            assert_eq!(borrowed, c.load(q).unwrap(), "{q}");
        }
        let (layer, hit) = c.load_ref("the area of the rectangle").unwrap().unwrap();
        assert_eq!((layer, hit.value), (1, &json!(9)));
        let (layer, hit) = c.load_ref("crimson apple hue").unwrap().unwrap();
        assert_eq!((layer, hit.value), (0, &json!("red")));
        assert!(c.load_ref("zebra quantum harmonica").unwrap().is_none());
        c.exit(top).unwrap();
        c.exit(mid).unwrap();
        e.set_ok_calls(0);
        assert!(matches!(c.load_ref("x"), Err(ContextError::Embed(_))));
    }

    #[test]
    fn load_ref_uses_the_d49_threshold_rule() {
        // The `load_hits_a_few_ulps_below_threshold` case through the borrowed lookup.
        let e: Arc<dyn Embedder> = Arc::new(FakeEmbedder::new(768).unwrap());
        let mut c = Context::new(Arc::clone(&e), ContextConfig::default()).unwrap();
        c.store("side length", json!(5)).unwrap();
        let callee = c.enter(outputs(&[("side length", json!(7))])).unwrap();
        let (layer, hit) = c.load_ref("length apples").unwrap().unwrap();
        assert_eq!(hit.score.to_bits(), 0x3eff_ffff, "{}", hit.score);
        assert_eq!((layer, hit.value), (1, &json!(7)));
        assert_eq!(
            owned_ref(&c, "length apples"),
            c.load("length apples").unwrap()
        );
        c.exit(callee).unwrap();
        let mut strict = Context::new(
            e,
            ContextConfig {
                load_min_score: 0.6,
            },
        )
        .unwrap();
        strict.store("side length", json!(5)).unwrap();
        assert!(strict.load_ref("length apples").unwrap().is_none());
    }

    /// Records `enter_metered`'s meter calls and refuses `before` once `stop_before` calls
    /// were allowed (or `after` once `stop_after` returned).
    #[derive(Default)]
    struct Meter {
        before: std::cell::Cell<usize>,
        after: std::cell::Cell<usize>,
        stop_before: Option<usize>,
        stop_after: Option<usize>,
    }

    impl EmbedMeter for Meter {
        fn before(&self) -> Result<(), EmbedError> {
            if self.stop_before == Some(self.before.get()) {
                return Err(EmbedError::backend("stop before"));
            }
            self.before.set(self.before.get() + 1);
            Ok(())
        }

        fn after(&self, _elapsed: std::time::Duration) -> Result<(), EmbedError> {
            self.after.set(self.after.get() + 1);
            if self.stop_after == Some(self.after.get()) {
                return Err(EmbedError::backend("stop after"));
            }
            Ok(())
        }
    }

    fn keys(n: usize) -> Outputs {
        (0..n).map(|i| (format!("key {i}"), json!(i))).collect()
    }

    /// `enter_metered` embeds with the context's own embedder in calls of at most `max_batch`
    /// keys, with the meter around each call; a meter error stops it and pushes nothing.
    #[test]
    fn enter_metered_calls_the_meter_around_each_batch() {
        let embedder = Arc::new(CountingEmbedder::new(DIM));
        let mut ctx = Context::new(embedder.clone(), ContextConfig::default()).unwrap();
        let meter = Meter::default();
        let frame = ctx.enter_metered(keys(17), 8, &meter).unwrap();
        assert_eq!(embedder.counts(), (3, 17));
        assert_eq!((meter.before.get(), meter.after.get()), (3, 3));
        assert_eq!(ctx.top().len(), 17);
        ctx.exit(frame).unwrap();

        // Clamped to 1..=MAX_EMBED_BATCH.
        let meter = Meter::default();
        let frame = ctx
            .enter_metered(keys(MAX_EMBED_BATCH + 1), usize::MAX, &meter)
            .unwrap();
        assert_eq!(meter.before.get(), 2);
        ctx.exit(frame).unwrap();
        let meter = Meter::default();
        let frame = ctx.enter_metered(keys(2), 0, &meter).unwrap();
        assert_eq!(meter.before.get(), 2);
        ctx.exit(frame).unwrap();

        // `before` refusing the third call: two calls made, nothing pushed.
        let calls = embedder.calls();
        let meter = Meter {
            stop_before: Some(2),
            ..Meter::default()
        };
        assert!(ctx.enter_metered(keys(40), 8, &meter).is_err());
        assert_eq!((embedder.calls() - calls, ctx.depth()), (2, 1));

        // `after` refusing the first call: one call made, nothing pushed.
        let calls = embedder.calls();
        let meter = Meter {
            stop_after: Some(1),
            ..Meter::default()
        };
        assert!(ctx.enter_metered(keys(40), 8, &meter).is_err());
        assert_eq!((embedder.calls() - calls, ctx.depth()), (1, 1));

        // An empty payload calls neither the embedder nor the meter.
        let meter = Meter {
            stop_before: Some(0),
            ..Meter::default()
        };
        let frame = ctx.enter_metered(Outputs::new(), 8, &meter).unwrap();
        ctx.exit(frame).unwrap();
    }

    /// A failing embedder call is returned as it is, without `after`.
    #[test]
    fn enter_metered_skips_after_on_an_embedder_error() {
        let embedder = Arc::new(CountingEmbedder::failing_after(1));
        let mut ctx = Context::new(embedder.clone(), ContextConfig::default()).unwrap();
        let meter = Meter::default();
        let err = ctx.enter_metered(keys(20), 8, &meter).unwrap_err();
        assert!(matches!(err, ContextError::Embed(_)), "{err:?}");
        assert_eq!((meter.before.get(), meter.after.get()), (2, 1));
        assert_eq!(ctx.depth(), 1);
    }
}
