#!/usr/bin/env bash
# Tests for the implementer SubagentStop hook (.claude/hooks/gate-hook.sh) and the pre-push hook
# (scripts/pre-push-gate) after slice tooling/01 (A11, A12): the stop hook never runs the gate, it
# checks the pass stamp; the pre-push hook still skips on a stamp and otherwise queues for a slot.
# Run: scripts/tests/gate-hook.test.sh
set -euo pipefail
# Under a git hook git exports GIT_DIR etc.; clear them so the throwaway repos below are the ones
# git acts on, never the real repository (A14).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
pids=()
cleanup() {
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done; wait 2>/dev/null || true
  rm -rf "$t"
}
trap cleanup EXIT
unset CI GATE_SLOT_HELD GATE_SLOT_OWNER CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR GATE_SLOT_WAIT GATE_NO_STAMP \
  GATE_PR_TARGET_DIR RUSTFLAGS GATE_POLL_INTERVAL GATE_REPORT_INTERVAL PRE_COMMIT_TO_REF
# Hermetic against an enclosing gate, gate-pr, merge-pr or pre-push hook (tooling/03 r4): none of
# their knobs (GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_*) or build redirections reach the
# throwaway gates below; what this test needs, it sets itself.
unset $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') CARGO_INCREMENTAL \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 STUB_LOG="$t/cargo.log"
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
mkdir -p "$repo/scripts" "$repo/.claude/hooks"
cp "$here/../gate" "$here/../pre-push-gate" "$repo/scripts/"
cp -R "$here/../lib" "$repo/scripts/lib"
cp "$here/../../.claude/hooks/gate-hook.sh" "$repo/.claude/hooks/"
printf 'target/\n' >"$repo/.gitignore"
git -C "$repo" init -q
git -C "$repo" add -A
git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qm init
cd "$repo"

fail=0
killq() { kill -9 "$@" 2>/dev/null || true; wait "$@" 2>/dev/null || true; } # kill, without job noise
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
hook() { # json -> rc, $t/hook.err
  : >"$STUB_LOG"
  set +e; printf '%s' "$1" | (cd / && bash "$repo/.claude/hooks/gate-hook.sh" test) >"$t/hook.out" 2>"$t/hook.err"; rc=$?; set -e
}
builds() { grep -v '^-V$' "$STUB_LOG" || true; }
stamp() { mkdir -p target/gate-stamp && scripts/gate --stamp-key >target/gate-stamp/test; }

# --- A11: no stamp -> block (exit 2) with the run-in-background message, no gate run.
hook "{\"cwd\": \"$repo\", \"stop_hook_active\": false}"
[[ $rc == 2 && -z "$(builds)" ]] && grep -q "scripts/gate test" "$t/hook.err" && grep -qi background "$t/hook.err" &&
  grep -qi "stop again" "$t/hook.err" && ok "no stamp: blocks with the background-run message, runs no gate" ||
  bad "no stamp: exit $rc, builds: $(builds)" "$t/hook.err"

# --- A11: a matching stamp passes without running the gate.
stamp
hook "{\"cwd\": \"$repo\"}"
[[ $rc == 0 && -z "$(builds)" ]] && ok "matching stamp: passes without running the gate" || bad "matching stamp: exit $rc, builds: $(builds)" "$t/hook.err"

# --- A11: a stale stamp (the tree changed since) blocks.
echo change >>.gitignore
hook "{\"cwd\": \"$repo\"}"
[[ $rc == 2 && -z "$(builds)" ]] && ok "stale stamp: blocks" || bad "stale stamp: exit $rc" "$t/hook.err"

# --- A11: a payload whose cwd is missing or not a directory blocks (never falls back to the
#     hook's own directory, which may be another tree with a stamp).
hook '{"stop_hook_active": false}'
[[ $rc == 2 ]] && grep -q "cwd" "$t/hook.err" && ok "no cwd in the payload: blocks" || bad "no cwd: exit $rc" "$t/hook.err"
hook "{\"cwd\": \"$t/no-such-dir\"}"
[[ $rc == 2 ]] && ok "cwd not a directory: blocks" || bad "cwd not a directory: exit $rc" "$t/hook.err"
# A cwd containing a comma is read whole: the repo reached through a symlink named "a,b" passes.
git checkout -q .gitignore; stamp; ln -s "$repo" "$t/a,b"
hook "{\"cwd\": \"$t/a,b\", \"stop_hook_active\": false}"
[[ $rc == 0 ]] && ok "cwd with a comma: read whole" || bad "cwd with a comma: exit $rc" "$t/hook.err"
echo change >>.gitignore

# --- A11: the loop guard lets a second stop through.
hook "{\"cwd\": \"$repo\", \"stop_hook_active\": true}"
[[ $rc == 0 && -z "$(builds)" ]] && ok "stop_hook_active: let through" || bad "stop_hook_active: exit $rc" "$t/hook.err"
git checkout -q .gitignore

# --- A12: pre-push skips on a matching stamp of the pushed tree...
stamp
: >"$STUB_LOG"
set +e; scripts/pre-push-gate >"$t/pp.out" 2>&1; rc=$?; set -e
[[ $rc == 0 && -z "$(builds)" ]] && grep -q skipping "$t/pp.out" && ok "pre-push: stamp skip still works" || bad "pre-push skip: exit $rc" "$t/pp.out"

# --- A12: a stamp of a dirty working tree does not skip pushing HEAD (working tree != pushed tree).
cp .gitignore "$t/gi.bak"; echo dirty >>.gitignore
stamp; : >"$STUB_LOG"
set +e; scripts/pre-push-gate >"$t/pp4.out" 2>&1; rc=$?; set -e
[[ $rc == 0 ]] && ! grep -q skipping "$t/pp4.out" && grep -q "^nextest run" "$STUB_LOG" &&
  ok "pre-push: stamp of a dirty tree does not skip the pushed commit" || bad "pre-push dirty-tree stamp skipped (exit $rc)" "$t/pp4.out"
cp "$t/gi.bak" .gitignore

# --- ...and otherwise runs gate test through the slot queue.
rm -rf target/gate-stamp
mkdir -p "$XDG_CACHE_HOME/reasoning-cache/gate-slots"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 30' "$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1" &
pids+=("$!")
i=0; while [[ ! -e "$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1.raw" ]] && ((i++ < 100)); do sleep 0.05; done
: >"$STUB_LOG"
set +e; GATE_SLOT_WAIT=0 scripts/pre-push-gate >"$t/pp2.out" 2>&1; rc=$?; set -e
[[ $rc != 0 && -z "$(builds)" ]] && grep -qi busy "$t/pp2.out" && ok "pre-push: without a stamp, gate test queues for a slot" ||
  bad "pre-push queue: exit $rc" "$t/pp2.out"
killq "${pids[@]}"
: >"$STUB_LOG"
set +e; scripts/pre-push-gate >"$t/pp3.out" 2>&1; rc=$?; set -e
[[ $rc == 0 ]] && grep -q "^nextest run" "$STUB_LOG" && ok "pre-push: without a stamp, runs gate test" || bad "pre-push run: exit $rc" "$t/pp3.out"

exit "$fail"
