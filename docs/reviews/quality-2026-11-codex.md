# Codex quality review (raw), 2026-11-23

Model `gpt-6.2-astra`, effort high, read-only sandbox, commit `c071ad46dd9d2955b68dc464c8d73c2ea411477f`.
Seven passes: cross-cutting, arc-core, arc-llm, arc-embed, arc-host (+wit, guests), arc-build, arc-cli (+scripts).
Findings are candidates; dispositions are in `quality-2026-11-triage.md`. Each report was gitleaks-scanned.

---

## Pass: cross

The six main crates have a clear dependency direction. `arc-core` uses `arc-embed` for vector search, `arc-host` owns execution, and `arc-build` composes the host and model client.
The largest simplifications are at those boundaries. Two crates maintain the same Rust parsing limits, and a memory layer keeps two collections synchronized even though its index can own each entry.
The clearest test savings are in the CLI suite, where four tests each run a complete setup build to manufacture the same replay fixtures.
I reviewed commit `c071ad46` from the checkout only. The impact and line estimates below come from static inspection.

### Findings

#### 1. Give the source gate and narration checker one implementation of token-nesting limits

**Reuse · High.** Both checkers start a scoped thread with a 128 MiB stack, tokenize the source, and walk nested token groups before calling `syn`. The duplicated part is unusually subtle. Both track whether `=>` ends a run and whether `<` or `|` prevents a comma from ending one. D38 explicitly couples the narration rule to D30. A change to which Rust expressions the parser can safely accept currently needs two implementations and two sets of boundary cases.

Extract the bounded token walk and parser-thread setup into a small source-parsing module in `arc-host`, which `arc-build` already depends on. Let each caller supply its byte and depth limits, run its own analysis on the parser thread, and translate failures into its existing diagnostics. Keep the D39 behavior that reports both gate and narration problems for one candidate. **Roughly 100–150 lines touched, removing 45–65 duplicated lines.**

Locations: `crates/arc-host/src/source_gate.rs:37`, `:293`, `:737` · `crates/arc-build/src/narration.rs:35`, `:63`, `:138` · `crates/arc-build/src/implement.rs:783` · `docs/ARCHITECTURE.md:73`.

#### 2. Let the vector index own each memory-layer entry

**Simplicity · Medium.** `Layer` stores a `FlatIndex<()>` beside a `Vec<Entry>`. Insertion updates both, lookup uses the hit position to index the second collection, and `retain` allocates a mask and walks both collections in lockstep. Lookup even has an internal error for the two getting out of sync. The adjacent `DescriptionRegistry` already demonstrates the simpler representation by storing `(description, item)` directly in `FlatIndex`.

Use `FlatIndex<Entry>` for `Layer`. Add narrow mutable-key and consuming-key iterators to `FlatIndex` for in-place overwrite and `into_outputs`. Lookup can then borrow `hit.key`, and retention can use the existing order-preserving `remove_where`. This preserves insertion-order ties and avoids re-embedding on overwrite or removal. **Roughly 60–80 lines touched**, eliminating the second collection, retention mask, and synchronization error path.

Locations: `crates/arc-core/src/layer.rs:37`, `:151`, `:199`, `:240` · `crates/arc-core/src/registry.rs:94` · `crates/arc-embed/src/index.rs:30`, `:104`, `:182`.

#### 3. Reuse a fixed replay fixture for the CLI’s one-function build

**Tests · Medium.** `write_fixtures` runs `build_cache` against a fake, pairs the captured requests with scripted responses, groups them by replay key, and writes version-2 fixtures. Four tests repeat that setup, including two whose assertions concern signal handling. Each pays for a real guest build before launching the binary under test. The setup also duplicates response grouping owned by `arc-llm` and a one-function script already present in the CLI unit tests. Because the fixture keys are generated from the current requests, a request-format change silently regenerates both sides of the replay test.

Check in one synthetic fixture set produced from the existing free script and point the four binary tests at it. Keep the script for in-process tests that vary primitive replies. A deliberate prompt change would then produce a replay miss until the fixture is refreshed. **Removes four setup builds per execution of these tests and roughly 90–110 lines of integration-test scaffolding**, in exchange for the fixture data.

Locations: `crates/arc-cli/tests/e2e_build_cli.rs:207`, `:241`, `:279`, `:318`, `:368`, `:1066`, `:1101` · `crates/arc-cli/src/build/tests.rs:53` · `crates/arc-llm/src/replay.rs:485`.

#### 4. Put component naming beside the host code that writes components

**Design · Medium.** The host defines the on-disk name as `sha256(source).wasm`. Candidate cleanup reconstructs that name before calling the host, the store reconstructs it again when saving and loading, and the directory sweep separately recognizes the filename grammar. These are four consumers of one persistence contract. The distinction matters because the filename hashes the **source**, while the manifest’s `ComponentDigest` hashes the **compiled bytes**.

Expose `component_name(source)` and `is_component_name(name)` from the host’s function-build module. Use them in the writer, cleanup, store, and sweep. Put byte hashing and strict lowercase parsing on `ComponentDigest`, which already owns lowercase display. Keep an independent known-answer test for each hash so a source/byte mix-up remains detectable. **Roughly 35–55 lines touched.**

Locations: `crates/arc-host/src/function_build.rs:467`, `:521` · `crates/arc-host/src/module.rs:49` · `crates/arc-build/src/implement.rs:769` · `crates/arc-build/src/store.rs:417`, `:724`, `:729` · `crates/arc-build/src/driver.rs:373`.

#### 5. Count a model request’s serialized bytes once per build reservation

**Reuse · Medium.** `BuildBudget::reserve` serializes the entire request into a `Vec<u8>` and keeps only its length. It then calls `PriceTable::max_cost`, which serializes the same request into an allocation-free byte counter. Reply accounting also allocates a vector solely to measure serialized content. This work occurs on every metered B, J, and T request, including retries.

Have `arc-llm` make the measured request length available alongside its price estimate, and reuse its counting writer for reply content. Preserve the build budget’s existing error precedence when both a pipeline cap and pricing would reject a call. **Roughly 25–45 lines touched**, removing one full serialization per build reservation and the temporary request and reply byte buffers.

Locations: `crates/arc-build/src/cost.rs:295`, `:315`, `:352` · `crates/arc-llm/src/pricing.rs:510`, `:595`.

#### 6. Share the capped read that runs after a file has been opened

**Reuse · Medium.** The host already has a tested operation that rejects an oversized declared length, reads at most `max + 1` bytes, and rejects growth past the cap. The signed store, replay loader, model loader, and CLI input reader each spell out a variation. Their meaningful differences are how they open the file, which metadata they require, how they decode the result, and which error reaches the caller.

