#!/usr/bin/env bash
# Pins the D26 check in scripts/gate's doctest phase (slice tooling/02, B8/G4): besides the
# all-features workspace doctests, `arc-host` is doctested alone with no features and no
# `--workspace` (no feature unification with other members), so its compile_fail doctest proves
# the test-support fakes are not exported. B8 tried to fold this into one build and was reverted:
# a workspace build can merge `arc-host/test-support` in from another member and hide the check.
# Stub cargo logs its arguments; the gate runs in a throwaway repo.
# Run: scripts/tests/gate-doc-features.test.sh
set -euo pipefail
# Under a git hook git exports GIT_DIR etc.; clear them so the throwaway repo below is the one
# git acts on, never the real repository (B12).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
unset CI GATE_SLOT_HELD GATE_SLOT_OWNER CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR GATE_SLOT_WAIT GATE_NO_STAMP \
  GATE_PR_TARGET_DIR RUSTFLAGS GATE_POLL_INTERVAL GATE_REPORT_INTERVAL
# Hermetic against an enclosing gate, gate-pr, merge-pr or pre-push hook (tooling/03 r4): none of
# their knobs (GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_*) or build redirections reach the
# throwaway gates below; what this test needs, it sets itself.
unset $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') CARGO_INCREMENTAL \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export STUB_LOG="$t/cargo.log"
mkdir -p "$HOME" "$TMPDIR" "$t/bin"
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$STUB_LOG"
[[ "${1:-}" == -V ]] && echo "cargo 0.0.0 (stub)"
exit 0
EOF
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
cp "$t/bin/cargo-nextest" "$t/bin/cargo-machete"
cp "$t/bin/cargo-nextest" "$t/bin/zig"
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

repo="$t/repo"
mkdir -p "$repo/scripts"
cp "$here/../gate" "$repo/scripts/gate"
cp -R "$here/../lib" "$repo/scripts/lib"
git init -q "$repo"
(cd "$repo" && git add -A && git -c user.name=t -c user.email=t@t.invalid commit -qm gate)
cd "$repo"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }

: >"$STUB_LOG"
set +e; scripts/gate test >"$t/gate.out" 2>&1; rc=$?; set -e
[[ $rc == 0 ]] && ok "gate test passes with the stub toolchain" || bad "gate test exit $rc" "$t/gate.out"
grep -qx -- "test -p arc-host --locked --doc" "$STUB_LOG" &&
  ok "D26: arc-host is doctested alone, with no features and no --workspace" || bad "D26: no featureless arc-host doctest" "$STUB_LOG"
grep -qx -- "test --workspace --all-features --locked --doc" "$STUB_LOG" &&
  ok "the workspace doctests still run with all features" || bad "workspace doctests" "$STUB_LOG"
exit "$fail"
