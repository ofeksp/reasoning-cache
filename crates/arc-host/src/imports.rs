//! The host side of `arc:cache/host` (D26): the store data of one invocation and the imports a
//! guest calls (§2.1 `load`, `store`, `narrate`).
//!
//! A recoverable problem (a size limit, invalid JSON, an unsupported primitive) is returned to
//! the guest as a `host-error` (D31). A host-side fault (an embedding error, a broken
//! invariant) is returned as a [`HostFault`] trap, which aborts the whole invocation (D31).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use arc_core::{Context, Frame, Value};
use wasmtime::component::Resource;
use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

use crate::HostConfig;
use crate::bindings::arc::cache::host::{Host, HostOutputs, Loaded, Outputs};

pub(crate) use crate::bindings::arc::cache::host::HostError as WitError;

/// A host-side fault inside an import (D31): aborts the invocation as `ExecError::Host`.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct HostFault(pub(crate) String);

/// The guest exceeded its guest-time budget (D29): raised by the epoch callback.
#[derive(Debug, thiserror::Error)]
#[error("guest-time budget exceeded")]
pub(crate) struct GuestTimeout;

/// A store limit refused memory or table growth (D29).
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct LimitExceeded(pub(crate) &'static str);

/// The guest called a trapped WASI stub (D28). Carries `<interface>#<function>`.
#[derive(Debug, thiserror::Error)]
#[error("called the trapped WASI stub {0}")]
pub(crate) struct WasiStubCalled(pub(crate) String);

/// [`StoreLimits`] whose refusals are a typed [`LimitExceeded`] error, so the executor can
/// tell a limit from other faults by downcasting rather than by message text (D31).
pub(crate) struct Limiter(StoreLimits);

impl Limiter {
    pub(crate) fn new(config: &HostConfig) -> Self {
        Self(
            StoreLimitsBuilder::new()
                .memory_size(config.max_memory_bytes)
                .instances(usize::try_from(config.max_instances).unwrap_or(usize::MAX))
                .tables(usize::try_from(config.max_tables).unwrap_or(usize::MAX))
                .memories(usize::try_from(config.max_memories).unwrap_or(usize::MAX))
                .table_elements(config.max_table_elements)
                .trap_on_grow_failure(true)
                .build(),
        )
    }
}

impl ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        match self.0.memory_growing(current, desired, maximum) {
            Ok(true) => Ok(true),
            _ => Err(wasmtime::Error::new(LimitExceeded("linear memory"))),
        }
    }

    fn memory_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        Err(wasmtime::Error::new(LimitExceeded("linear memory")))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        match self.0.table_growing(current, desired, maximum) {
            Ok(true) => Ok(true),
            _ => Err(wasmtime::Error::new(LimitExceeded("table elements"))),
        }
    }

    fn table_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        Err(wasmtime::Error::new(LimitExceeded("table elements")))
    }

    fn instances(&self) -> usize {
        self.0.instances()
    }

    fn tables(&self) -> usize {
        self.0.tables()
    }

    fn memories(&self) -> usize {
        self.0.memories()
    }
}

/// One narration line (§2, §2.2.2 IS4): what a function reported while it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct NarrationEntry {
    /// Call depth of the narrating function: 0 for the function invoked directly.
    pub depth: usize,
    /// The description the function was invoked under, or [`ENTRY_FUNCTION`] for a direct
    /// [`crate::Executor::invoke`].
    pub function: String,
    /// The narrated text.
    pub text: String,
}

impl NarrationEntry {
    /// A narration entry.
    pub fn new(depth: usize, function: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            depth,
            function: function.into(),
            text: text.into(),
        }
    }
}

/// [`NarrationEntry::function`] of a function run by [`crate::Executor::invoke`].
pub const ENTRY_FUNCTION: &str = "<entry>";

/// The store data of one top-level invocation (D25).
///
/// The caller's `Context` is moved in for the call (`Store<T>` needs `T: 'static`) and moved
/// back on every path by the executor.
pub(crate) struct HostState {
    pub(crate) ctx: Context,
    /// The payload layer's frame (§2.1, D23), exited by the executor.
    pub(crate) frame: Option<Frame>,
    /// Descriptions stored while the payload layer was on top, the written set (D27), each with
    /// its stored size (description plus JSON text) for `max_stored_bytes` (D29).
    pub(crate) written: BTreeMap<String, usize>,
    /// Sum of the sizes in `written`.
    stored_bytes: usize,
    /// Embedder calls caused by imports so far (`max_embed_calls`, D29).
    embed_calls: usize,
    /// JSON bytes handed to the parser so far (`max_parsed_json_bytes`, D29).
    parsed_bytes: usize,
    pub(crate) narration: Vec<NarrationEntry>,
    narration_bytes: usize,
    function: String,
    config: HostConfig,
    pub(crate) limiter: Limiter,
    started: Instant,
    /// Time spent inside host imports, excluded from the guest-time budget (D29).
    host_time: Duration,
    #[cfg(test)]
    pub(crate) hooks: TestHooks,
}