Move the byte-reading operation into a small host-side workspace library with no external dependencies. Accept a `Read`, a cap, and an optional declared length. Keep path opening, ownership and symlink rules, UTF-8 handling, and domain errors at the call sites. A single boundary test can then cover an exact fit, a declared oversize, and growth during reading. **Roughly 70–100 lines touched across five crates, removing about 30–45 lines of repeated read logic.**

Locations: `crates/arc-host/src/function_build.rs:554` · `crates/arc-build/src/store.rs:798` · `crates/arc-llm/src/replay.rs:271` · `crates/arc-embed/src/gemma/load.rs:92` · `crates/arc-cli/src/input.rs:56`.

#### 7. Update the workspace map to reflect the implemented crate boundaries

**Docs-drift · Low.** The `CLAUDE.md` layout omits `arc-build`, assigns primitives to `arc-core`, and describes ONNX as the current embedding backend. The architecture map assigns primitive imports to `arc-host` and construction to `arc-build`. The ONNX constructor explicitly returns `BackendDisabled`, and the CLI constructs a `FakeEmbedder`. The `arc-core` crate introduction also still lists runtime primitives under its planned contents.

Update the layout and crate introduction to identify `arc-core` as the owner of context and registry data, `arc-host` as the owner of primitive execution, and `arc-build` as the owner of construction and persistence. Describe the current embedding path as fake-backed pending D33. **About 6–10 documentation lines touched.**

Locations: `CLAUDE.md:64` · `docs/ARCHITECTURE.md:21`, `:25`, `:82` · `crates/arc-core/src/lib.rs:8` · `crates/arc-embed/src/gemma/mod.rs:352` · `crates/arc-cli/src/build.rs:153`.

### Things done well

- **The Wasm boundary is visible in the dependency graph.** `arc-core` stays lightweight, and the host and guest SDK generate their bindings from the same WIT contract. `crates/arc-core/Cargo.toml:11` · `crates/arc-host/src/lib.rs:84` · `guests/arc-guest/src/lib.rs:15`.
- **Similarity thresholds already have one owner.** Layer lookup and registry resolution call the same tolerance rule, so a rounding-policy change has one implementation. `crates/arc-core/src/score.rs:1` · `crates/arc-core/src/layer.rs:196` · `crates/arc-core/src/registry.rs:190`.
- **The LLM abstraction earns its place.** The sealed transport supports scripted fakes and ordered replay, while the paid constructor requires a budget guard. Those are distinct execution paths with one client-facing API. `crates/arc-llm/src/transport.rs:33` · `crates/arc-llm/src/client.rs:460`, `:470`, `:502`.
---

## Pass: core

`arc-core` has a clear boundary at `c071ad46`. It owns layered memory and description lookup, while `arc-host` owns execution and `arc-build` owns registration of validated functions.
The highest-value change is to store a layer’s values alongside their embeddings. The registry already demonstrates that design, and it would eliminate an invariant from every layer mutation.
The remaining findings concern a forwarding wrapper, two avoidable deep copies, duplicated test fixtures, and stale public documentation. This was a static review of the checkout.

### Findings

#### 1. Store each layer entry with its embedding · simplicity · high

`Layer` stores a `FlatIndex<()>` beside a `Vec<Entry>`. Both insertion paths must append to both collections. A successful lookup then uses the hit’s position to find the actual value and can return an internal “out of sync” error. Filtering is the clearest cost: `retain` allocates a mask and walks it twice to keep the collections aligned. `DescriptionRegistry<T>` already keeps the description and item directly in the index row. (`crates/arc-core/src/layer.rs:40`, `:116`, `:159`, `:199`, `:240`; `crates/arc-core/src/registry.rs:99`)

Use `FlatIndex<Entry>`, read the entry through `hit.key`, and filter with the existing `remove_where`. Add narrow mutable-key and consuming-key iterators to `FlatIndex` for overwriting a value in place and moving values into `Outputs`. This preserves insertion order and avoids re-embedding on overwrite or retain. Roughly **50–70 production lines touched**, removing the mask, positional lookup, and split insertion paths. (`crates/arc-embed/src/index.rs:91`, `:104`, `:182`; `crates/arc-core/src/layer.rs:254`)

#### 2. Collapse the host’s forwarding registry · reuse · medium

`FunctionRegistry` selects `HostConfig::do_min_score` at construction. Its other seven methods forward their arguments directly to `DescriptionRegistry<Arc<CacheModule>>`. Adding top-k search for the builder already required repeating the signature and its threshold and tie-order documentation in the host. The executor independently checks that the configured threshold matches. (`crates/arc-host/src/registry.rs:22`, `:31`, `:41`, `:68`, `:77`; `crates/arc-core/src/registry.rs:206`; `crates/arc-host/src/exec.rs:435`)

Keep `FunctionRegistry` as a host-owned type alias and provide a `HostConfig::function_registry(embedder)` factory. The factory retains the named configuration choice, and `CacheModule` stays in the host. This removes roughly **65–75 lines** of wrapper code and documentation, with mechanical updates to constructor calls.

#### 3. Move an owned `do` payload into its layer · rust · medium

Nested `do` parses the guest’s JSON into an owned `Outputs` and puts it in `Callee`. Frame entry borrows that map, so `Layer::from_map` clones every key and every JSON value. After entry, dispatch uses the module to run the callee and has no further use for the original map. This is a recursive copy for arrays and objects on every such call. (`crates/arc-host/src/dispatch.rs:84`, `:124`, `:169`, `:178`; `crates/arc-core/src/context.rs:263`; `crates/arc-core/src/layer.rs:102`, `:116`)

Add a consuming frame-entry path for dispatch and move the map entries into the layer after embedding each bounded batch. Share the batch-building logic with borrowed entry, which is still useful to callers retaining their inputs. Keep the layer local until every batch succeeds. Roughly **35–55 lines touched** across core and host.

#### 4. Share immutable embedding storage across registry snapshots · rust · medium

Both function and entry-point registration clone the current registry before publishing the next snapshot. That provides the intended failure and cancellation behavior. The copy goes deeper than snapshot isolation requires, though: `DescriptionRegistry` derives `Clone` over `FlatIndex`, and each `Embedding` owns a `Vec<f32>`. Adding one description therefore copies every existing vector’s coordinates, even though the embedding API only exposes shared access after construction. (`crates/arc-build/src/library.rs:152`; `crates/arc-build/src/root.rs:513`; `crates/arc-core/src/registry.rs:91`; `crates/arc-embed/src/index.rs:29`; `crates/arc-embed/src/embedder.rs:73`, `:108`)

Back `Embedding` with `Arc<[f32]>`. Registry rows can still be copied and extended independently, while old and new snapshots share the coordinate buffers. Roughly **5–15 lines touched** in `arc-embed` and the registry’s `Clone` documentation.

