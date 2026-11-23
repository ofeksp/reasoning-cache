# Handoff: quality / 04-core (2026-11-23)

**Done:** quality/04 (`Layer` over `FlatIndex<Entry>`, `Embedding` as `Arc<[f32]>`,
`FunctionRegistry` alias + `HostConfig::function_registry`, owned `Context::enter` /
`Layer::from_map` / `Context::with_payload` so nested `do` moves its payload, arc-core doc drift),
PR #122 (merged with this handoff). Decisions: none.

## Next
1. Slice 05 (test infrastructure): arc-core's three `FakeEmbedder` counting wrappers and the
   `outputs` helpers are untouched here; many test call sites now pass `Outputs` by value
   (`c.enter(outputs(..))`), so a shared helper should return an owned map.
2. Optional, no slice yet: `Executor::invoke`/`call`/`invoke_named` still take `&Outputs` and
   clone it once at `exec.rs` frame entry; taking `Outputs` by value would remove the last
   payload copy (touches arc-build callers).

## Gotchas
- `Layer::retain` now filters in one pass (`FlatIndex::remove_where`); a panicking predicate
  leaves the layer partly filtered (documented; the host's predicate cannot panic).
- `FlatIndex::keys_mut` lets a caller change a key without its embedding; `Layer` keeps the
  description private and changes only values in place. A new user of `keys_mut` must keep the
  embedded part of its key fixed.
- `dispatch::enter` and `Callee::payload` are `pub(crate)` only for the move test in
  `src/tests/dispatch.rs`.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-core -p arc-embed -p arc-host
```