/// Test hooks of an invocation, set on the `Executor` and copied into its state.
#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct TestHooks {
    /// Extra host-side time inside `load`, `store` and `narrate`.
    pub(crate) host_delay: Duration,
    /// Makes the executor lose the payload frame, so restoring the context fails.
    pub(crate) lose_frame: bool,
}

impl HostState {
    pub(crate) fn new(ctx: Context, frame: Frame, function: &str, config: &HostConfig) -> Self {
        Self {
            ctx,
            frame: Some(frame),
            written: BTreeMap::new(),
            stored_bytes: 0,
            embed_calls: 0,
            parsed_bytes: 0,
            narration: Vec::new(),
            narration_bytes: 0,
            function: function.to_owned(),
            config: config.clone(),
            limiter: Limiter::new(config),
            started: Instant::now(),
            host_time: Duration::ZERO,
            #[cfg(test)]
            hooks: TestHooks::default(),
        }
    }

    /// Test hook: sleeps for `hooks.host_delay`. Called inside each import body, so removing
    /// an import's `timed` wrapper makes the delay count as guest time.
    #[cfg(test)]
    fn test_delay(&self) {
        std::thread::sleep(self.hooks.host_delay);
    }

    /// The written set's descriptions, in order.
    #[cfg(test)]
    pub(crate) fn written_descriptions(&self) -> Vec<String> {
        self.written.keys().cloned().collect()
    }

    /// Counts one embedder call against `max_embed_calls` (D29), or refuses it.
    fn charge_embed(&mut self) -> Result<(), WitError> {
        let max = self.config.max_embed_calls;
        if self.embed_calls >= max {
            return Err(WitError::Limit(format!(
                "this invocation made {max} embedder calls, the limit"
            )));
        }
        self.embed_calls += 1;
        Ok(())
    }

    /// Counts `len` JSON bytes against `max_parsed_json_bytes` (D29), or refuses them.
    fn charge_parse(&mut self, len: usize) -> Result<(), WitError> {
        let total = self.parsed_bytes.saturating_add(len);
        let max = self.config.max_parsed_json_bytes;
        if total > max {
            return Err(WitError::Limit(format!(
                "this invocation would parse {total} JSON bytes, limit is {max}"
            )));
        }
        self.parsed_bytes = total;
        Ok(())
    }

    /// Wall time since the invocation started, minus time spent inside host imports (D29).
    pub(crate) fn guest_time(&self) -> Duration {
        self.started.elapsed().saturating_sub(self.host_time)
    }

    /// Runs one import body, adding its duration to the host time (D29).
    fn timed<R>(&mut self, body: impl FnOnce(&mut Self) -> R) -> R {
        let start = Instant::now();
        let result = body(self);
        self.host_time = self.host_time.saturating_add(start.elapsed());
        result
    }

    fn text_limit(&self, what: &str, text: &str) -> Result<(), WitError> {
        let max = self.config.max_text_bytes;
        if text.len() > max {
            return Err(WitError::Limit(format!(
                "{what} is {} bytes, limit is {max}",
                text.len()
            )));
        }
        Ok(())
    }
}

/// `text` cut to at most `max` bytes on a char boundary.
pub(crate) fn truncate_text(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut cut = max;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
    }
    text
}