#### 5. Consolidate the core tests’ embedder fixtures · tests · medium

The context, layer, and registry tests each implement a `FakeEmbedder` wrapper with an atomic call counter. Two add failure controls, and the registry also defines an always-failing embedder even though its existing `Counting::failing_after(0)` provides that behavior. Context and layer also have identical `outputs` helpers. (`crates/arc-core/src/context.rs:364`, `:424`; `crates/arc-core/src/layer.rs:275`, `:308`; `crates/arc-core/src/registry.rs:281`, `:293`, `:327`, `:495`)

Put the counting fake and `outputs` in a crate-private `#[cfg(test)]` support module. A resettable “successful calls remaining” control covers the switchable and fail-after cases. Keep the malformed-batch fixture local to the tests that exercise batching. Roughly **60–90 net test lines removed**.

#### 6. Update public docs to match primitive ownership and batching · docs-drift · low

The crate overview and package description still list runtime primitives as planned core contents. D25 places their implementation in `arc-host`. Separately, `Context::enter` promises to embed payload keys “in one batch”, while `Layer::from_map` now makes bounded calls of at most 64 keys under D51. The latter is an observable difference for anyone implementing an embedder. (`crates/arc-core/src/lib.rs:3`; `crates/arc-core/Cargo.toml:3`; `docs/ARCHITECTURE.md:21`, `:60`, `:84`; `crates/arc-core/src/context.rs:258`; `crates/arc-core/src/layer.rs:17`, `:106`)

Describe the current core/host split in the crate overview and manifest. Have `Context::enter` link to `Layer::from_map` for batching behavior so the guarantee has one home. Roughly **8–12 documentation lines touched**.

### Things done well

- `Context::load` delegates to `load_ref`. Owned and borrowed callers get the same top-down search, and the host can check its return budget before copying a value. (`crates/arc-core/src/context.rs:204`, `:223`; `crates/arc-host/src/imports.rs:955`)
- `Frame` is move-only and carries context and generation identity. That supports nested host calls and lets the owning context recover a frame passed to the wrong context. (`crates/arc-core/src/context.rs:76`, `:295`; `crates/arc-core/src/error.rs:26`)
- Layer and registry lookup share one threshold comparison. Its boundary test covers both the exact tolerance and the next representable miss. (`crates/arc-core/src/layer.rs:196`; `crates/arc-core/src/registry.rs:190`; `crates/arc-core/src/score.rs:57`)
---

## Pass: llm

`arc-llm`’s most useful simplification is in paid-call failure handling. The recorder already knows when to stop a run, and the retry loop already knows whether an attempt was sent. Both facts get reconstructed later.
The clearest split in the 969-line `replay.rs` is the bounded JSON scanner, which also serves live clients with recording disabled.
The client and budget tests have valuable coverage. Shared ledger setup and a table of malformed HTTP responses would make that coverage easier to maintain.
I reviewed commit `c071ad46` from the checkout only. This was a static review. Paths below are relative to `crates/arc-llm/src/` unless qualified.

### Findings

1. **Let the recorder latch a failure once** — `simplicity` · **medium**

   Live construction gives the recorder the run’s latch. On a write failure, the recorder sets that latch *before* pushing the error onto its queue. Even so, `Stop::reason` locks the queue before every call and every retry, clones its first error, and tries to set the same `OnceLock` again. `finish` tries a third time. This also makes every in-flight retry carry a handle to the concrete HTTP recorder.

   Store `Arc<Latch>` directly on the client and read it at the existing pre-reserve and pre-attempt checks. Keep the recorder handle in `Mode::Paid` so `finish` can drain the full error list. This removes roughly **30–40 lines** and a mutex acquisition per check in record mode. The existing drop test exercises the important guarantee that another client sees the stop after the recorder is gone.
   `client.rs:234`, `client.rs:432`, `client.rs:525`, `client.rs:671`, `client.rs:736`, `client.rs:829`, `replay.rs:477`, `replay.rs:954`, `client/tests.rs:1737`

2. **Settle a failed attempt from the outcome the retry loop already has** — `simplicity` · **medium**

   The paid path converts `Attempt` into an error-only `Result`, matches that result a second time, and clones the transport error to pass it to the budget guard. For a stopped attempt it manufactures `Network { sent: false }` solely to trigger release. The guard only inspects the error variant and `sent` flag. A failure that must stay open still schedules a blocking task whose entire job is `Ok(())`.

   Give `TransportError` a crate-private `is_definitely_unbilled()` predicate and `Reservation` a consuming `release()` operation. Match `Attempt` once. Release on `Stopped` or a definitely unbilled failure, otherwise let the reservation remain open, then return the original error. Keep the release inside `guard_work` so a ledger failure still latches and takes precedence. Roughly **35–50 lines touched**, removing the fabricated error, the clone, and the no-op task.
   `client.rs:694`, `client.rs:708`, `budget.rs:565`, `budget.rs:651`, `client/tests.rs:1312`

3. **Give top-level and per-attempt usage one set of token counters** — `reuse` · **medium**

   `Usage` and `UsageIteration` declare the same five token fields with the same Serde rules and repeat three cache accessors. Pricing then has two field-for-field constructors, `Tokens::of_usage` and `Tokens::of_iteration`. Even the pricing test that turns an iteration into standalone usage copies all five fields. A new billable counter has to survive each of those translations.

   Extract a `TokenUsage` value and flatten it into both wire structs. Put the cache accessors there and have pricing consume that value through one path. Keep `iterations`, the serving model, and each level’s `extra` map on their current owners. This preserves the JSON shape and absent-versus-zero semantics. It changes Rust field access for callers, with roughly **60–90 lines touched** and **30–45 duplicate lines removed**.
   `wire.rs:552`, `wire.rs:574`, `wire.rs:602`, `wire.rs:626`, `pricing.rs:235`, `pricing.rs:409`, `pricing/tests.rs:331`

4. **Move bounded JSON scanning out of the replay transport** — `design` · **medium**

   `replay.rs` owns fixture versioning, session ordering and persistence, plus a JSON visitor, escape decoder, work counter, and field-name table. The dependency that identifies the boundary is `Redactor::transport`: an ordinary live client calls into `replay` to decide whether it can retain an undecodable response body. The recorder and redactor also express the rule for partially parsed bodies separately.

   Move the visitor, escape decoder, limits, and scan-completeness decision into a private scanner module used by both callers. Keep forbidden fixture markers and `RecordError` mapping with the recorder. Put tests of scanner internals beside the scanner and retain end-to-end recorder tests for write refusal and latching. This moves roughly **300 production lines** and gives the D50 scan rules one owner.
   `client.rs:288`, `replay.rs:40`, `replay.rs:594`, `replay.rs:658`, `replay.rs:673`, `replay.rs:719`, `replay.rs:825`, `replay/tests.rs:847`

