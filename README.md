# reasoning-cache

A Rust demo of **CPU-ARC: Agentic Reasoning Caching** ([arXiv:2611.09891](https://arxiv.org/abs/2611.09891)).
The paper turns a frontier model's reasoning traces into caches that run on the CPU.
Each cache is a set of code functions, so later problems of the same kind can be
solved with only a small model, and a fraction of the cost.

| Role | Paper | This project |
|---|---|---|
| S: source (reasoning being cached, cache-miss fallback) | Opus 4.5 | `claude-opus-5-5` |
| B: builder (writes cache code) | Opus 4.5 | `claude-opus-5-5` |
| T: target (invocation-time extraction/conversion) | Haiku 4.5, then Llama 3.2 1B | `claude-haiku-5-5` |
| G: perturbation generator (eval) | Opus 4.5 | `claude-opus-5-5` |
| J: judges (construction checks + eval) | Opus 4.5 (2× committees in eval) | `claude-opus-5-5` |
| Embeddings | EmbeddingGemma (300M) + FAISS | EmbeddingGemma v1 (300M) on candle, CPU, flat cosine index |

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the design and open decisions,
[`docs/PLAN.md`](docs/PLAN.md) for milestones, and
[`docs/ORCHESTRATION.md`](docs/ORCHESTRATION.md) for how agents work on this repo.

## Setup

```sh
./scripts/bootstrap.sh     # rustup + pinned toolchain, cargo tools, gitleaks, git hooks, .env
$EDITOR .env               # add ANTHROPIC_API_KEY (never commit it)
cargo run -p arc-cli       # prints the role → model table
```

The toolchain is pinned in `rust-toolchain.toml` (Rust 1.100.0, edition 2024).

### Container build environment (live builds, D60)

A live `arc build` compiles model-written Rust in a fresh, isolated container, never on the
host; replayed builds (`--replay DIR`), every test and the gates need no container runtime.
Setup, once per machine:

- **Linux:** docker or podman (rootless podman needs the memory, pids and cpu cgroup
  controllers delegated, or `arc` refuses it).
- **macOS:** colima with the docker CLI and enough memory for one build container (about
  6.3 GiB: `brew install colima docker && colima start --memory 8`), or Docker Desktop.
- Then build the image: `scripts/container-image` (the only step that uses the network; run
  it again when `arc` says the image is missing or stale).

`arc` looks for `docker`, then `podman`, in `/usr/local/bin`, `/opt/homebrew/bin`, `/usr/bin`,
`/bin` and `/opt/local/bin`; `ARC_CONTAINER_RUNTIME=/absolute/path` picks another. Remote
engines are refused. Until the host's compile of a built component is bounded (D55 e), a
live build is still refused after these checks pass.

## Gates

`scripts/gate <level>` is used by git hooks, Claude Code agent hooks and CI alike:

| Level | Checks | Runs on |
|---|---|---|
| `fast` | fmt, clippy `-D warnings` (pedantic + restriction lints), cargo-machete | pre-commit |
| `test` | fast + unit/integration tests + doctests (no network) | pre-push; agents before finishing |
| `full` | test + e2e on replayed fixtures + cargo-deny + gitleaks (full history) + release build | CI on every push/PR |
| `live` | e2e against the real API, budget-capped (`ARC_LIVE=1 ARC_BUDGET_USD=5`) | by hand only |

Pre-commit also runs gitleaks on staged changes, cargo-deny when dependencies change, and
file hygiene checks. A daily workflow re-checks RustSec advisories.

## Secrets

API keys live in `.env` locally (gitignored) and in **GitHub Actions secrets** for CI.
They never go in the repo, even though it is private. CI does not call paid APIs.
Tests use recorded responses. See `docs/ARCHITECTURE.md#testing`.