/// Deepest nesting of arrays and objects in `text`, ignoring brackets inside strings. Exact for
/// valid JSON; for invalid JSON it is only an estimate, and parsing then fails anyway.
fn json_depth(text: &str) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for b in text.bytes() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' | b'{' => {
                depth += 1;
                max = max.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// Parses a guest's JSON text (D26) under `max_json_bytes` and `max_json_depth` (D29), both
/// checked before parsing. `serde_json`'s own recursion limit stays on (never
/// `unbounded_depth`). Error messages never quote the input.
pub(crate) fn parse_json(text: &str, config: &HostConfig) -> Result<Value, WitError> {
    if text.len() > config.max_json_bytes {
        return Err(WitError::Limit(format!(
            "JSON value is {} bytes, limit is {}",
            text.len(),
            config.max_json_bytes
        )));
    }
    let depth = json_depth(text);
    if depth > config.max_json_depth {
        return Err(WitError::Limit(format!(
            "JSON value is nested {depth} deep, limit is {}",
            config.max_json_depth
        )));
    }
    serde_json::from_str(text).map_err(|e| {
        WitError::InvalidJson(format!(
            "invalid JSON at line {} column {}",
            e.line(),
            e.column()
        ))
    })
}

fn fault(what: &str, e: impl std::fmt::Display) -> wasmtime::Error {
    wasmtime::Error::new(HostFault(format!("{what}: {e}")))
}

fn unsupported<T>(name: &str) -> Result<T, WitError> {
    Err(WitError::Unsupported(format!(
        "{name} not available in this host"
    )))
}

impl HostState {
    /// The checks of `store` that come before any work: text limit, `max_stored_entries` and
    /// `max_stored_bytes` (D29). Returns the entry's size and the new stored total.
    fn admit_store(&self, description: &str, value: &str) -> Result<(usize, usize), WitError> {
        self.text_limit("description", description)?;
        let previous = self.written.get(description).copied();
        let max_entries = self.config.max_stored_entries;
        if previous.is_none() && self.written.len() >= max_entries {
            return Err(WitError::Limit(format!(
                "this invocation stored {max_entries} descriptions, the limit"
            )));
        }
        let size = description.len().saturating_add(value.len());
        let total = self
            .stored_bytes
            .saturating_sub(previous.unwrap_or(0))
            .saturating_add(size);
        let max_bytes = self.config.max_stored_bytes;
        if total > max_bytes {
            return Err(WitError::Limit(format!(
                "stored values would be {total} bytes, limit is {max_bytes}"
            )));
        }
        Ok((size, total))
    }
}

impl Host for HostState {
    /// §2.1 `load`: searches the layers top-down (D12), so a guest also sees its callers'
    /// layers below its payload layer (D27). A miss is `Ok(None)`. Each call embeds the query
    /// and counts against `max_embed_calls` (D29).
    fn load(&mut self, query: String) -> wasmtime::Result<Result<Option<Loaded>, WitError>> {
        self.timed(|s| {
            #[cfg(test)]
            s.test_delay();
            if let Err(e) = s
                .text_limit("query", &query)
                .and_then(|()| s.charge_embed())
            {
                return Ok(Err(e));
            }
            let Some(hit) = s.ctx.load(&query).map_err(|e| fault("load", e))? else {
                return Ok(Ok(None));
            };
            let value = serde_json::to_string(&hit.value).map_err(|e| fault("load", e))?;
            Ok(Ok(Some(Loaded {
                description: hit.description,
                value,
                score: hit.score,
            })))
        })
    }

    /// §2.1 `store`: writes to the top layer, which is the payload layer (D11: an exact
    /// description is overwritten in place), and records the description in the written set
    /// (D27).
    ///
    /// Bounded per invocation (D29): `max_stored_entries` distinct descriptions,
    /// `max_stored_bytes` of live description plus JSON text (an overwrite replaces the old
    /// size), `max_parsed_json_bytes` handed to the parser (accepted or not), and
    /// `max_embed_calls` (a new description is embedded; an overwrite is not).
    fn store(
        &mut self,
        description: String,
        value: String,
    ) -> wasmtime::Result<Result<(), WitError>> {
        self.timed(|s| {
            #[cfg(test)]
            s.test_delay();
            let (size, total) = match s.admit_store(&description, &value) {
                Ok(admitted) => admitted,
                Err(e) => return Ok(Err(e)),
            };
            // Only text within `max_json_bytes` reaches the parser.
            if value.len() <= s.config.max_json_bytes
                && let Err(e) = s.charge_parse(value.len())
            {
                return Ok(Err(e));
            }
            let value = match parse_json(&value, &s.config) {
                Ok(v) => v,
                Err(e) => return Ok(Err(e)),
            };
            if s.ctx.top().get_exact(&description).is_none()
                && let Err(e) = s.charge_embed()
            {
                return Ok(Err(e));
            }
            s.ctx
                .store(&description, value)
                .map_err(|e| fault("store", e))?;
            s.written.insert(description, size);
            s.stored_bytes = total;
            Ok(Ok(()))
        })
    }

    /// §2 `narrate`: appends to the trace returned with the outputs, within
    /// `max_text_bytes`, `max_narration_entries` and `max_narration_bytes` (D29). Each entry
    /// counts its text plus the description of the narrating function, which it carries.
    fn narrate(&mut self, text: String) -> wasmtime::Result<Result<(), WitError>> {
        self.timed(|s| {
            #[cfg(test)]
            s.test_delay();
            if let Err(e) = s.text_limit("narration", &text) {
                return Ok(Err(e));
            }
            let max_entries = s.config.max_narration_entries;
            if s.narration.len() >= max_entries {
                return Ok(Err(WitError::Limit(format!(
                    "narration has {max_entries} entries, the limit"
                ))));
            }
            let bytes = s
                .narration_bytes
                .saturating_add(s.function.len())
                .saturating_add(text.len());
            let max_bytes = s.config.max_narration_bytes;
            if bytes > max_bytes {
                return Ok(Err(WitError::Limit(format!(
                    "narration would be {bytes} bytes, limit is {max_bytes}"
                ))));
            }
            s.narration_bytes = bytes;
            s.narration
                .push(NarrationEntry::new(0, s.function.clone(), text));
            Ok(Ok(()))
        })
    }

    fn do_(
        &mut self,
        _description: String,
        _payload: String,
    ) -> wasmtime::Result<Result<Resource<Outputs>, WitError>> {
        Ok(unsupported("do"))
    }

    fn lm(&mut self, _prompt: String) -> wasmtime::Result<Result<String, WitError>> {
        Ok(unsupported("lm"))
    }

    fn extract(
        &mut self,
        _text: String,
        _description: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(unsupported("extract"))
    }

    fn convert(
        &mut self,
        _value: String,
        _target: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(unsupported("convert"))
    }

    fn smart_convert(
        &mut self,
        _value: String,
        _target: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(unsupported("smart-convert"))
    }

    fn invoke_tool(
        &mut self,
        _name: String,
        _args: String,
    ) -> wasmtime::Result<Result<String, WitError>> {
        Ok(unsupported("invoke-tool"))
    }
}

/// The `outputs` resource (D27) is created only by `do` (slice 03), so in this host no guest
/// can hold a handle; the methods are unreachable and fault if ever called.
impl HostOutputs for HostState {
    fn load(
        &mut self,
        _self_: Resource<Outputs>,
        _query: String,
    ) -> wasmtime::Result<Result<Option<Loaded>, WitError>> {
        Err(fault(
            "outputs.load",
            "no outputs resource exists in this host",
        ))
    }

    fn get(
        &mut self,
        _self_: Resource<Outputs>,
        _description: String,
    ) -> wasmtime::Result<Option<String>> {
        Err(fault(
            "outputs.get",
            "no outputs resource exists in this host",
        ))
    }

    fn to_json(&mut self, _self_: Resource<Outputs>) -> wasmtime::Result<String> {
        Err(fault(
            "outputs.to-json",
            "no outputs resource exists in this host",
        ))
    }

    fn drop(&mut self, _rep: Resource<Outputs>) -> wasmtime::Result<()> {
        Ok(())
    }
}

/// Test helper: a state for a direct `<entry>` invocation in a fresh context (`FakeEmbedder`,
/// empty payload layer on top).
#[cfg(test)]
pub(crate) fn test_state(config: &HostConfig) -> HostState {
    test_state_named(config, ENTRY_FUNCTION)
}

/// Test helper: as [`test_state`], with the function invoked under `function`.
#[cfg(test)]
pub(crate) fn test_state_named(config: &HostConfig, function: &str) -> HostState {
    use std::sync::Arc;
    let mut ctx = Context::new(
        Arc::new(arc_embed::FakeEmbedder::new(64).unwrap()),
        arc_core::ContextConfig::default(),
    )
    .unwrap();
    let frame = ctx.enter(&arc_core::Outputs::new()).unwrap();
    HostState::new(ctx, frame, function, config)
}

/// Test helper: calls every unsupported primitive on a fresh state.
#[cfg(test)]
pub(crate) fn unsupported_results(exec: &crate::Executor) -> Vec<(&'static str, WitError)> {
    let mut s = test_state(exec.config());
    let e = |r: wasmtime::Result<Result<String, WitError>>| r.unwrap().unwrap_err();
    vec![
        (
            "do",
            s.do_(String::new(), "{}".into()).unwrap().unwrap_err(),
        ),
        ("lm", e(s.lm(String::new()))),
        ("extract", e(s.extract(String::new(), String::new()))),
        ("convert", e(s.convert("1".into(), String::new()))),
        (
            "smart-convert",
            e(s.smart_convert("1".into(), String::new())),
        ),
        ("invoke-tool", e(s.invoke_tool(String::new(), "{}".into()))),
    ]
}
