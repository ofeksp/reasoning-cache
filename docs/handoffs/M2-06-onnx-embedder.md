# Handoff: M2 / 06-onnx-embedder (2026-11-20)

**From:** M2 lead (app session, worktree `m2-model-clients-c62161`) **To:** next lead (via manager)

## Done
- 06-onnx-embedder: `GemmaEmbedder` (EmbeddingGemma 2 over ONNX Runtime) in `crates/arc-embed/src/gemma/`
  behind feature `onnx`, off by default (PR #14, merged, manager-approved). Two review rounds, each with
  spec, rust, tests and security reviews. Decision D21 (proposed); its special-token handling is decided.

## In flight
- 03-budget-guard: implementer running, branch `m2/03-budget-guard`.

## Next
1. `03-budget-guard.md`, then `04-http-client.md`.

## Public API added (`arc_embed`, feature `onnx`)
- `GemmaEmbedder::from_dir(dir, GemmaConfig)` implements M1's sync `Embedder` unchanged. Use `with_purpose(..)` for a
  second handle that shares the session.
- `GemmaConfig` settings:
  - `dim` (768/512/256/128), `max_tokens` (2048), `max_batch` (256), `max_batch_tokens` (16384);
  - prefixes per `EmbedPurpose`, pooling;
  - `ort_dylib` (absolute path), optional `ort_dylib_sha256`, `max_file_bytes` (8 GiB);
  - pinned digests via `with_checksum_file` / `with_sha256` (private map, validated names).
- `scripts/fetch-model.sh`: 40-hex revision, temp dir next to the destination, verify before `mv`. `tokenizer.json`
  comes from the official `google/embeddinggemma-2` at commit `f9972ac2…`, sha `4d777ef5…` (pinned in
  `config/embeddinggemma-2.sha256`).

## Hard gate before the real model is used (manager)
- **External-data validation must land before any model digest is pinned or any `.onnx` is loaded.** Every
  `external_data.location` must resolve inside the model directory: no absolute paths, no `..`, no
  symlinks out. Otherwise a malicious model could make ORT read arbitrary files (e.g. `.env`). Recorded in
  `docs/ARCHITECTURE.md` "D3 notes".
- The export source is the user's decision, raised in M5: the community `onnx-community/embeddinggemma-2-ONNX`
  (unverified), or exporting ourselves from the official safetensors. **Do not download anything further.**
- After that: pin the digests and run the ignored `paraphrases_closer_than_unrelated` once. Input names
  `input_ids`/`attention_mask` and output `sentence_embedding` are still assumptions.

## Decisions made (and why)
- `kitoken` instead of HF `tokenizers`: both `tokenizers` lines pull in unmaintained crates (`paste`, `fxhash`)
  that cargo-deny 0.21 rejects. `deny.toml` is unchanged.
- Literal `<bos>`/`<eos>`/`<pad>` in text stay plain text (manager), to stop control-token injection. This is the
  only difference from the HF reference (19/21 texts match). Never mix vectors from the HF pipeline into the same index.
- The symmetric sentence-similarity prefix is used on both sides (D21).

## Follow-ups
- External-data validation (the hard gate above).
- A worst-case tokenizer timing test (256 × max-length adversarial text).
- Avoid holding the model bytes twice in memory during load.

## Gotchas
- CI's cargo-deny 0.21 flags unmaintained crates deep in the tree that local 0.22 accepts.
- `ort`'s environment is process-global and the first load wins. A later config naming a different dylib errors.

## Resume
```sh
git fetch origin && git switch --detach origin/main
cargo nextest run -p arc-embed --features onnx
```
