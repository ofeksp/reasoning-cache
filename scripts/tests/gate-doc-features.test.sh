#!/usr/bin/env bash
# Tests for the doctest step of scripts/gate (slice tooling/02, B8): one doctest run with every
# workspace feature except arc-host/test-support (D26 stays checked: arc-host is built without
# its fakes) and no second `-p arc-host` build, which compiled wasmtime and cranelift again. Stub
# cargo whose `cargo metadata` describes a small workspace; the gate runs in a throwaway repo.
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
  GATE_PR_TARGET_DIR RUSTFLAGS GATE_POLL_INTERVAL GATE_REPORT_INTERVAL STUB_METADATA
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export STUB_LOG="$t/cargo.log"
mkdir -p "$HOME" "$TMPDIR" "$t/bin"
# Stub cargo: logs its arguments; `cargo metadata` prints $STUB_METADATA (fails when it is "fail").
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"$STUB_LOG"
[[ "${1:-}" == -V ]] && echo "cargo 0.0.0 (stub)"
if [[ "${1:-}" == metadata ]]; then
  [[ "$STUB_METADATA" == fail ]] && exit 101
  printf '%s\n' "$STUB_METADATA"
fi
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

export STUB_METADATA='{"packages":[
  {"name":"arc-llm","features":{"test-support":[]}},
  {"name":"arc-host","features":{"llm":["dep:arc-llm"],"test-support":[]}},
  {"name":"arc-embed","features":{"default":[],"onnx":["dep:ort"]}},
  {"name":"arc-core","features":{}}]}'
: >"$STUB_LOG"
set +e; scripts/gate test >"$t/gate.out" 2>&1; rc=$?; set -e
docs="$(grep -- '--doc' "$STUB_LOG" || true)"
[[ $rc == 0 && "$docs" == "test --workspace --features arc-embed/onnx,arc-host/llm,arc-llm/test-support --locked --doc" ]] &&
  ok "B8: one doctest run, every feature but arc-host/test-support (and default)" || bad "B8: exit $rc, doctest calls: $docs" "$t/gate.out"
! grep -q -- "-p arc-host" "$STUB_LOG" && ok "B8: no separate arc-host build without features" || bad "B8: -p arc-host still run" "$STUB_LOG"
grep -q "^nextest run --workspace --all-features" "$STUB_LOG" && ok "B8: the tests still run with all features" || bad "B8: nextest call" "$STUB_LOG"

export STUB_METADATA=fail
: >"$STUB_LOG"
set +e; scripts/gate test >"$t/gate2.out" 2>&1; rc=$?; set -e
[[ $rc != 0 ]] && ! grep -q -- "--doc" "$STUB_LOG" && ok "B8: the gate fails when the features cannot be listed" ||
  bad "B8: metadata failure, exit $rc" "$t/gate2.out"

exit "$fail"
