# CLAUDE.md

Rust implementation of CPU-ARC (arXiv:2611.09891). Read `docs/ARCHITECTURE.md` before
designing anything, and `docs/ORCHESTRATION.md` if you were spawned as a manager, lead,
implementer or reviewer.

## Commands
- Gates (single source of truth, see `docs/ORCHESTRATION.md#gates`):
  - `scripts/gate fast`: fmt, clippy `-D warnings`, unused deps
  - `scripts/gate test`: fast + tests + doctests. **Run before saying you're done.** A pass
    stamps the tree, so the pre-push hook doesn't re-run it on the same tree.
  - `scripts/gate full`: test + e2e (replayed) + cargo-deny + secret scan + release build
    (`scripts/gate-pr <n> full` runs it on a PR's exact head; CI runs it once per code PR, at approval)
  - `scripts/gate docs`: secret scan only; CI runs it instead of `full` for PRs that touch only
    `docs/**`, `**/*.md` or `.claude/agents/**` (saves Actions minutes)
  - `scripts/gate live`: real API, costs money. **Never run unless the user asked in this session.**
- Format: `cargo fmt --all` · Build: `cargo build --workspace --locked`

A change is done only when `scripts/gate test` passes. Never bypass hooks (`--no-verify`).

## Rules
- **Secrets**: never write API keys into any file except `.env`, which is gitignored.
  Never print them in logs or test snapshots.
- **No live API calls in tests.** All LLM and embedding calls go through traits with a
  record/replay or fake implementation. Live tests are `#[ignore = "live: …"]` in test
  binaries named `e2e*`, run only via `scripts/gate live`.
- **Budget**: demo API spend is capped at $200/month. Every paid call goes through the
  budget guard (M2). Don't add a code path that can call the API around it.
- **No model weights in git.** They download to `models/` (gitignored).
- **Dependencies**: add them in the root `[workspace.dependencies]` and reference them with
  `dep.workspace = true`. Use rustls, never OpenSSL. Each new crate must pass
  `cargo deny check`. Remove unused ones (machete runs in hooks).
- **Errors**: `thiserror` in library crates, `anyhow` only in `arc-cli`. No
  `unwrap`/`expect`/`panic!` outside tests (clippy enforces this). Return errors.
- **unsafe** is denied workspace-wide. If it is truly needed, `#[allow(unsafe_code)]` goes on
  the smallest scope with a `// SAFETY:` comment, plus a security reviewer.
- **Paper fidelity**: when you implement a paper concept, cite the section in a doc comment.
  Where the paper leaves something unspecified, make it configurable and record the choice
  in `docs/ARCHITECTURE.md` under "Decisions".
- Keep commits small and focused; Conventional Commit style (`feat:`, `fix:`, `chore:` …).
- **Merges**: the manager session is responsible for the code and the PRs. A PR the manager
  approves may be merged without asking the user. Approve only with local `scripts/gate-pr <n> full`
  evidence on the exact head, plus the single approval-time CI run for code PRs (`gate docs` for a
  docs-only PR; above 1,200 Actions minutes in a month, CI runs only for slices with Linux-only
  tests; while Actions is down, the local evidence alone suffices, see
  `docs/ORCHESTRATION.md#gates`), evidenced findings resolved and every acceptance criterion mapped
  to code + test. Merge that exact head with `scripts/merge-pr <n> <full-sha>`. Still
  escalate to the user: open decisions, API spend, cross-milestone design changes.
  Slice handoffs are committed on the feature branch and merge with the slice. Standing
  approval: a PR that only touches `docs/handoffs/` and/or appends to
  `docs/orchestration-notes.md` may merge on green CI; tell the manager afterwards.
- **Project knowledge lives in the repo**, not in Claude's per-user memory. Put rules and
  decisions in this file, `docs/` or `.claude/agents/`, so every agent and session sees them.

## Working with the user (user, 2026-11-21)
- **Give your opinion on every idea the user brings, even when they sound sure.** Check it first:
  research it where that helps, say what you think and why, and suggest a better option if you
  see one.
- **Don't defer just because the user sounds confident.** On technical questions, assume you
  usually know better. If you think they're wrong, say so plainly and show your evidence.
- **Disagreeing is not overriding.** Decisions reserved for the user (API spend, the security
  rules, open decisions, cross-milestone design) stay theirs. Make your case, then follow
  their decision.

## Layout
- `crates/arc-core`: semantic functions, Context layers, registries, primitives
- `crates/arc-embed`: embedder trait, EmbeddingGemma (ONNX today; `candle` + v1 per D33), vector index
- `crates/arc-llm`: roles S/B/T/G/J, Anthropic client, record/replay
- `crates/arc-host`: cache execution host (wasmtime components, import allowlist, guest build)
- `crates/arc-cli`: `arc` binary
- `guests/`: separate `wasm32-wasip2` workspace (guest SDK `arc-guest`, test fixtures)
- `wit/`: `arc-cache.wit`, the host/guest contract
- `docs/`: architecture, plan, orchestration, handoffs