5. **Use the recorder to generate the CLI’s replay fixtures** — `reuse` · **medium**

   The CLI end-to-end test has a second fixture writer. It pairs captured requests with scripted replies, groups by request hash, hardcodes `v: 2`, appends responses in order, and constructs `<key>.json` paths. Those are precisely the decisions `RecordingTransport` owns. A fixture-format change consequently requires edits in an unrelated crate’s build test.

   Feed the captured requests and scripted replies through `RecordingTransport<FakeTransport>` with a test sentinel, check `take_record_errors()`, and use `request_key` for the first key. The test remains offline and exercises the writer that produces real replay fixtures. This should remove roughly **15–25 net lines** and the CLI test’s knowledge of the fixture schema.
   `replay.rs:485`, `replay.rs:549`, `replay.rs:945`, `crates/arc-cli/tests/e2e_build_cli.rs:241`, `crates/arc-cli/tests/e2e_build_cli.rs:273`

6. **Share ledger fixtures and table-drive the gateway response cases** — `tests` · **medium**

   The client and budget suites have effectively identical `lines` and `kinds` readers, plus parallel fixed clocks and guard constructors. Within the client suite, the HTML gateway error, wrong JSON discriminator, array-shaped error, and invalid UTF-8 cases each create a server and ledger, make the same target call, and check that the reservation stays open. The input that distinguishes each regression occupies only a few lines.

   Move the JSONL readers and fixed-clock construction into the existing `test_util`. Keep the client’s path-qualified run IDs and the budget tests’ deliberately absent ledger directory explicit. Use a named `(status, body)` table for the gateway cases with common assertions for one send, zero sleeps, and a reserve-only ledger. Together these changes should remove roughly **70–100 test lines** while preserving each case.
   `lib.rs:117`, `budget/tests.rs:16`, `budget/tests.rs:69`, `client/tests.rs:26`, `client/tests.rs:104`, `client/tests.rs:900`, `client/tests.rs:1862`, `client/tests.rs:1911`, `client/tests.rs:1937`

7. **A malformed UTF-8 success body can become a successful reply** — `bug` · **low**

   The HTTP success path uses `String::from_utf8_lossy(&bytes).into_owned()`. An invalid byte inside an otherwise valid JSON text string becomes `�`, so decoding can succeed and the recorder can persist altered text under its “stored verbatim” contract. The conversion also copies every valid success body even though `post` owns the byte vector.

   Use `String::from_utf8(bytes)` and treat invalid UTF-8 as a post-send body failure, leaving the reservation open under the existing policy. Add a case with the invalid byte *inside* a JSON string so it distinguishes rejection from lossy decoding. Roughly **5 production lines and 15–20 test lines**.
   `http.rs:204`, `transport.rs:20`, `wire.rs:314`, `replay.rs:370`

### Things done well

- `Mode::Paid` carries its guard, and the HTTP transport is private. Paid-client construction makes the budget dependency explicit. `client.rs:346`, `client.rs:383`
- A reservation is move-only and stays charged when dropped. Latching inside the blocking task preserves the stop even if the caller cancels its future. `budget.rs:565`, `client.rs:751`
- Pricing reads decimal rates from their TOML source spans and rounds once per attempt. That gives cost estimates and settlements a precise arithmetic contract. `pricing.rs:321`, `pricing.rs:475`, `pricing.rs:640`
- Replay checks the stored request, shares response order across clones, and reports exhaustion. The committed-fixture test also checks that every file was exercised. `replay.rs:328`, `replay.rs:343`, `crates/arc-llm/tests/e2e_replay.rs:116`
---

## Pass: embed

`arc-embed` has a small, coherent core. The synchronous `Embedder` trait earns its place through the fake, and `Embedding` owns the normalization invariant that makes the flat index simple.
The largest simplification is at the `FlatIndex` boundary, where one caller maintains a second collection in lockstep with the index.
Within Gemma, the best opportunities are in file verification and batch preparation, both of which D33 intends to carry forward to Candle. D49 explicitly retains the disabled ONNX loader.
I reviewed commit `c071ad46` by source inspection only. I did not run builds or tests.

### Findings

#### 1. Let `FlatIndex` own each layer entry alongside its embedding

**Design · High.** `FlatIndex<K>` already stores `(K, Embedding)` and returns `&K` in a hit. `DescriptionRegistry` uses that capability to store its payload. `Layer` instead uses `FlatIndex<()>` alongside a `Vec<Entry>`. As a result, `load` needs a second lookup and an “out of sync” error, while `retain` allocates a boolean mask and walks it twice to keep the collections aligned. `crates/arc-embed/src/index.rs:30`, `crates/arc-embed/src/index.rs:37`, `crates/arc-core/src/registry.rs:163`, `crates/arc-core/src/layer.rs:38`, `crates/arc-core/src/layer.rs:199`, `crates/arc-core/src/layer.rs:240`

Use `FlatIndex<Entry>` in `Layer`. Add narrow mutable and consuming key iterators to support exact-description overwrites and `into_outputs`. Then `load` can borrow `hit.key`, and `retain` can apply its predicate directly through `remove_where`. That preserves insertion order and avoids re-embedding on overwrite or removal. Roughly **45–65 lines touched** across the two crates, eliminating the alignment invariant and its error path.

#### 2. Test successful file verification directly

**Tests · Medium.** The checksum test proves that valid pins and a `.part` file are accepted by supplying an invalid tokenizer and asserting that the *next* stage fails with “tokenizer.json is not JSON.” Its `load_err` helper can only express failure. Yet `read_model_dir` already returns the verified model, tokenizer, and external bytes, giving the test a direct success condition. A change to tokenizer diagnostics can currently break a passing checksum implementation. `crates/arc-embed/src/gemma/tests.rs:50`, `crates/arc-embed/src/gemma/tests.rs:191`, `crates/arc-embed/src/gemma/tests.rs:226`, `crates/arc-embed/src/gemma/load.rs:118`, `crates/arc-embed/src/gemma/mod.rs:372`

Call `read_model_dir` directly for file-verification cases. Give the model, tokenizer, and external file distinct fixture bytes and assert that each comes back in the right field. Keep a focused `load_verified` test for tokenizer-error propagation and the existing `from_dir` tests for D49. Roughly **25–40 test lines touched**. The verification tests would then carry over to Candle independently of its loading sequence.

#### 3. Prepare token rows one text at a time

