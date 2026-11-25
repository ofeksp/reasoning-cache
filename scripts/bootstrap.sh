#!/usr/bin/env bash
# One-time developer setup: Rust toolchain, cargo tools, hook runner, git hooks.
# Safe to re-run.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"

say() { printf '\033[1;34m==>\033[0m %s\n' "$*"; }

# 1. Rust via rustup (the pinned version in rust-toolchain.toml installs automatically).
if ! command -v rustup >/dev/null 2>&1; then
  say "Installing rustup"
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi
say "Toolchain: $(rustup show active-toolchain 2>/dev/null || true)"
rustup show >/dev/null # installs the toolchain + components from rust-toolchain.toml

# 2. Cargo tools (prebuilt binaries via cargo-binstall).
if ! command -v cargo-binstall >/dev/null 2>&1; then
  say "Installing cargo-binstall"
  curl -L --proto '=https' --tlsv1.2 -sSf \
    https://raw.githubusercontent.com/cargo-bins/cargo-binstall/main/install-from-binstall-release.sh | bash
fi
# cargo-deny at the version CI pins (.github/workflows/ci.yml; `gate full` refuses another one).
# shellcheck source=lib/deny-pin.sh
. scripts/lib/deny-pin.sh
deny="$(deny_pin .github/workflows/ci.yml)" || exit 1
say "Installing cargo-machete, cargo-deny $deny, cargo-nextest, cargo-mutants"
cargo binstall -y cargo-machete "cargo-deny@$deny" cargo-nextest cargo-mutants

# 3. gitleaks (secret scanner).
if ! command -v gitleaks >/dev/null 2>&1; then
  if command -v brew >/dev/null 2>&1; then
    say "Installing gitleaks via Homebrew"
    brew install gitleaks
  else
    echo "Please install gitleaks: https://github.com/gitleaks/gitleaks#installing" >&2
    exit 1
  fi
fi

# 3b. zig: C compiler for the gate's Linux cross-check (not needed on Linux).
if [[ "$(uname -s)" != Linux ]] && ! command -v zig >/dev/null 2>&1; then
  if command -v brew >/dev/null 2>&1; then
    say "Installing zig via Homebrew"
    brew install zig
  else
    echo "Please install zig: https://ziglang.org/download/" >&2
    exit 1
  fi
fi

# 4. Hook runner: prek (drop-in, faster pre-commit). Falls back to pre-commit if present.
if command -v prek >/dev/null 2>&1; then
  runner=prek
elif command -v pre-commit >/dev/null 2>&1; then
  runner=pre-commit
elif command -v uv >/dev/null 2>&1; then
  say "Installing prek via uv"; uv tool install prek; runner=prek
elif command -v brew >/dev/null 2>&1; then
  say "Installing prek via Homebrew"; brew install prek; runner=prek
else
  echo "Install prek (https://github.com/j178/prek) or pre-commit, then re-run." >&2
  exit 1
fi

# pre-commit through the runner; git's pre-push hook natively (every pushed ref; tooling/04 A2).
say "Installing git hooks with $runner and scripts/install-hooks"
scripts/install-hooks "$runner"

# 5. Local env file.
if [[ ! -f .env ]]; then
  cp .env.example .env
  say "Created .env from .env.example: fill in ANTHROPIC_API_KEY"
fi

say "Done. Try: $runner run --all-files"
