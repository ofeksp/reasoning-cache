# Triage: Codex review of M3 at 0036cc3a (main)

Checked against code at 0036cc3; scratch tests run in a throwaway worktree (since removed):
`cargo test -p arc-host --lib triage` -> lm refusal leaves 3 calls on the fake, extract after
parse exhaustion leaves 2 calls, `convert("1.00000000000000001","integer")` = Ok(1),
`convert(1.0|0.0,"boolean")` = Err.

Summary: 4 DUPLICATE, 12 CONFIRMED, 3 PARTIAL, 0 REFUTED. No confirmed blocker or major remains
after re-rating (the blocker is a duplicate). Worst new finding: minor.

## Blocker
B1. Adapter timeout drops budget stop latch: DUPLICATE (M2 major 3). One-line check: llm.rs:236
wraps `client.complete` in `tokio::time::timeout`; client.rs:507-510 settles in `blocking(..)`
and only latches via `budget_failure` after that await, so a cancel loses it. Structure as described.

## Major
M1. Refused `load` deep-clones the value: DUPLICATE (M1 major 3). context.rs:215 `hit.value.clone()`
before imports.rs:797 `json_out`. Confirmed in shape.

M2. Entry payload reaches embedder before host limits: PARTIAL, minor.
- exec.rs:303 `ctx.enter(payload)` precedes `HostState::new`; layer.rs:96 batch-embeds every key and
  clones every value, with no host admission.
- Mitigated on the build path: implement.rs:635-653 requires test_inputs keys to be exactly the
  planned input descriptions (themselves capped at `max_text_bytes` by validate.rs), the root
  payload is the validated Phase 3 parameters; values are bounded only by B's reply size. Embedder
  is local CPU (no spend). Still worth an admission check on the public `invoke_named` API
  before M5 serving feeds query-derived payloads.
- Slice: host import budgets.

M3. Returned descriptions escape the byte limit: DUPLICATE (M1 minor 7). imports.rs:785/1155 return
`hit.description` uncharged; handoff M3-end.md:80 tracks it.

M4. Refused `lm` reply doesn't exhaust returned budget: CONFIRMED, minor (not major).
- imports.rs:909 uses `charge_returned`, which refuses without setting `returned_bytes = max`
  (imports.rs:530-539), unlike `returned()` at imports.rs:1104-1110; the preflight at
  imports.rs:1028 therefore lets the next `lm` through. Scratch test: 3rd call reaches the fake.
- Why minor: paid calls stay bounded by `max_primitive_calls`/`max_primitive_time` and the budget
  guard, and a guest can already burn those calls with 1-byte replies. It contradicts the
  call_primitive doc ("no (paid) call is made for it").
- Slice: host import budgets.

M5. `extract`/`smart-convert` called with parse budget exhausted: CONFIRMED, minor.
- call_primitive (imports.rs:1011-1040) checks calls, time, returned bytes, not
  `max_parsed_json_bytes`; model_value (imports.rs:1060) then refuses. Scratch test: 2nd extract
  reaches the fake with parse budget 1. Same bound argument as M4.
- Slice: host import budgets.

M6. Untrusted fields can close the adapter's prompt delimiters: CONFIRMED, minor.
- llm.rs:228 sends no system blocks (`request(Vec::new(), ..)`); llm.rs:289/301 interpolate
  text/description/target/value raw between `<text>`/`<target>` tags; no `<` escaping, unlike
  arc-build prompts.rs:194-197 `escape`.
- Why minor: output is validated as one JSON value and only goes back to the guest as data, with
  no tool calls or capability. The injected text belongs to the same query whose answer it skews.
  Escaping plus a system message is cheap hardening. It doesn't remove injection risk.
- Slice: adapter prompt structure.

M7. Directory symlinks skip the toolchain tree check: CONFIRMED, minor.
- toolchain.rs:393-406 `trusted_tree` recurses only on `file_type().is_dir()` (lstat), so a dir
  symlink is checked at its target (metadata follows) but its contents aren't; called at :220
  before `query(rustc,"-vV")` at :228.
- Why minor: needs a symlink already inside a trusted sysroot that points at a dir with
  group/world-writable contents. That's a pre-existing local misconfiguration, not reachable by
  generated code. The check is best-effort anyway (host libs outside the sysroot are unchecked, per
  the M4-08 handoff).
- Fix: reject dir symlinks or descend into canonical targets with a visited set.
- Slice: build-env/toolchain.

M8. Unbounded `fs::read` of registry cache/index: PARTIAL, nit.
- function_build.rs:704/715 read the whole file before checksumming, with no regular-file or size
  check.
- But the source is the operator's own `$CARGO_HOME` (function_build.rs:179). Anyone who can
  plant a FIFO or a huge file there already controls the user's cargo. Robustness only.