**Simplicity · Medium.** `prefixed` first builds a `Vec<String>` for the entire batch. `encode` borrows that collection to build a second batch of token rows. No caller needs all the prefixed strings at once. The path also represents an empty batch twice: `prepare` returns `None`, which `embed` immediately converts to an empty vector, even though the planner already handles zero rows. `crates/arc-embed/src/gemma/mod.rs:205`, `crates/arc-embed/src/gemma/mod.rs:235`, `crates/arc-embed/src/gemma/mod.rs:407`, `crates/arc-embed/src/gemma/tokenize.rs:88`, `crates/arc-embed/src/gemma/tests.rs:607`

Have `prepare` check `max_batch` once, then form and encode one bounded prefixed string per input and collect just the token rows. Return `Result<Vec<Vec<i64>>, EmbedError>` so empty input naturally produces zero runs. Preserve the UTF-8 cap when the prefix itself exceeds the budget, a case already covered at `crates/arc-embed/src/gemma/tests.rs:410`. Roughly **35–50 implementation and test lines touched**, removing one batch-sized temporary and one return-state branch.

#### 4. Remove the test-only bulk-count operation from `FakeEmbedder`

**Simplicity · Low.** Production always calls `add_token` with `times = 1`. The arbitrary multiplicity and saturating negation exist to let one test jump to `2²⁴`. Two tests also generate 2,000 candidate words and use the implementation to discover collisions, although the independent golden fixture already documents a positive token, a negative token in the same bucket, and a token in another bucket. `crates/arc-embed/src/fake.rs:56`, `crates/arc-embed/src/fake.rs:71`, `crates/arc-embed/src/fake.rs:245`, `crates/arc-embed/src/fake.rs:309`, `crates/arc-embed/src/fake.rs:319`, `crates/arc-embed/src/fake.rs:343`

Make `add_token` apply one signed increment. Seed the boundary test’s count array at `2²⁴` and apply individual tokens in both orders. Use the known `hello`, `world`, and `again` fixture for cancellation and repetition, and retain the existing large-input test through the public `embed` path. Roughly **20–30 lines removed**, with a smaller production helper and independently known test inputs.

#### 5. Derive the contextual backend error and keep its source mandatory

**Rust · Low.** Gemma’s private `Context` hand-implements `Display` and `Error` and stores an optional source. Its only constructor always passes `Some`. The tokenizer also imports this general error helper from the model-file loader. `crates/arc-embed/src/gemma/load.rs:20`, `crates/arc-embed/src/gemma/load.rs:40`, `crates/arc-embed/src/gemma/tokenize.rs:10`

Move the private contextual error and constructor to the parent Gemma module. Use the crate’s existing `thiserror::Error` derive with `#[error("{message}")]` and a mandatory boxed `#[source]`. This preserves the fixed public `EmbedError::Backend` display and its cause chain. Roughly **10–15 lines removed**.

### Things done well

- `Embedding::new` establishes finiteness and unit length once, so indexed callers can use a dot product directly. `crates/arc-embed/src/embedder.rs:74`, `crates/arc-embed/src/embedder.rs:82`
- `FlatIndex::best` gives the common single-hit lookup an allocation-free scan. A separate stable-sort reference checks the top-k path and insertion-order ties. `crates/arc-embed/src/index.rs:154`, `crates/arc-embed/src/index.rs:378`
- The public Gemma constructor makes D49 easy to audit: config validation precedes the typed refusal, and the directory never reaches the loader. `crates/arc-embed/src/gemma/mod.rs:352`
---

## Pass: host

The WIT contract is small, and the host’s separation of compilation, dispatch, and context restoration follows D25–D31 closely.
The largest simplification is in the tests, where the suite partly reimplements Cargo’s dependency resolution and repeatedly compiles fixtures it already owns.
In production, the clearest opportunities are to admit each payload once and give invocation counters and component filenames a single owner.
I reviewed commit `c071ad46` from the read-only checkout. I ran no builds or tests. The line estimates below are approximate.

#### 1. Let Cargo resolve the dependency graph — high · simplicity

`reachable_packages` strips versions from lockfile edges, visits every package with the resulting name, and unions their dependencies. The surrounding test then inspects four manifests, compares the `llm` feature array in an exact order, and searches debug-formatted TOML for feature names. Reordering two equivalent feature entries can fail the test, while the lockfile walk cannot distinguish which features activated an edge. `crates/arc-host/src/tests/primitives.rs:563`, `:592`, `:616`, `:627`, `:643`, `:665`

Replace the graph walk and manifest-shape assertions with an offline, locked `cargo tree` check over normal and build edges. Check the default `arc-host` graph for forbidden packages and the feature-enabled host and CLI graphs for production activation of `arc-llm/test-support`. Keep the source-level API-key check separate. This should remove roughly **80–100 lines** and make failures identify an actual dependency path.

#### 2. Admit a resolved invocation’s payload once — medium · simplicity

`Executor::call` admits the payload before registry resolution, discards the returned key counts, then calls `invoke_named`, which admits it again. Each admission walks the JSON structure, serializes it into a counting writer, and scans the keys. A successful semantic lookup therefore pays twice for work proportional to its payload. The intermediate `String` and `Arc` clones are avoidable too, since the registry lends both parts of the hit. `crates/arc-host/src/exec.rs:242`, `:250`, `:305`, `:404`, `:410`, `crates/arc-host/src/registry.rs:55`

Extract a private execution method that accepts the admitted key count and byte count. Have `call` admit before resolution as D51 requires, then pass the borrowed hit into that method. Preserve the engine check and the length check on the **resolved** description, which can differ from the query. This touches roughly **25–40 lines** and removes one complete admission per successful `call`.

#### 3. Reuse compiled guests within each test executor — medium · tests

The dispatch fixture compiles `script` during registration, but its ordinary `script()` path compiles it again on every invocation. `assert_shared` does that three times on one fixture. A second method, `script_registered`, exists solely to avoid this cost in selected tests. The primitive fixture likewise compiles `use-primitives` at registration and again when running it. The footprint tests also measure the same four packages twice, recompiling for individual count probes. `crates/arc-host/src/tests/dispatch.rs:61`, `:85`, `:107`, `:151`, `:1088`, `:1110`, `:1434`, `:1493`, `crates/arc-host/src/tests/primitives.rs:42`, `:55`

Use the registered module for ordinary script runs. `FunctionRegistry::get_exact` already retrieves it without adding an embedding call that would disturb budget assertions. For footprint measurements, compile and link once per package, then vary the limiter on fresh stores. The later footprint test already covers the earlier test’s constant comparisons. This should remove **40–65 lines**, along with repeated Wasmtime compilations. `crates/arc-host/src/registry.rs:76`

#### 4. Keep invocation counters in one representation — medium · design

