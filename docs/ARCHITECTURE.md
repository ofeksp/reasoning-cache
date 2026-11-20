# Architecture

Source: Belcak et al., *CPU-ARC: Agentic Reasoning Caching*, arXiv:2611.09891v1.

## The idea in one paragraph
A frontier model (S) solves a problem. A builder model (B) reads S's transcript and
breaks the reasoning into **semantic functions**: code addressed by natural-language
descriptions, not names. B also writes a parameterized **entry point** that covers a
whole class of "equirational" problems. When a new problem arrives, it is embedded and
matched against the entry points. On a hit, a small model (T) extracts the parameters
and the cache runs on the CPU. The output comes with a narration trace as its
explanation. On a miss, the problem falls back to S. The paper reports 16–291× lower
invocation cost.

## Concepts → crates

| Paper concept | Where |
|---|---|
| Semantic function `f: Context → dict[str, Any]` | `arc-core` |
| Context = stack of memory layers, each a vector store; `load` searches top-down | `arc-core` |
| Primitives `load`, `do`, `narrate`, `lm`, `extract`, `convert`/`smart_convert`, `invoke_tool` | `arc-host` (wasm host imports, D25–D31; LLM-backed ones call `arc-llm`) |
| Registries: entry points + function descriptions (vector-indexed) | `arc-core` + `arc-embed` |
| Embeddings (EmbeddingGemma, 768-d) + flat index | `arc-embed` |
| Roles S, B, T, G, J | `arc-llm` |
| Construction pipeline §2.2.1: isolation → decomposition → parameter recognition → planning → implement/verify loop (J judges each function; static check that `narrate` calls are present), then root-level validation (Stage 1 correctness, Stage 2 N extraction round-trips via T) | future `arc-build` |
| Entry points §2.2.1: register both the template `q(•1…•n)` and the original input `q(o)` | `arc-core` registry, written by `arc-build` |
| Per-sample cache merged into a master cache on success (§3.4) | `arc-build` (needed once there is more than one seed, i.e. M6) |
| Invocation pipeline IS1–IS4 + gated `serve()` | future `arc-serve` (or in `arc-core`) |
| Evaluation (SAcc/CAcc/fidelity, phrasal/parametric/combined perturbations) | future `arc-eval` |
| Compilation to a standalone module | later, optional |

## Decisions

