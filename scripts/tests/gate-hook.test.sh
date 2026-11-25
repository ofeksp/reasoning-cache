#!/usr/bin/env bash
# Tests for the implementer SubagentStop hook (.claude/hooks/gate-hook.sh) and the pre-push hook
# (scripts/pre-push-gate) after slice tooling/01 (A11, A12): the stop hook never runs the gate, it
# checks the pass stamp; the pre-push hook still skips on a stamp and otherwise queues for a slot.
# The pre-push rules per pushed ref (tooling/04 A2) are in pre-push-hook.test.sh.
# Run: scripts/tests/gate-hook.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
pids=()
cleanup() {
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done; wait 2>/dev/null || true
  rm -rf "$t"
}
trap cleanup EXIT
unset CI CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS RUSTFLAGS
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
# pp <out> [env...]: scripts/pre-push-gate as git's hook runs it (tooling/04 A2) for a push of HEAD
# as a new branch (no origin/main here, so it needs gate test); sets $rc.
pp() {
  local out="$1"; shift
  : >"$STUB_LOG"
  set +e
  printf 'refs/heads/main %s refs/heads/main %s\n' "$(git rev-parse HEAD)" 0000000000000000000000000000000000000000 |
    env PRE_PUSH_GATE_HOOK=native "$@" scripts/pre-push-gate origin "$t/no-origin" >"$t/$out" 2>&1
  rc=$?; set -e
}
# The exact line that announces a skip: "not skipping" or another word must never satisfy it
# (tooling/04 A3).
skipped() { grep -q '^\[pre-push-gate\] refs/heads/main: skipping gate test: it already passed on tree ' "$t/$1"; }
stamp
pp pp.out
[[ $rc == 0 && -z "$(builds)" ]] && skipped pp.out && ok "pre-push: stamp skip still works" || bad "pre-push skip: exit $rc" "$t/pp.out"

# --- A12: a stamp of a dirty working tree does not skip pushing HEAD (working tree != pushed tree);
#     tooling/04 A2: the push is refused (gate test cannot run on a tree that is not the pushed one).
cp .gitignore "$t/gi.bak"; echo dirty >>.gitignore
stamp
pp pp4.out
[[ $rc != 0 ]] && ! skipped pp4.out && [[ -z "$(builds)" ]] && grep -q "push refused" "$t/pp4.out" &&
  ok "pre-push: a stamp of a dirty tree does not skip the pushed commit (refused)" || bad "pre-push dirty-tree stamp (exit $rc)" "$t/pp4.out"
cp "$t/gi.bak" .gitignore

# --- ...and otherwise runs gate test through the slot queue.
rm -rf target/gate-stamp
mkdir -p "$XDG_CACHE_HOME/reasoning-cache/gate-slots"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 30' "$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1" &
pids+=("$!")
i=0; while [[ ! -e "$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1.raw" ]] && ((i++ < 100)); do sleep 0.05; done
: >"$STUB_LOG"
pp pp2.out GATE_SLOT_WAIT=0
[[ $rc != 0 && -z "$(builds)" ]] && grep -qi busy "$t/pp2.out" && ok "pre-push: without a stamp, gate test queues for a slot" ||
  bad "pre-push queue: exit $rc" "$t/pp2.out"
killq "${pids[@]}"
: >"$STUB_LOG"
pp pp3.out
[[ $rc == 0 ]] && grep -q "^nextest run" "$STUB_LOG" && ! skipped pp3.out && ok "pre-push: without a stamp, runs gate test" || bad "pre-push run: exit $rc" "$t/pp3.out"

exit "$fail"