A counter such as `embed_bytes` needs a field in `HostState`, an explicit zero in its constructor, a field in `InvocationStats`, and a copy in `stats()`. Returned bytes, primitive calls and time, narration bytes, and several peaks follow the same pattern. `InvocationStats` already implements `Default`. This gives each new budget several places where enforcement and reporting can drift. `crates/arc-host/src/imports.rs:220`, `:236`, `:315`, `:492`, `crates/arc-host/src/exec.rs:56`, `:340`

Store an `InvocationStats` in `HostState` and update its directly measured fields where work is charged. Fill in derived values at snapshot time, including fuel from the store, memory peaks from the limiter, and narration count from the vector. Keep live payload and stored-byte balances separate from their reported peak. This should remove roughly **35–50 lines** of declarations, initialization, and copying.

#### 5. Give the source-addressed component filename one owner — medium · reuse

The host computes `<sha256(source)>.wasm` when publishing a build. `arc-build` independently constructs the name before a build to decide whether it owns the output for cleanup, and constructs it again when validating the signed store. A naming change in one place can leave successful builds untracked for cleanup or rejected at load. The component-byte digest is a separate value, making the distinction worth naming explicitly. `crates/arc-host/src/function_build.rs:467`, `:521`, `crates/arc-build/src/implement.rs:769`, `crates/arc-build/src/store.rs:643`, `:724`

Expose a small source-to-filename function from `arc-host` and use it for publication, cleanup lookup, and store validation. Keep one independent test of the on-disk spelling. This touches about **15–25 lines** across the two crates and gives the storage convention one definition.

#### 6. Let guest functions propagate SDK errors with `?` — medium · rust

The SDK defines a typed `Error` with a `Display` implementation, while its exported entry point returns `Result<(), String>`. Guests bridge those two types at nearly every SDK call. The GSM8K guests each define the same `err` function, and even the small `double` fixture spends three call sites converting errors to text. `guests/arc-guest/src/lib.rs:53`, `:101`, `:119`, `guests/double/src/lib.rs:8`, `guests/caller-double/src/lib.rs:8`, `guests/gsm8k/add.rs:7`, `guests/gsm8k/multiply.rs:7`, `guests/gsm8k/entry.rs:8`

Implement `From<arc_guest::Error> for String` in the SDK using its existing `Display`. Ordinary SDK calls can then use `?` directly. Fixtures that inspect a particular `HostError`, and raw JSON parsing with its own error type, retain their explicit handling. This simplifies roughly **35–50 guest call sites** without changing the WIT signature or guest-facing error text.

#### 7. The cache-lock test can report contention as a failure — medium · tests

`record_link` increments `links_under_lock` whenever `try_lock()` returns `WouldBlock`. That observation cannot identify which thread owns the mutex. The concurrent recovery test starts four users and then asserts the counter is zero, so a valid lookup or insertion on another thread can fail the assertion. This is a race in the test’s measurement. `crates/arc-host/src/exec.rs:605`, `:627`, `crates/arc-host/src/tests/dispatch.rs:1304`, `:1345`, `:1361`

Remove the global contention counter. Use a controlled two-thread test that pauses one caller at the link hook and verifies, with a bounded wait, that another caller can access the cache before the first resumes. The existing synchronization helper provides most of the setup. This removes roughly **15–25 lines** of instrumentation and checks the property the test names. `crates/arc-host/src/tests/dispatch.rs:1285`

#### 8. Qualify the WIT contract for exhausted return bytes — low · docs-drift

The `limit` comment says every later `load` or `outputs` read gets `limit` after a JSON return exhausts the budget. Both load implementations return `Ok(None)` on a miss before charging returned bytes. `outputs.get` does the same for a missing description. A guest author reading the contract would expect a different observable result. `wit/arc-cache.wit:11`, `crates/arc-host/src/imports.rs:955`, `:1353`, `:1382`

Change **3–5 comment lines** to say that subsequent hits requiring returned bytes are refused, misses can still return `none`, and model-backed calls are preflighted against the exhausted budget.

#### Things done well

- The source gate tests exercise the token and AST passes independently. That makes their deliberate overlap verifiable. `crates/arc-host/src/source_gate/tests.rs:808`
- The `Restore` guard puts the caller’s context back on both ordinary return and unwinding. That ownership boundary is worth preserving through executor refactoring. `crates/arc-host/src/exec.rs:462`, `:495`
- `BuiltComponent` carries the exact bytes read under the build lock through to compilation. The consumer can use those bytes directly without reopening the published path. `crates/arc-host/src/function_build.rs:410`, `:514`, `crates/arc-build/src/implement.rs:817`
- The import allowlist has one name-and-version predicate, and the negative fixture guests exercise the actual imports emitted by Rust std. `crates/arc-host/src/module.rs:17`, `:36`, `crates/arc-host/src/tests/mod.rs:192`
---

## Pass: build

I would keep the four explicit analysis phases and the driver’s attempt loop. Their order is easy to follow, and B, J, and T already share the model-call and format-retry machinery.
The largest simplification is in Phase 5, where the code validates a candidate and then repeatedly reconstructs what that validation established.
The 3,358-line test file also has a concrete boundary problem. It owns fixtures for three other suites, and its module name puts pure string tests in the serial guest-build queue.
This was a static review of `c071ad46`. I used read-only checkout inspection. No tests, builds, live calls, or network commands were run.

Locations below are relative to `crates/arc-build/src` unless a repository path is shown.

### Findings

#### 1. Carry a checked candidate through Phase 5 · simplicity · high

`SourceReply` represents `source`, `reuse`, and `test_inputs` as independent options. That is appropriate for reporting malformed replies. The problem is that `reply_problems` proves exactly one implementation was supplied and checks the helper’s inputs, yet `Asker` returns the same unchecked representation. The loop searches the offered hits again. Acceptance and compilation then use `unwrap_or_default()` for source, and dispatch uses it for helper inputs. Reading any of those paths requires knowing which earlier check made the empty fallback unreachable. The written and reused paths also each dispatch and assemble the same four-element result. Locations: `implement.rs:341`, `implement.rs:459`, `implement.rs:469`, `implement.rs:482`, `implement.rs:673`, `implement.rs:718`, `implement.rs:732`, `implement.rs:750`, `implement.rs:824`.

Have the reply check return either its accumulated format problems or a checked candidate containing `Written(source)` or `Reuse(offered_hit)`, plus checked inputs. Both paths can then produce a component for one common dispatch, judge, and registration sequence. Keep the existing JSON shape for re-asks and previous-candidate feedback. This would touch roughly **120–170 lines**, mostly in `implement.rs`, and remove the second lookup, the empty defaults, and one dispatch branch.

#### 2. Unicode prose around a fenced reply can panic the build · bug · high

