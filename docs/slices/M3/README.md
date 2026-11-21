# M3 slices: Cache execution host

D5 is decided (user, 2026-11-20): cache functions are `wasm32-wasip2` components run in
`wasmtime`. M3 builds the host and runs a **hand-written** cache end to end. Decisions
D25–D31 in `docs/ARCHITECTURE.md` belong to M3.

Order: 01 → (01b ∥ 02) → 03 → 04 → 05a → 05b → 06; 05b also needs 01b (06 waits for M2 slice 04 on `main`).

| # | Slice | Depends on | Security review |
|---|---|---|---|
| 01 | [WIT, guest toolchain, host skeleton](01-wit-and-toolchain.md) | – | yes (import allowlist) |
| 01b | [Generated-source build gate](01b-source-gate.md) | 01 | yes (**explicit sign-off**: build-time host access) |
| 02 | [Sandboxed invocation: load/store/narrate + limits](02-sandboxed-invocation.md) | 01 | yes (fuel, epoch, memory, WASI) |
| 03 | [`do`, function registry, outputs](03-do-and-registry.md) | 02 | yes (frame isolation, depth) |
| 04 | [LLM and tool primitives behind a host trait](04-llm-primitives.md) | 02 | yes (model output into the host) |
| 05a | [Host hardening before the e2e](05a-host-hardening.md) | 03, 04 | yes (caps, component cache) |
| 05b | [Hand-written GSM8K cache, e2e, D29 calibration](05b-gsm8k-cache-e2e.md) | 05a, 01b | yes (sign-off on the whole sandbox) |
| 06 | [arc-llm adapter for the primitives](06-arc-llm-adapter.md) | 04, M2/04 | yes (paid path through the guard) |

Every slice: `reviewer-spec` runs on a **different model** than the implementer (Sonnet for
spec when the implementer is Opus), `reviewer-security` is mandatory, plus `reviewer-rust` and
`reviewer-tests`.

## Evidence behind the decisions (probe, 2026-11-20, scratch crates, not committed)
- `wasmtime = "=50.0.3"`, `default-features = false`, features
  `runtime, cranelift, component-model, std`: 117 crates, `cargo deny check` (0.22.0, this
  repo's unchanged `deny.toml`) → `advisories ok, bans ok, licenses ok, sources ok`. Only
  `multiple-versions` warnings. Re-run with **cargo-deny 0.21.0 (CI's version)** on the host
  probe plus `syn = 2.0.119` (`full, visit, parsing`), `proc-macro2`, `tempfile` (slice 01b):
  `advisories ok, bans ok, licenses ok, sources ok`. Same result for the guest probe
  (wit-bindgen 0.63 + serde_json). `deny.toml` unchanged in both.
- Guest: `wit-bindgen = "0.63"` (`default-features = false`, `macros`, `realloc`) +
  `serde_json`, `cdylib`, `wasm32-wasip2`, release + `panic = "abort"` + LTO: 125 KB
  component, 0.6 s incremental build, `cargo deny` clean.
- A std `wasm32-wasip2` guest that never touches I/O still **imports 14 WASI interfaces**:
  `wasi:io/{poll,error,streams}`, `wasi:clocks/monotonic-clock`,
  `wasi:cli/{stdout,stderr,stdin,environment,exit,terminal-input,terminal-output,terminal-stdin,terminal-stdout,terminal-stderr}`
  (all `@0.2.12`). Linking them as **traps** ran the guest to completion: they are link-time
  only. So the host needs no `wasmtime-wasi` at all (D28).
- `Component::from_binary` of that guest: ~107 ms. No on-disk `.cwasm` cache needed, and
  `Component::deserialize` is `unsafe` (D30).
- Nested `do`: a `func_wrap` import gets `StoreContextMut`, instantiates another component in
  the **same Store** and calls it. It works; fuel is shared across the call tree (outer + inner
  ≈ 91 K fuel for the probe), and `set_fuel(1000)` traps with "all fuel consumed" (D29).
- `wasmtime::component::bindgen!` on the host compiles clean under `unsafe_code = "deny"` and
  clippy pedantic. Its generated host traits take `&mut self` without the store, so `do` (which
  must instantiate) is wired with `Linker::func_wrap`.
- WIT gotcha: `do` is a Rust keyword; in WIT write `%do`, and wit-bindgen names it `do_`.