| # | Decision | Status |
|---|---|---|
| D1 | Rust 1.100.0, edition 2024, toolchain pinned | decided |
| D2 | B writes cache functions in **Rust** (the paper uses Python) | decided |
| D3 | EmbeddingGemma 2 runs **in-process via ONNX Runtime** (`ort` crate) on CPU | superseded by D33 (user, 2026-11-20) |
| D4 | S/B/G/J = `claude-opus-5-5`, T = `claude-haiku-5-5`, overridable per role via env | decided |
| D5 | How generated Rust is executed: **WebAssembly components** (`wasm32-wasip2`) run in `wasmtime`, primitives as WIT host imports, no WASI filesystem/network/env, fuel + epoch limits (see below) | decided (user, 2026-11-20) |
| D6 | `dict[str, Any]` ↔ `serde_json::Value` (maps as `serde_json::Map`; `arc_core::Outputs`). Unlike Python dicts, `Outputs` does not preserve insertion order (key order under current features): same-score payload ties resolve by key order and `Layer::into_outputs` loses `store` order, while `Layer::iter` keeps insertion order. | decided (M1) |
| D7 | Async: `tokio`; HTTP: `reqwest` 0.13 + rustls (aws-lc-rs provider, platform verifier; `default-features = false`, features `json`, `rustls`) | proposed |
| D8 | IS1 similarity threshold, extraction round-trips N, granularity default: the paper does not give these, so they are configurable and calibrated on a dev split | proposed |
| D9 | Thinking/sampling: the paper gives S and B a 4096-token thinking budget and runs T at temperature 0 (§3.4). Neither is expressible on our models: `budget_tokens` and non-default `temperature` return HTTP 400 on Opus 5.5 / Haiku 5.5. We use adaptive thinking with a configurable `effort` per role (default S/B/G/J `high`, T `low`) and get determinism from record/replay, not temperature. | proposed (deviation from paper) |
| D10 | `Embedder` is a **synchronous**, object-safe `Send + Sync` trait with a batch `embed(&[&str])`; it returns L2-normalised `Embedding`s, so index similarity is cosine = inner product (§3.4 names FAISS flat but not the metric). Tests use a deterministic feature-hashing `FakeEmbedder` (FNV-1a, stable across Rust releases). | decided (M1) |
| D11 | A memory layer (§2.1) stores entries `description → Value`; only the **description** is embedded. Storing an existing exact description overwrites its value in place. `do`'s payload becomes the callee's layer; the callee's `store`d outputs live in that layer and are returned when it is popped. | decided (M1) |
| D12 | `load` (§2.1) applies a configurable minimum cosine score (`ContextConfig::load_min_score`, default 0.5, **uncalibrated**: placeholder until calibrated with the real embedder on a dev split). Top-down search returns the best hit from the **first** layer that has any hit ≥ threshold, even if a deeper layer scores higher. A miss is `Ok(None)` (`load_required` turns it into an error); the paper does not specify miss behaviour. | decided (M1) |
| D13 | Description registries (§2.1 function registry, §2.2.2 entry points) reject exact duplicate descriptions, allow many descriptions → one item, resolve the best match ≥ a per-registry `min_score`, and break score ties by registration order. Top-k search ignores the threshold (B's reuse check, §2.2.1 Phase 5). | decided (M1) |
| D14 | Budget guard max-cost estimate (M2): prompt tokens bounded by the request's UTF-8 byte length (no network call), plus opaque thinking blocks (D24), every prompt token at the dearest prompt rate (input, cache read, 5m or 1h write) and `max_tokens` at the dearest output rate, each taken over all of the model's tiers; multiplied by the server-side default multiplier (`server_default_bound`, default 1.1: US-only inference can come from a workspace default) and rounded up; summed over the fallback chain. Over-estimates on purpose; `count_tokens` for tighter bounds is a later option | proposed |
| D15 | Tiered prices (Haiku 5.5): the tier is chosen by total prompt tokens = `input + cache_creation + cache_read`; the whole call is billed at that tier; threshold and rates live in `config/prices.toml`. Rates are exact integer micro-dollars per MTok (read from the TOML literal, ≤ 6 decimals); an attempt's cost is summed exactly in `u128` (tokens × rate, times any multiplier) and rounded **up** to whole micro-dollars once per attempt | proposed |
| D16 | Actual cost is computed per attempt from `usage.iterations`, each at the price of the model that ran it (refusals and server-side fallbacks). Pre-output refusals are counted even in categories the API does not bill (conservative) | proposed |
| D17 | Server-side refusal fallbacks (`fallbacks` array, beta `server-side-fallback-2026-07-01`) are supported per role but **off by default**: each fallback attempt can be billed and the allowed targets for Opus 5.5 can only be confirmed from `/v1/models` (a live call). Haiku 5.5 has no server-side fallback | decided (user, 2026-11-20): off by default. Enabling it requires adding every fallback target model (e.g. `claude-opus-5`) to `config/prices.toml` first, or the guard refuses/flags the call |
| D18 | Budget ledger is append-only JSONL with reserve → settle/release entries under an OS file lock; an unsettled reservation counts at its estimate, a corrupt ledger fails closed. **One per-user ledger at a fixed absolute path, shared by every worktree and process**: `<state dir>/reasoning-cache/ledger.jsonl` via the `dirs` crate (macOS `~/Library/Application Support/reasoning-cache/ledger.jsonl`; Linux `$XDG_STATE_HOME` else `~/.local/state`, then `/reasoning-cache/ledger.jsonl`). **No env override** (there is no `ARC_LEDGER_PATH`); tests use a crate-private constructor with a temp path. The guard prices with the **bundled** table only (`PriceTable::bundled()`); `ARC_PRICES_PATH` is not reachable from any guard or client constructor. `ARC_BUDGET_USD` has no library default: live clients refuse to start without it. `ARC_MONTHLY_BUDGET_USD` defaults to 200 and may not exceed 200 (raising the ceiling is a code change and needs the user's OK). **Known user-level limitations** (the guard protects against bugs, not against the user): changing `HOME` / `XDG_STATE_HOME` points it at a fresh ledger; deleting or editing the ledger resets recorded spend; moving the system clock forward into a new month makes earlier spend look like last month's | proposed |
| D19 | M2 client is non-streaming (default `max_tokens` 16000 for S/B/G/J, 2048 for T, 600 s timeout); streaming is a follow-up if B needs larger outputs | proposed |
| D20 | S's "transcript" that B decomposes (§2.2.1) is S's **visible written solution**, not its thinking: Opus 5.5 never returns raw thinking (blocks are omitted or summarized). S's prompt asks for complete step-by-step working and the final answer in the visible output; B never receives or asks for thinking content | proposed |
| D21 | EmbeddingGemma 2 backend (`arc_embed::GemmaEmbedder`, feature `onnx`). **Task prefix:** both `EmbedPurpose::Query` and `Document` default to the model card's symmetric sentence-similarity prompt `task: sentence similarity \| query: `. IS1 compares problem text with problem templates (`q(•)` against `q(o)`, §2.2.2), and `load` compares a description with stored descriptions (§2.1); in both, the two sides are the same kind of text, which is what the symmetric prompt is for. The card's asymmetric search prompts (`task: search result \| query: ` / `title: none \| text: `) stay configurable per purpose. **Pooling** reads the export's pooled+projected `sentence_embedding` output (masked mean over `last_hidden_state` is configurable). **Dim** = Matryoshka truncation to 768 (default)/512/256/128, then L2-normalise (the card normalises after truncating). **Limits:** texts are truncated to `max_tokens` (default 2048, model max 8192); input is first cut to 8 bytes per token of room, so a text costs about `max_tokens` tokens of work, and non-Latin text with long vocabulary pieces may be cut earlier. Batches are at most 256 texts and are split into ONNX runs of at most `max_batch_tokens` (16384) padded tokens. The special tokens around each text come from `tokenizer.json`'s single-sequence `TemplateProcessing` template; padding uses its pad token. **Literal special tokens (decided, manager, 2026-11-20):** `<bos>`, `<eos>`, `<pad>` written in the text are encoded as plain text so that user or LLM-generated text cannot inject control tokens; this is the only difference from Hugging Face `tokenizers` on the official `tokenizer.json` (2/21 test texts, PR #14), so never mix vectors from the Hugging Face pipeline into an index built with this tokenizer. See "D3 notes" | proposed (special-token handling decided) |
| D22 | Anthropic wire types are hand-written; no community crate covers current cost fields (`iterations`, cache-write split, `stop_details`) or is usable types-only (evaluated 2026-11-20: threatflux-anthropic-sdk 0.6.0, adk-anthropic 2.3.0, claudius 0.33.0). Re-evaluate if an official Rust SDK ships | decided |
| D23 | `do` (§2.1) pushes/pops layers via `Context::enter(payload) -> Frame` / `Context::exit(Frame) -> Layer`; there is no raw push/pop/truncate API. Exiting a frame truncates every layer above it (live or abandoned) and returns its own layer; exiting a frame whose layer is gone (inner after outer, or popped-and-replaced) is `FrameGone`; a frame from another Context is `ForeignFrame`. `Frame` is move-only plain data (no lifetimes), so native, async and wasm-host callers can all hold it. `with_payload` exits its frame even if `f` panics (then resumes the panic) and returns f's own error in preference to an exit error. Callers must not let a callee exit frames it did not create (M3: a guest may only exit frames from its own call scope). | decided (M1) |
| D24 | Max-cost estimate (D14) for opaque blocks: each `thinking` / `redacted_thinking` block in the request counts as `max(request.max_tokens, opaque_block_tokens)` prompt tokens at the dearest prompt rate, since it is billed for content its bytes do not carry and may come from another role's turn; `opaque_block_tokens` (in `config/prices.toml`) defaults to 16000, the largest default role `max_tokens` (D19), and must be ≥ every role's `max_tokens`. Follow-up: use the producing turn's actual `output_tokens` when known | proposed |
| D25 | The execution host is a new crate **`arc-host`**; `wasmtime` (=50.0.3, `default-features = false`, `runtime, cranelift, component-model, std`, ~117 crates) never enters `arc-core`, which stays pure data structures for M4/M5. The host is **synchronous** (one `Store` per top-level invocation, nested `do` in the same `Store`); async callers use `spawn_blocking`, and LLM primitives are a sync `Primitives` trait (an `arc-llm` adapter blocks on a captured runtime handle, M3/06) | proposed (M3) |
| D26 | WIT package `arc:cache@0.1.0` (`wit/arc-cache.wit`): world `semantic-function` exports `run: func() -> result<_, string>` and imports `load`, `store`, `narrate`, `do`, `lm`, `extract`, `convert`, `smart-convert`, `invoke-tool` plus an `outputs` resource. WIT has no recursive types, so a D6 `Value` crosses as **JSON text** (`type json = string`), parsed by the host with size and depth caps; recoverable problems are a typed `host-error` the guest can handle. Primitive semantics where the paper is not quoted yet: `convert` is deterministic, `smart-convert` asks the model only when `convert` fails, `extract(text, description)` returns one JSON value, `invoke-tool` dispatches to host-registered tools (none by default) | decided (M3/01) |
| D27 | `do` (§2.1) is **host-atomic**: resolve → `enter` → run callee → `exit` → filter, so no frame handle ever crosses the WIT boundary and a guest cannot exit a frame it did not create (D23). It returns the callee's **written set**: descriptions the callee `store`d into its layer during the call (last write wins), including overwrites of a payload description (D11); untouched payload entries are inputs, not outputs. Outputs come back as an `outputs` resource that keeps the layer's embeddings, so the caller can `load` from them (Figure 2) without re-embedding. Isolation reading: a callee may `load` from its callers' layers (top-down search, §2.1); "isolated" means its writes are popped with its layer | proposed (M3) |
| D28 | Sandbox: no `wasmtime-wasi`. A component may import only `arc:cache/host` plus the 14 WASI 0.2 interfaces Rust std links even when unused (`wasi:io/{poll,error,streams}`, `wasi:clocks/monotonic-clock`, `wasi:cli/{stdin,stdout,stderr,environment,exit,terminal-*}`); those are bound to **traps**. Any other import (filesystem, sockets, random, wall clock, …) is rejected at load time. So env, clocks, stdio and random are unreachable, and `HashMap`/`HashSet` (std seeds them from `wasi:random`) are unusable: cache code uses `BTreeMap`/`BTreeSet`, and the D30 source gate says so in its rejection message. Guest crates may contain `unsafe` (wit-bindgen glue): the wasm sandbox, not guest lints, is the boundary | decided (M3/01) |
| D29 | Limits (configurable, **uncalibrated** defaults): fuel 100 M per top-level invocation, shared by the whole `do` tree (probe: a 2-level call used ~91 K); epoch tick 10 ms with a **guest-time** budget of 5 s that excludes time spent in host imports (so a slow LLM call doesn't time the guest out); 64 MiB linear memory, 64 instances, 16 `do` levels, 1024 live `outputs` handles per invocation; components ≤ 16 MiB before compiling (`max_component_bytes`); guest builds time out (`BuildOptions::timeout`) with a capped log; `build_function` builds (M3/01b) also get `RLIMIT_CPU` 240 s per compiler process (enforced on Linux and macOS) and `RLIMIT_AS` 8 GiB per process on **Linux only** (macOS does not enforce an address-space limit, so a hostile source can still use unbounded memory there until the timeout: documented gap), a 16 MiB cap on the built `.wasm` (checked before it is read) and a 2 GiB cap on the target directory (checked after the build, which then empties it); JSON values ≤ 1 MiB and depth ≤ 64; texts ≤ 64 KiB; narration ≤ 4096 entries / 1 MiB; `do` resolution `min_score` 0.5 (D13). M3/02 additions (`arc_host::HostConfig`, all **uncalibrated**; zeros and `epoch_tick > guest_time_budget` rejected by `validate`): ≤ 64 tables and ≤ 10 000 elements per table per store; at most 1 linear memory per store (`max_memories`; a Rust guest has one), so the memory cap, which applies to each linear memory and comes only from the store limiter (a declared maximum is ignored), also bounds the total; per-invocation host-work caps, because time inside host imports is excluded from the guest-time budget and an import costs the guest little fuel: ≤ 4096 embedder calls (`max_embed_calls`: each `load` query and each `store` of a new description), ≤ 64 MiB of JSON handed to the parser (`max_parsed_json_bytes`, accepted or not), ≤ 1024 distinct stored descriptions (`max_stored_entries`) and ≤ 4 MiB of live stored description plus JSON text (`max_stored_bytes`, an overwrite replaces the old size; a parsed `Value` takes roughly 16x its JSON text in host memory), each returned to the guest as `host-error::limit`; narration bytes count each entry's text plus its function description, and `invoke_named`'s description must fit the text limit; the JSON size and depth are checked before parsing, and `max_json_depth` may be at most 127 because `serde_json`'s own limit (kept on) is 128; a guest's `Err` message is cut to the text limit. Measured on the pinned toolchain: std's `Instant::now()` links `wasi:clocks/wall-clock`, so such a guest is rejected by `compile` (D28) instead of trapping. | proposed (M3) |
| D30 | Wasm build: target `wasm32-wasip2` in `rust-toolchain.toml`; guest crates live in a separate `guests/` workspace with its own committed `Cargo.lock` (fmt, clippy and cargo-deny run on it in the gates). Compiling runs `rustc`/`cargo` on the **host**, outside the sandbox, so LLM-written code is built only via `build_function`: (1) B supplies **one source file**, inserted as `src/generated.rs` into a host-owned crate template (host-written `Cargo.toml`, fixed deps pinned by a committed lockfile, no `build.rs`, `[lib]` only); (2) an **allow-list source gate** (`syn` AST pass + recursive token pass) rejects `include*!`/`env!`/`option_env!`/`concat_idents!`, `#[path]` and other non-allow-listed attributes, inner attributes, `mod x;`, `extern crate`/`extern` blocks, `unsafe`, macro definitions, macros outside an allow-list, alias smuggling via `use … as`, and `HashMap`/`HashSet` (D28); a rejected file never reaches cargo; (3) the build runs `--offline --locked` with a scrubbed env in a fresh temp dir containing only the template and that file. Outputs go to `target/guests` (tests) or `caches/` (M4, gitignored); a function build's target directory may be shared between configs, and builds using it are serialised by a lock in it until the `.wasm` is read (D35). Only `.wasm` is kept on disk: compiling one is ~0.1 s, and `Component::deserialize` (for `.cwasm`) is `unsafe`. Implemented in M3/01b (`arc_host::{source_gate, function_build}`): the template is `guests/template` (`build = false`, `arc-guest` by path), embedded in `arc-host` at compile time. Gate details beyond the list above: identifiers must be ASCII (confusables, NFC); the token pass also checks attributes, `unsafe`, `extern`, `mod x;`, `as <macro>` and inner attributes inside macro arguments (which `syn` leaves unparsed); `//!` is an inner attribute and is rejected; besides the 128-level bracket depth, at most 1024 tokens may nest without a `;`, a `=>` (or a `,` outside generics/closure parameters), because `syn` also recurses on `!!x`, `a = b = c`, `A<A<…>>` | decided (M3/01b) |
| D31 | Failure policy: any trap anywhere in a `do` tree (fuel, guest-time budget, memory/instance limits, panic, a trapped WASI stub, a host fault) **aborts the whole invocation**, after every frame entered has been exited, so the caller's `Context` is unchanged. A callee's `Err` from `run` is not a trap: the caller's `do` gets `callee-failed` and may recover. Recoverable host-side checks (not found, invalid JSON, size limits, unsupported primitive, LLM/budget refusal) are returned to the guest as `host-error`. M3/02 (`arc_host::Executor`): traps are told apart by downcasting typed errors (`wasmtime::Trap`, and the host's own limit, guest-timeout, WASI-stub and host-fault types), never by message text; the WASI stubs are bound by the executor itself (functions that fail with a typed error, resources as `ResourceType::host::<()>`) rather than `define_unknown_imports_as_traps`, whose stub error is untyped text; a component that fails to link (a wrong host-function type, a core module under an allowed WASI name) is `ExecError::Instantiate` | proposed (M3) |
| D32 | Budget ledger details (spec M2/03, filling what D18 leaves open). **Months:** a reservation belongs to the UTC calendar month of its `reserve` timestamp (`jiff`); a call that crosses a month boundary is charged to the month it was reserved in (accepted). The monthly cap also counts reservations dated in a *later* month. This covers a ledger written by a process whose clock ran ahead, but **not** a process whose own clock runs ahead (it sees earlier months as past and ignores them). The per-run cap counts all of this run id's reservations regardless of month. Without `ARC_RUN_ID` the run id is generated once per process (UTC timestamp + pid), so every guard in a process shares one run cap. **Writes:** refusals (cap, unknown model, corrupt/unsafe ledger, lock timeout) write nothing; refusal counts in `RunReport` are in-process only. Reservation ids are `r<N>`, assigned under the lock. A failed append is truncated back to its old length under the lock; if even that fails, the torn line fails closed. The directory is fsynced when the file is created, and a one-line notice goes to stderr. Any invalid line, including a torn last line without its newline, fails every reserve and report until repaired by hand. Response strings (served model, `by_model` keys, flag values) longer than 128 bytes or outside `[A-Za-z0-9._:@-]` are written as `"<invalid>"` (still priced at the dearest rates and flagged; an invalid top-level served model is flagged even when `iterations` priced the call). **File safety (Unix):** the directory is created 0700, then opened `O_DIRECTORY|O_NOFOLLOW` and fstat-ed: it must be owned by the effective user and not group- or world-writable. The file is opened with `openat` relative to that directory fd, `O_NOFOLLOW|O_NONBLOCK` (a planted FIFO cannot hang a read), mode 0600, and fstat-ed: a regular file, owned by the effective user, not group- or world-writable, with exactly one link. A symlink, directory, FIFO or hard-linked file is `UnsafeLedger`. These checks apply to reads too. The ledger must be on a **local disk**: `flock` is not reliable on NFS. **Locking:** the guard is synchronous; it waits for the lock with `try_lock` polling up to `ARC_LEDGER_LOCK_TIMEOUT_SECS` (default 30) and then fails with `LockTimeout`; async callers use `spawn_blocking`. **Settling:** `settle_failed` releases at 0 only for `Api` and `Network { sent: false }`. A settled cost with unknown models or non-standard modifiers is recorded, then returned as `Flagged`. The guard has no latch: the *client* (slice 04) stops the run on `Flagged` / `EstimateExceeded`. `reserve` and all settle methods are crate-private; `from_env` is the only public constructor | proposed |
| D33 | Embeddings: **EmbeddingGemma v1** (`google/embeddinggemma-300m`, the paper's model, pinned revision) in-process on CPU with **`candle`** (pure Rust, safetensors via the safe `from_buffered_safetensors`/`from_slice_safetensors`, never the `unsafe` mmap loader). Replaces D3's ONNX backend; tokenizer stays `kitoken`. See "D33 notes" | decided (user, 2026-11-20) |
| D34 | LLM client (M2/04) policies the API docs leave to us. **Sent or not:** `sent: false` only when reqwest reports `is_connect()` (DNS, TCP connect incl. a 10 s connect timeout, TLS handshake) or `is_builder()`; every other timeout, a body read error (truncated body), a body over 32 MiB, and a non-2xx whose body is not the API error shape (e.g. a gateway 502/504: `Network { message: "HTTP <status> with non-JSON body", sent: true }`) are `sent: true`: may be billed, not retried, reservation stays open. A 3xx is never followed and is also `sent: true` (`HTTP <status> redirect (not followed)`): a gateway may forward and bill the call before answering 303. The rule "API-shaped error means not billed" holds for the real API, not for arbitrary gateways. **Retries** (`backon`, sleep injectable): 429 with `retry-after`, 500, 529 and `sent: false`, at most `max_retries` (default 2) on one reservation; exponential from 1 s with jitter, at least `retry-after`, capped at 60 s; a `retry-after` above 60 s or a 429 without one (spend limit) is not retried; only the final outcome is settled. **Refusals** are `LlmError::Refused` after settling (D17, manager). **Stop latch:** guard errors `Flagged`, `EstimateExceeded`, `Ledger`, `LockTimeout`, `UnsafeLedger`, `Io` (at reserve, settle or release; also inside `Undecodable`), a failed guard task, and (record mode) any fixture that could not be written (seen before a call, or reported by `finish`) latch a stop. The latch is **process-wide per run id** (a static map; D32 gives one run id per process), so rebuilding `LlmClient` cannot clear it; it is not stored in the ledger, so a new process (new run id) starts clean. A caller that passes a different `ARC_RUN_ID` in the same process deliberately gets a fresh latch and run cap; the monthly cap still bounds it. It is checked before reserving and before every attempt (retries included). Only unbilled outcomes (`Api`, `sent: false`) are retried, so a stop seen before a retry follows only unbilled attempts and releases; the final outcome alone decides release vs open through `settle_failed`. After the latch is observed no new attempt starts; a call already past the check may send, but it holds a reservation and settles normally. Then every call fails with `RunStopped` without reserving or sending. **Key and URL:** the base URL must be `https://`, or `http://` to a loopback IP or `localhost` (pinned to 127.0.0.1); no credentials; setup errors, `Debug` and network errors show only scheme and host (never the path). No proxy is used. The key header is validated once and marked sensitive | proposed |
| D35 | Cargo isolation of `build_function` (M3/01b, manager's hard criterion). Cargo reads config from its **working directory** upwards and from `$CARGO_HOME`. (1) Cargo runs from `/` (slice 01), so no ancestor `.cargo/config*` of the build or work directory is read, and `build_function` refuses to build (`AmbientCargoConfig`) if `/.cargo/config{,.toml}` exists. Cargo also searches upwards from a path dependency for a workspace `Cargo.toml`: for `arc-guest` that search would leave the build directory, so the host writes a workspace stub `guests/Cargo.toml` (members `arc-guest`) into the build directory and no ancestor `Cargo.toml` is read (tested with an unparsable one above the work directory). The template itself has `[workspace]`, so its search ends there. (2) `CARGO_HOME` is **host-owned**: `<work_dir>/cargo-home`, deleted and recreated for every build at a stable path (so incremental builds stay warm). It holds only the template's locked `.crate` files, each checked by the host against the `Cargo.lock` SHA-256 before it is written (**cargo does not re-check a cached `.crate`**: a test shows it compiles a tampered one), their sparse-index cache entries (copied unchecked; cargo compares their checksum with the lockfile, tested), and a host-written index `config.json`. Nothing else is copied from the user's home: no `config*`, `credentials*`, `git/`, `bin/` or extracted `registry/src`. (3) The work directory defaults to `<cache_dir>/.build` (not `/tmp`; this overrides the 01b spec's plain `TempDir`), is created `0700`, must be owned by the effective user and not group/world writable, and is `flock`ed per build; each build's sources go to a fresh `TempDir` inside it. The target directory (default `<work_dir>/target`) gets the same owner/mode check (cargo runs build scripts and proc macros from it) and its own `flock`, held from the cargo run until the `.wasm` has been read, so configs sharing a target cannot swap each other's artifacts (tested). (4) Host paths: `CARGO_ENCODED_RUSTFLAGS=--remap-path-prefix=<work_dir>=/build` (target artifacts only), so panic locations in the module name `/build/…`, not host paths (tested); build logs redact the work and cache directories as `<work>`/`<cache>`. (5) Resource limits: see D29 (CPU, Linux address space, `.wasm` and target-directory size). The `--config`/env overrides of slice 01 stay as defence in depth. Implementation deps: `toml` (parses the embedded template `Cargo.lock`), `rustix` (`geteuid` for the ownership check; process-group kill), `tempfile` (fresh build directories), all already in the workspace. Evidence: `arc-host` `tests::isolation` plants `[env]` (`PATH` force, `LD_PRELOAD`, `DYLD_INSERT_LIBRARIES`, a marker var), `[source]` replacement with lockfile checksums, `paths`, `build.build-dir`/`target-dir`, a `links` override and host linkers (`[target.<triple>]`, `[target.'cfg(…)']`) in a parent `.cargo/config.toml` and in the user's `CARGO_HOME/config.toml`, and `control_*` tests show each one takes effect in plain cargo. **Residual risks:** the inherited `PATH` (host `cc`), `HOME` and `RUSTUP_HOME` (toolchain, rustup settings) are trusted; the index entries' dependency metadata is used for resolution (versions and checksums are pinned by the lockfile); the target directory is trusted once its owner/mode check passes (outputs of earlier builds are reused); macOS has no memory limit (D29); `kill(-pgid)` misses a grandchild that calls `setsid()` (locked crates.io build scripts only) | decided (M3/01b) |

### D5: executing LLM-generated Rust
The paper's caches are Python, loaded and run dynamically. With Rust there are three
realistic options:

1. **WebAssembly components (chosen, user decision 2026-11-20).** Each cache function compiles to
   `wasm32-wasip2` and runs in `wasmtime`. The host exposes the primitives (`load`, `do`,
   `lm`, …) as WIT imports. The function then cannot touch the filesystem, network or
   secrets except through the host, and it can be hot-loaded without restarting.
   Fuel and epoch limits stop runaway loops. Cost: a WIT interface and a wasm build step
   in B's loop. Incremental compiles of one small function take a few seconds.
2. **Native `cdylib` + `libloading`.** Fast, but there is no sandbox and no stable Rust
   ABI. It needs `unsafe`, and a bad function can crash or compromise the host. Not
   recommended for LLM-written code.
3. **One generated crate compiled into the binary.** This is the paper's "compilation"
   mode. It is simple and fastest at runtime, but the network is frozen, every cache
   change needs a rebuild, and nothing is sandboxed. It fits a *final* compiled cache,
   not the build loop.

In every option, `do` stays a host call that resolves the callee by description
(`ctx.call("compute the area of a triangle", payload)`). That keeps the paper's
reuse-by-meaning property.

### D33 notes
- **Why (embedding evaluation, 2026-11-20):** v1 beats EmbeddingGemma 2 on English
  (MTEB eng v2 mean 69.67 vs 68.46; STS 83.61 vs 82.75; retrieval 55.69 vs 51.33), is the
  paper's model (§3.4), and is a small fork of candle's `gemma3.rs` (~300–400 lines:
  bidirectional padding mask with HF's symmetric window `sliding_window // 2 + 1`, no
  `lm_head`, masked mean pooling, Dense 768→3072→768 without bias, L2 normalise). candle has
  no EmbeddingGemma 2 module (per-layer embeddings etc.), so v2 would be a ~600–900-line port.
  v2 stays a possible later swap behind `Embedder`. Runner-up: Qwen3-Embedding-0.6B.
- candle 0.11.1 (`candle-core`/`-nn`/`-transformers`, `default-features = false`, CPU only)
  pulls in `paste` (RUSTSEC-2024-0436, unmaintained, compile-time proc-macro) through `gemm`
  and `tokenizers`; no feature avoids it. The backend slice adds one reviewed `ignore` for it
  in `deny.toml`, sets `unmaintained = "all"` explicitly (cargo-deny 0.22.0 changed the default
  to workspace scope) and pins the cargo-deny version in CI so local and CI agree.
- The ONNX-specific rules in "D3 notes" (external-data gate, `ort` dylib checks) stop applying
  once the `onnx` backend is removed. The rest carries over: pinned SHA-256 of every model
  file, read once and loaded from the same bytes, no downloads from the library, weights only
  in `models/`, `kitoken` with the D21 special-token rule, symmetric sentence-similarity prompt
  (v1 uses the same prompt scheme), 768-d default with Matryoshka 512/256/128, no float16.
- Weights: official `google/embeddinggemma-300m` safetensors (~1.2 GB f32 plus the two Dense
  layers), gated on Hugging Face under the Gemma Terms of Use. The user accepts the terms and
  puts a read token in `.env`; `scripts/fetch-model.sh` reads it from the environment and never
  logs it. Download only with the user's OK.
- Verification before trusting it (needs weights, `#[ignore]` tests): a committed reference
  fixture (~200 texts from pinned sentence-transformers, f32 CPU) with token ids, final vectors
  and a few per-layer hidden states; tokenizer id parity (except the D21 difference); per-layer
  max abs diff ≤ 1e-4; final cosine ≥ 0.9999; batched vs single and padded vs unpadded agree;
  Matryoshka truncation matches; 100% top-1 neighbour agreement.

### D3 notes
- **Hard gate (manager, 2026-11-20):** before any model digest is pinned or any `.onnx` is
  loaded, `GemmaEmbedder` must validate every `external_data.location` in the graph. Each must
  resolve inside the model directory: no absolute paths, no `..`, no symlinks out. Otherwise a
  malicious export could make ONNX Runtime read arbitrary files (e.g. `.env`) into tensors. The
  only export found today is the unverified community repo `onnx-community/embeddinggemma-2-ONNX`.
  The user decides between that export and exporting from the official safetensors (M5). Until
  this gate lands, no `.onnx` is downloaded.
- `ort` (2.0.0-rc.15, the only 2.x line) is built with `load-dynamic`: nothing is
  downloaded or linked at build time. The ONNX Runtime shared library (>= 1.22) is loaded
  at run time, once per process, from an **absolute** path in `GemmaConfig::ort_dylib` or
  `ORT_DYLIB_PATH` (no bare-name search of the loader path). Before loading, the path is
  canonicalised and refused if it is group- or world-writable or not owned by the current
  user or root, or if any ancestor directory is not owned by them or is group- or
  world-writable without the sticky bit (the OpenSSH `safe_path` rule; Unix mode bits
  only, **macOS ACLs are not checked**). It is also checked against
  `GemmaConfig::ort_dylib_sha256` when that is set. The first library `init_from` loads
  wins for the process; its path and digest are recorded as soon as it is loaded, even if
  building the environment then fails. A later config that names a library (field or
  `ORT_DYLIB_PATH`) must resolve to that same file, and a pinned digest must match it;
  otherwise it is an error. A small window remains between the checks and `dlopen`; the
  permission checks are what close it to other users.
- Model files are read into memory once, hashed, and loaded from those same bytes
  (`commit_from_memory`, external weights via `with_external_initializer_file_in_memory`),
  so there is no window between verifying and loading. Every regular file in the model
  directory must be pinned (`*.part` downloads are ignored). Each file is opened once,
  checked to be a regular file within `max_file_bytes` (default 8 GiB) through that
  handle, and read from it. The weights stay in memory.
- `tokenizer.json` is read with `kitoken` (pure Rust, no network), not Hugging Face
  `tokenizers`: 0.23 pulls in `paste` (RUSTSEC-2024-0436) and the 1.0 RC pulls in `fxhash`
  (RUSTSEC-2025-0057), both unmaintained. `kitoken` does not insert the post-processor's
  special tokens (and for a pair template only exposes sub-sequence positions), so
  `arc-embed` reads the `single` template and the pad token from the JSON itself; an
  unsupported post-processor is an error. Special-token strings in user text (e.g. a
  literal `<eos>`) are encoded as plain text, unlike Hugging Face `tokenizers`, which
  turns them into control tokens (decided, see D21); otherwise ids match the reference on
  the official `tokenizer.json` (19/21 cases in PR #14, the 2 differences being exactly
  this).
- Weights are fetched explicitly by `scripts/fetch-model.sh` into `models/` (gitignored),
  never by the library. Never commit them.
- D21 sources: EmbeddingGemma 2 model card (<https://ai.google.dev/gemma/docs/embeddinggemma/model_card_2>):
  task prompts per task (query `task: <task> | query: `, document `title: <title or none> | text: `;
  symmetric tasks such as `sentence similarity` use the query form on both sides), mean
  pooling plus a projection to 768, Matryoshka 768/512/256/128, L2-normalise after
  truncating, 8192-token context, and **no float16** (NaN or silently degraded output):
  use an fp32 (or bf16/int8) export. ARC's IS1/`load` compare descriptions with
  descriptions, so the default is the symmetric sentence-similarity prompt on both
  sides; calibrate against D8/D12 before switching to the asymmetric search prompts.
- EmbeddingGemma 2 supports Matryoshka truncation (768/512/256/128) and up to 8K tokens.
  Start at 768 to match the paper.
- CI and unit tests use a deterministic fake embedder. Real-model tests are `#[ignore]`.

## Testing
- **Unit tests** use fakes for `Embedder` and the LLM client traits.
- **Record/replay**: the LLM client can record real request/response pairs to fixture
  files and replay them, so tests run deterministically and for free. Fixtures must be
  scrubbed of keys (gitleaks also checks for this).
- **E2E tests** live in test binaries named `e2e*` and run in `gate full` on replayed
  fixtures.
- **Live tests** are the same e2e tests marked `#[ignore = "live: …"]`, run only by
  `scripts/gate live` (needs `ARC_LIVE=1` and `ANTHROPIC_API_KEY` in `.env`). They never run
  in CI. Re-recording fixtures is a live run.
- **Benchmark**: MVP = one seed question + 2–3 variants + 1 unrelated question (see
  `PLAN.md`). Grow from there.

## Budget guard (M2)
Demo API spend is capped at $200/month. All paid calls go through one guard in `arc-llm`:
- Estimates a call's maximum cost (input tokens + `max_tokens` × output price) and refuses it
  if `spent + estimate` would exceed the per-run cap (`ARC_BUDGET_USD`) or the monthly cap
  (`ARC_MONTHLY_BUDGET_USD`, default 200).
- Records actual usage from the API response to one per-user ledger shared by every
  worktree (default `~/Library/Application Support/reasoning-cache/ledger.jsonl` on macOS,
  `${XDG_STATE_HOME:-~/.local/state}/reasoning-cache/ledger.jsonl` on Linux; not
  configurable; D18, D32) and reports cost per role per run (the
  paper's Build× and Savings×). The monthly cap may not be raised above 200 without a code change.
- The price table lives in config, not code. It must support tiered prices (Haiku 5.5 is $0.10/$0.50
  per MTok up to 100K-token prompts, $0.50/$2.50 beyond) and cache-write/cache-read rates.
- Thinking tokens are billed as output and count against `max_tokens`, so the max-cost estimate
  above already covers them. A `refusal` stop reason (or a server-side fallback to another
  model) must still be recorded at the price of the model that actually served it.
- Use prompt caching for B's repeated context.
  Use the Batch API (50% off) for evaluation runs.