`looks_like_json` visits `char_indices()` but slices `&s[i + 1..]` **before** it checks which character it found. For a multibyte character, that offset is inside the character. An otherwise valid fenced reply introduced by “Here’s the result” therefore panics on the curly apostrophe. The same scanner handles prose after the fence. The existing prose test uses ASCII on both sides. Locations: `phases.rs:497`, `phases.rs:524`, `phases.rs:536`, `phases/tests.rs:687`.

Only compute the suffix after matching an ASCII `{` or `[`. Add a multibyte prefix and suffix to the existing fenced-reply test. Roughly **5–10 lines touched**.

#### 3. The driver revalidates the whole plan for every function · simplicity · medium

Phase 4 validates the plan before `analyze` returns. The driver then iterates `plan.order` and calls the public `implement` method for every ID. Each call revalidates all parameters and the complete plan, including description scans, graph traversal, and ordering, then searches the functions for its own ID. Root validation repeats both validators. A successful attempt with 32 functions therefore runs the whole-plan validator **34 times**. The standalone APIs need their caller checks because `Analysis` has publicly mutable fields. The driver owns one unchanged analysis throughout an attempt. Locations: `phases.rs:191`, `driver.rs:664`, `implement.rs:525`, `validate.rs:208`, `validate.rs:248`, `validate.rs:267`, `root.rs:309`, `artifacts.rs:134`.

Give the driver a private path that consumes the already-checked plan in implementation order. Keep the public methods as checked entry points into the same implementation. Callee resolution, duplicate registration, and root-library checks still belong at the point of use because the library changes during the attempt. Roughly **50–80 lines touched**. The payoff is eliminating a full graph validation per function while preserving the standalone API.

#### 4. Root input limits already differ across entry points · reuse · medium

The driver and root validator independently list the three texts, compute the golden-label limit as the minimum of two caps, measure escaped bytes, and construct the same diagnostics. The store loader says it reapplies the built-root checks, but checks the query with raw `len()`. For example, `<` costs one byte there and six bytes during construction. A store loaded under tighter settings can therefore pass a query the builder would reject under those settings. Locations: `driver.rs:513`, `root.rs:312`, `store.rs:674`, `store.rs:712`, `prompts.rs:203`.

Put the three-text check on `RootTexts` and factor out the single-text check so the loader can use it for its query. Keep the judge’s separate reference check because a standalone judge may have its own limits. This should **remove about 20–30 lines** and give the load path the same byte rule as construction.

#### 5. Separate shared fixtures and pure checks from guest-build tests · tests · medium

The driver, root, and store suites import their memoized guest build, seed analysis, or model helpers from `implement::tests`. Despite that coupling, three suites define the same `FailOn` embedder, and cost and implementation tests separately construct the same priced fake reply. The layout also affects execution. Nextest assigns every `implement::tests::*` test to a one-at-a-time build group, including the feedback-cap sweep and escaped-prefix checks, which never build a guest. Locations: `implement/tests.rs:154`, `implement/tests.rs:385`, `driver/tests.rs:29`, `root/tests.rs:15`, `store/tests.rs:24`, `implement/tests.rs:2583`, `root/tests.rs:889`, `store/tests.rs:1395`, `implement/tests.rs:2680`, `cost/tests.rs:70`, `implement/tests.rs:1414`, `implement/tests.rs:1847`, `.config/nextest.toml:34`, `.config/nextest.toml:69`.

Move the shared guest, seed, and model fixtures into crate-private test support. Put pure feedback and reply-bound tests in a separately named module and scope the nextest filter to tests that use the guest-build setup. Keep the memo lock and the boundary assertions. Roughly **250–350 lines moved**, **40–60 duplicate lines removed**, and one nextest filter adjusted.

#### 6. Give the host ownership of component filenames · reuse · medium

The host derives the source hash and writes `<hash>.wasm`. Phase 5 independently derives the same filename to decide which failed output it owns. The store derives it again to accept or reject a manifest, and the driver separately recognizes the filename grammar for cleanup. A naming change in the producer would require coordinated edits in three consumers. The source hash used here is also distinct from `ComponentDigest`, which hashes the compiled bytes. Locations: `crates/arc-host/src/function_build.rs:467`, `crates/arc-host/src/function_build.rs:521`, `implement.rs:769`, `store.rs:724`, `driver.rs:372`.

Expose small filename construction and recognition helpers from `arc-host` and use them in the production paths. Keep an independent expected filename in the contract test. Roughly **20–35 lines touched** across the two crates, with one owner for the on-disk naming rule.

#### 7. Public retry documentation omits exhausted functions · docs-drift · low

Both `build_cache` and `BuilderConfig::build_attempts` say only failed root validation starts a new attempt. The driver also retries `ImplementError::Exhausted` from Phase 1. D52(h) records that amendment, and the driver test explicitly verifies the second attempt and its model-call count. This matters to callers estimating what increasing `build_attempts` can cost. Locations: `driver.rs:380`, `config.rs:196`, `driver.rs:675`, `driver/tests.rs:1266`, `docs/ARCHITECTURE.md:85`.

Update the two public doc comments to name both retryable outcomes and point to D52(h). Roughly **4–6 documentation lines touched**.

### Things done well

- `Builder::analyze` reads in paper order, while `Asker` centralizes reservation, settlement, parsing, and format retries. That division is worth keeping. `phases.rs:83`, `phases.rs:300`
- `ValidatedRoot` makes successful validation a prerequisite for public entry registration. The type carries the exact record and query that passed together. `root.rs:68`, `root.rs:282`, `root.rs:512`
- The blocking save owns the store guard. The same operation that learns whether the manifest was saved decides which components survive cleanup, including when the caller drops the future. `driver.rs:329`, `driver.rs:721`
- The build-budget reservation settles through `Drop`, so cancellation follows the same accounting path as an ordinary return. `cost.rs:365`, `cost.rs:384`, `cost.rs:392`
---

## Pass: cli

The CLI keeps the construction pipeline in `arc-build` and makes D53’s setup order easy to trace. Its largest avoidable cost is in the replay tests, which build the same guest four times to prepare identical inputs.
In the shell tooling, the strongest opportunities are to centralize test isolation and replace a hand-written TOML parser. I also found one cleanup option that silently selects a broader operation than its spelling suggests.
I reviewed commit `c071ad46dd9d2955b68dc464c8d73c2ea411477f` by local, read-only inspection. I ran no scripts or tests. Line estimates below are approximate.

### Findings

#### 1. Reuse one set of offline fixtures across the CLI replay tests

**High impact · tests**

`write_fixtures` runs the complete `build_cache` pipeline, including a real guest build, captures the fake transport’s requests, and assembles version-2 replay files by hand. Four tests repeat this setup, including both signal tests. All four discard the returned first-request key. The e2e suite also has its own copy of the one-function response script and wire-response envelope already used by the CLI unit tests. These tests run in a nextest group limited to one at a time, so the extra builds add directly to that group’s workload. [e2e_build_cli.rs:241](crates/arc-cli/tests/e2e_build_cli.rs:241), call sites at lines 318, 368, 1066 and 1101; [build/tests.rs:41](crates/arc-cli/src/build/tests.rs:41), [.config/nextest.toml:88](.config/nextest.toml:88).

