# CLAUDE.md

Rust implementation of CPU-ARC (arXiv:2611.09891). Read `docs/ARCHITECTURE.md` before
designing anything, and `docs/ORCHESTRATION.md` if you were spawned as a lead, implementer or
reviewer. A session becomes the manager only through `/manager` (`.claude/skills/manager/`).

## Commands
- Gates (single source of truth, see `docs/ORCHESTRATION.md#gates`):
  - `scripts/gate fast`: fmt, clippy `-D warnings`, unused deps, Linux cross-clippy on macOS (needs `zig`)
  - `scripts/gate test`: fast + tests + doctests. **Run before saying you're done.** A pass
    stamps the tree, so the pre-push hook doesn't re-run it on the same tree.
  - `scripts/gate full`: test + e2e (replayed) + cargo-deny + secret scan + release build
    (`scripts/merge-pr` runs it on a PR's exact head before merging; CI runs it once per code PR, at approval)
  - `scripts/gate docs`: secret scan only; CI runs it instead of `full` for PRs that touch only
    `docs/**`, `**/*.md` or `.claude/agents/**` (saves Actions minutes)
  - `scripts/gate live`: real API, costs money. **Never run unless the user asked in this session.**
  - `scripts/gate live lite`: one short real call per role on Haiku, cap $0.25 (D62); not cumulative.
    The user's by-hand path, with `ARC_LIVE=1`; agents never run it (the `gate live` deny covers it).
  - `scripts/live-lite`: the manager may run it without asking (D64): the same live-lite run, cap
    $0.25 per run and $10 per UTC month across live-lite runs; it reads only `ANTHROPIC_API_KEY` from
    `.env` itself, so the key never reaches the agent's shell. Full `scripts/gate live` and any other
    paid run (for example the Q6 spike) still need the user's explicit go in that session. Leads,
    implementers and reviewers never run it.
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
- **Processes**: all agents share one machine (other worktrees, gates, `merge-pr`). Never use
  `pkill`, `killall` or any kill by name or pattern; kill only PIDs you started yourself. Twice a
  pattern kill stopped another session's merge gate (2026-11-24, 2026-11-25).
- **unsafe** is denied workspace-wide. If it is truly needed, `#[allow(unsafe_code)]` goes on
  the smallest scope with a `// SAFETY:` comment, plus a security reviewer.
- **Paper fidelity**: when you implement a paper concept, cite the section in a doc comment.
  Where the paper leaves something unspecified, make it configurable and record the choice
  in `docs/ARCHITECTURE.md` under "Decisions".
- Keep commits small and focused; Conventional Commit style (`feat:`, `fix:`, `chore:` …).
- **Merges**: the manager session is responsible for the code and the PRs. A PR the manager
  approves may be merged without asking the user. PRs merge only through
  `scripts/merge-pr <n> <full-sha>`, which runs `gate full` (`docs` for a docs-only PR) on that
  exact head in a clean worktree and merges only if it passes. Approve only when every confirmed
  finding has a disposition (fixed, or a deferral recorded per `docs/ORCHESTRATION.md`, Slice
  cycle step 5), every acceptance criterion mapped to code + test, and the approval-time CI run where
  `docs/ORCHESTRATION.md#gates` requires one. Still escalate to the user: open decisions, API
  spend, cross-milestone design changes. Standing approval: a PR that only touches
  `docs/handoffs/` and/or appends to `docs/orchestration-notes.md` may be merged by its lead
  through `scripts/merge-pr` without manager review; the lead tells the manager afterwards.
  Likewise a PR that only adds or edits files in `docs/proposals/` may be merged by the session
  that wrote it (`/propose`); merging records an idea and approves nothing.
- **Project knowledge lives in the repo**, not in Claude's per-user memory. Put rules and
  decisions in this file, `docs/` or `.claude/agents/`, so every agent and session sees them.

## Sessions that aren't the manager
Unless you hold the manager lease (`/manager`) or were spawned as a lead, implementer or reviewer,
you are a **discussion session** (`docs/ORCHESTRATION.md`, Discussion sessions): the user talks
ideas through with you, and the manager builds them.
- Read and research freely; run read-only commands, including `scripts/manager-status`.
- Don't spawn leads, approve or merge others' PRs, or edit `docs/PLAN.md`,
  `docs/handoffs/manager.md` or `docs/owner-questions.md`.
- Don't change code, scripts or the rules files unless the user asks you to in this session.
  Then the normal rules apply (`scripts/gate test`, a PR the manager approves).
- Hand an idea to the manager with `/propose` (a file in `docs/proposals/`), not with a chat
  message alone. Your summary of the user's view is not the user's approval.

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
- `crates/arc-core`: Context layers, description registries (data only; primitives run in `arc-host`, D25)
- `crates/arc-embed`: embedder trait + fake, vector index, EmbeddingGemma v1 on `candle` (feature `gemma`, D33, D59; the ONNX backend is removed)
- `crates/arc-llm`: roles S/B/T/G/J, Anthropic client, record/replay
- `crates/arc-host`: cache execution host (wasmtime components, import allowlist, primitives, guest build)
- `crates/arc-build`: construction pipeline B (§2.2.1 phases, Phase 5 loop, root validation, signed cache store)
- `crates/arc-cli`: `arc` binary
- `guests/`: separate `wasm32-wasip2` workspace (guest SDK `arc-guest`, test fixtures)
- `wit/`: `arc-cache.wit`, the host/guest contract
- `docs/`: architecture, plan, orchestration, handoffs