- Slice: build-env/toolchain (optional).

M9. Failed builds skip the shared-target size cap: CONFIRMED, minor.
- function_build.rs:421-431: `builder.build(..)?` returns before `check_target_size`. With the
  default `target_per_source = true`, `RemoveOnDrop` cleans up on failure (function_build.rs:515),
  so this only affects the opt-out shared-target mode, where the next successful build's check
  empties it.
- Slice: build-env/toolchain.

M10. Per-source cleanup removes any `fn-*` entry: CONFIRMED, nit/minor.
- function_build.rs:524-542 removes every `fn-*` dir/file in the target root. The root is a
  user-owned 0700 dir (`private_dir`, :593-620, default work_dir/target), so this is only an
  operator foot-gun if `target_dir` points at a shared dir. Matching `fn-<64 hex>` dirs only is a
  one-liner, and the test per_source.rs:169 should flip.
- Slice: build-env/toolchain.

M11. Wasmtime compilation outside resource limits: PARTIAL, minor.
- module.rs:211 `Component::from_binary` (Cranelift) runs before import/export checks, with no
  deadline or memory cap; it's called from implement.rs:751 and the store loader.
- Input is capped at `max_component_bytes` (16 MiB) and only comes from `build_function` output
  of size-capped, gated source (or digest-pinned stored components, D45). Exploiting it means
  coaxing rustc into a pathological-to-compile wasm. Cheap fix: run import/export checks with
  wasmparser before compiling, and consider a lower cap or a compile watchdog for generated
  components.
- Slice: compile limits.

M12. Store reload changes tie-break order: DUPLICATE (M1 major 1). library.rs:92 iterates the
BTreeMap by description; store.rs:500 re-registers in manifest order; registry.rs:169 keeps the
earliest on ties.

## Minor
m1. `outputs.get` skips `text_limit`: CONFIRMED, nit. imports.rs:1182-1196 has no `text_limit`,
so an oversize description is a miss (`Ok(None)`), not `limit`. No resource impact because args
are charged. Slice: host import budgets.

m2. Fractional numeric string converts to integer: CONFIRMED, minor. convert.rs:95 parses into an
f64 `Number` (no `arbitrary_precision`), then `integral` (:54-65) sees 1.0. Scratch: Ok(1). Same
precision loss applies to any JSON float input; decide whether a string's decimal digits should
decide integrality. Slice: host import budgets (convert semantics) or a tiny standalone fix.

m3. Boolean rejects 1.0/0.0: CONFIRMED, nit. convert.rs:72 `as_u64()` is None for float-backed
numbers. Scratch: Err for both, so `smart-convert` pays a needless model call. Same slice as m2.

m4. gsm8k fixture rounds the fraction: CONFIRMED, nit. guests/gsm8k/entry.rs:14-20 `number_json`
turns |x - round(x)| < 1e-9 into an integer, so 5e-10 becomes 0. It's a test fixture and an
exemplar. Fix it if docs/caches point B at it. Slice: none, or fold into any guest touch.

m5. Worker-thread "never sends" doc false across runtimes: CONFIRMED, nit. llm.rs:30-33 claim
holds only when the handle belongs to the caller's own runtime; doc fix plus an optional
two-runtime test. Slice: adapter prompt structure.

m6. VSZ test passes silently without `ps`: CONFIRMED, nit, already tracked (M3-end.md "Adapter
(06)"). tests/reservation.rs:84-92. Slice: test hygiene (fold anywhere).

## Proposed fix slices
1. Host import budgets (~60-120 prod lines plus tests): M4 (`lm` refusal exhausts the
   budget the way `returned()` does), M5 (parse-room preflight for JSON-reply primitives),
   m1 (`outputs.get` text_limit), M2 (entry-payload admission in `invoke_named`: key count,
   key bytes, value bytes/depth, before `ctx.enter`), optionally m2/m3 convert fixes. Pair with
   the M1 dupes (M1 major 3 borrowed load, M1 minor 7 description charge) since they share
   imports.rs.
2. Adapter prompt structure (~40-60 lines): M6 (fixed instructions as a system block, inputs as
   one escaped JSON data object reusing the arc-build `escape` idea), m5 doc. Fold the M2 major 3
   latch fix in if the same owner takes arc-llm/llm.rs.
3. Build-env/toolchain (~40-80 lines): M7 (dir symlinks), M9 (size check on failure),
   M10 (exact `fn-<hex>` match), optional M8 (regular-file and size check on registry reads).
   Fits the M4/07 builder-hardening slice or the M5 container slice.
4. Compile limits (~30-60 lines, plus a decision): M11 (wasmparser import/export precheck before
   Cranelift; record whether a compile deadline is needed in D29).
5. Leftover nits (fold anywhere): m4 fixture, m6 VSZ skip.