Generate the synthetic fixtures once from the existing scripted fake and check them in, following `arc-llm`’s replay-test convention. Give each test its own store and point `--replay` at the shared fixture directory. The binary still performs the build, save, output and interruption operations under test. This removes four preparatory builds per full gate and roughly 100–115 lines from the e2e harness. A change to request content would require an explicit fixture refresh. [arc-llm/tests/e2e_replay.rs:12](crates/arc-llm/tests/e2e_replay.rs:12).

#### 2. Give shell-test environment isolation one implementation

**High impact · reuse**

The script pool and ten test entry points repeat the same prefix filter for `GATE_*`, `MERGE_PR_*`, `PRE_COMMIT_*` and `PRE_PUSH_*`, plus Cargo build redirections. Several tests first enumerate variables that the filter clears again. There are two legitimate callers of this policy: the pool protects its children, and each test protects a developer who invokes it directly. A new variable family currently requires eleven coordinated edits. [script-pool.sh:103](scripts/lib/script-pool.sh:103), `scripts/test-gate-linux:25`, and `scripts/tests/{gate-doc-features:22, gate-pr-lock:27, merge-pr-cleanup:25, gate-hook:24, clean-targets:42, gate-slots:27, merge-pr-update-cleanup:22, merge-pr-update:24, gate-script-pool:25}.test.sh`.

Extract a sourced function for the shared reset and call it at both boundaries. Leave scenario-specific settings such as `CI`, `CARGO_BUILD_JOBS` and Git author identity with the tests that control them. The pool’s existing environment-dump test already checks the important distinction that the job cap survives. This should remove about 40–60 lines and give future isolation changes one implementation site. [gate-script-pool.test.sh:200](scripts/tests/gate-script-pool.test.sh:200).

#### 3. Parse Cargo profiles as TOML

**Medium impact · simplicity**

`check-opt-profile` reads `Cargo.lock` with two AWK parsers, flattens manifest tables into whitespace-separated records with a third, then scans those records again for every compiler package. Much of the implementation handles quotes, dotted keys and inline tables. The tests consequently check which TOML spellings the checker understands, including one it explicitly calls unreadable. The actual policy is small: identify compiler packages, resolve test-over-dev `opt-level`, and protect workspace defaults. [check-opt-profile:42](scripts/lib/check-opt-profile:42), also lines 57 and 101; [opt-profile.test.sh:88](scripts/tests/opt-profile.test.sh:88).

Use the workspace’s existing `toml` dependency in a repository-policy test. There is already a test that reads both the root manifest and lockfile as `toml::Table`. Express the profile rules against the parsed tables and use small table-driven fixtures for inheritance, exemptions and workspace overrides. This replaces roughly 65 lines of shell parsing and lookup logic and touches about 80–120 lines of tests. [arc-host/src/tests/primitives.rs:637](crates/arc-host/src/tests/primitives.rs:637).

#### 4. Reject cleanup options that do not apply to the selected mode

**Medium impact · bug**

The usage places `--also-head` inside `--after-merge`, but the parser accepts it independently. `scripts/clean-targets --also-head <valid-sha>` leaves `mode=all`. The only reader of the supplied SHA is inside the `after-merge` branch, so execution proceeds to normal repository-wide cleanup and can delete unrelated eligible targets and review copies. Conversely, `--days` and `--gate-pr-cap-gb` are silently ignored in after-merge mode. The option tests cover malformed values but miss these valid-value, wrong-mode cases. [clean-targets:64](scripts/clean-targets:64), also lines 78, 380, 392 and 484; [clean-targets.test.sh:325](scripts/tests/clean-targets.test.sh:325).

Validate option combinations immediately after parsing, before repository discovery or cleanup. Return the existing usage status 64 and name the conflicting options. Add the three combinations to the option table, including a check that an otherwise eligible target survives the standalone `--also-head` case. Roughly 15–25 lines touched.

#### 5. Register signal streams before spawning the listener thread

**Medium impact · rust**

D53 gives the signal listener its own thread so a second signal can exit while the build runtime drains. The extra readiness channel exists because the *fallible setup* also happens on that thread. Runtime creation and signal registration each have a separate `match` that sends an error back, followed by the success send and a blocking `recv()??` in the caller. [build.rs:347](crates/arc-cli/src/build.rs:347), also lines 353, 365 and 397.

Create the current-thread runtime in `watch_signals`, enter it briefly to register both Unix signal streams with `?`, then move the runtime and streams into the listener thread. Registration is complete when the function returns, and the listener continues running independently during build cleanup. Keep the first-signal oneshot and the binary tests for both interrupt cases. This removes the readiness channel and roughly 15–25 lines.

#### 6. Keep the Linux guest programs in files that can be checked directly

**Medium impact · design**

`gate-linux` contains a roughly 70-line Perl supervisor and a 65-line guest Bash program inside single-quoted variables. The launcher passes the supervisor source twice. The guest receives one copy as its eleventh positional argument so it can start the inner timeout supervisor. Understanding which shell expands an argument requires tracing the host launcher, `bash -c`, `perl -e`, and the guest program together. [gate-linux:175](scripts/gate-linux:175), also lines 247, 312 and 329.

Move the Perl and guest Bash bodies into `scripts/lib/` as ordinary source files. The host can read those files from beside `gate-linux` and pass their contents over the existing Lima invocation, preserving the host-EOF pipe and the ability to gate an older commit. This moves about 140 lines with little net size change. The gain is that both programs can be syntax-checked directly and edited without the outer shell’s quoting rules.

### Things done well

- The CLI’s build order is visible in one function. Input, store-path, client and toolchain checks precede key creation, which makes the D53 side-effect boundary easy to review. [build.rs:269](crates/arc-cli/src/build.rs:269).
- The bounded reader checks the opened file handle and reads at most one byte beyond the configured cap. The exact-limit, sparse-file and FIFO cases give those details a clear purpose. [input.rs:56](crates/arc-cli/src/input.rs:56).
- The successful binary e2e test opens the saved cache with the user key and resolves the expected function. That is a stronger assertion than checking output text or manifest existence alone. [e2e_build_cli.rs:346](crates/arc-cli/tests/e2e_build_cli.rs:346).
- `gate-pr` distinguishes an unavailable gate slot from a failed gate, and `merge-pr` preserves that distinction for its caller. That exit-status contract is worth keeping. [gate-pr:77](scripts/gate-pr:77), [merge-pr:209](scripts/merge-pr:209).
