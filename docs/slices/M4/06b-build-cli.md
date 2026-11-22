# Slice 06b: `arc build` CLI (M4)

**Branch:** `m4/06b-build-cli` **Depends on:** 06a
**Classification:** code; paper semantics or money: yes (a CLI that can construct a paid client
and run a build); sandbox, generated code, network, secrets, money or `unsafe`: yes
**Reviewers:** tests, rust, security, spec (money: full round 2)
**Size:** about 200 production lines in `arc-cli` (argument parsing, bounded file reads, the
build environment, output). Draft: re-checked against 06a's merged API before implementation.

## Goal
`arc build` runs `build_cache` (06a) from the command line, on the replay client or, only through
the existing live gating, on the paid client, and prints the result with untrusted text escaped.

## Paper reference
§2.2.1 (the construction pipeline, via 06a). The CLI items are amendments to **D46**.

## Design constraints (D46 amendments)
- **(a) Inputs.** `arc build --query F --transcript F --golden F [--store DIR] [--replay DIR]
  [--primitives]`. Each file must be a regular file and is read through a reader limited to the
  builder cap + 1 byte (`max_query_bytes`, `max_transcript_bytes`, `max_text_bytes`); over the cap
  is an error (a FIFO, `/dev/zero` or a growing file cannot bypass it).
- **(b) Client.** Without `--replay`, the B/J/T client is `LlmClient::live_from_env` only, so
  nothing is sent without `ARC_LIVE=1`, a key and `ARC_BUDGET_USD`. With `--replay DIR` it is the
  free replay client; a missing fixture is an error, never a live fallback.
- **(c) Primitives.** Off by default (every primitive `unsupported`); `--primitives` passes the
  same client to 06a's primitives slot, so model-written code's calls are metered by the build cap
  and the guard. The CLI builds a multi-thread runtime; a role with fallbacks is rejected with
  `LlmPrimitives::new`'s error before any call.
- **(d) Store.** Default `<state dir>/reasoning-cache/caches/<first 16 hex of sha256(query)>`
  (the D18/D45 base directory, no environment override). A refused existing store says how to
  proceed (pass another `--store`, or remove the directory).
- **(e) Embedder.** `FakeEmbedder` until M5 (D33). `--help` and a printed notice say that the
  reuse search B sees (D41 b) is then noise and that the loader re-embeds (D45 d).
- **(f) Output.** Store directory, entry keys, function descriptions, attempts, spent; every
  untrusted string and path through 06a's escape helper.

## Acceptance criteria
- [ ] C1 On the replay client with fixtures the test writes, `arc build` builds and prints the
  store directory, keys, descriptions, attempts and spent.
- [ ] C2 Without `--replay` and without `ARC_LIVE`, the command fails with a clear error and
  sends nothing; tests never set `ARC_LIVE`.
- [ ] C3 A missing, non-regular or oversized input file, an unknown flag and a missing required
  flag exit non-zero with a message before any client is built.
- [ ] C4 `arc` with no subcommand still prints the role table (`e2e_cli` unchanged).
- [ ] E1 Control and Cf characters in printed keys, descriptions, failure text and paths are
  escaped and cut (06a's helper).

## Bounds
- Input files: the builder caps (a, C3).

## Validation rules for model output
n/a beyond 06a (display escaping, f).

## Out of scope
- Live runs; a real embedder (M5); serving (M5).

## Spec review
Pending: run after 06a merges, against its API.
