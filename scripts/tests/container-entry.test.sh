#!/usr/bin/env bash
# Tests for container/entry.sh (M5/02 D3, B7, C3), run on the host under `sh` with a fake
# cargo and temporary directories: the source frame is read exactly (short frame, oversize
# length, malformed header, trailing bytes), the reply frame for success and for a compiler
# failure, the OOM count, stdin close after the frame ends the run, and nothing but the reply
# reaches stdout. Run: scripts/tests/container-entry.test.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
entry="$here/../../container/entry.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }

# A fake install: $root/toolchain/bin/cargo records its arguments and the source it was given,
# then behaves as $tmp/mode says (ok: writes a wasm; fail: compiler error; slow: sleeps).
setup() {
  rm -rf "$tmp/root" "$tmp/scratch" "$tmp/cgroup" "$tmp/out" "$tmp/err" "$tmp/args" "$tmp/seen"
  mkdir -p "$tmp/root/toolchain/bin" "$tmp/root/guests/template/src" "$tmp/root/wit" \
    "$tmp/scratch" "$tmp/cgroup"
  echo "[package]" >"$tmp/root/guests/template/Cargo.toml"
  echo "oom_kill ${1:-0}" >"$tmp/cgroup/memory.events"
  cat >"$tmp/root/toolchain/bin/cargo" <<EOF
#!/bin/sh
printf '%s\n' "\$@" >"$tmp/args"
cp "$tmp/scratch/work/guests/template/src/generated.rs" "$tmp/seen"
case \$(cat "$tmp/mode") in
  ok) out="\$CARGO_TARGET_DIR/wasm32-wasip2/release"; mkdir -p "\$out"
      printf '\000asmWASM' >"\$out/cache_fn.wasm"; echo "compiling" ;;
  fail) echo "error[E0308]: mismatched types"; echo "on stderr" >&2; exit 101 ;;
  slow) exec sleep 30 ;;
esac
EOF
  chmod +x "$tmp/root/toolchain/bin/cargo"
}

# run MODE MAX [keep-open-seconds] < frame: the entry under sh, stdout and stderr captured.
run_entry() {
  echo "$1" >"$tmp/mode"
  local keep="${3:-1}" rc=0
  # A subshell, so the shell's "Killed" notice for the pipeline does not clutter the output.
  ({ cat; sleep "$keep"; } | env -i PATH="/usr/bin:/bin" ARC_ENTRY_ROOT="$tmp/root" \
    ARC_ENTRY_SCRATCH="$tmp/scratch" ARC_ENTRY_CGROUP="$tmp/cgroup" \
    sh "$entry" build "$2" >"$tmp/out" 2>"$tmp/err") 2>/dev/null || rc=$?
  echo "$rc"
}

src='pub fn run() -> Result<(), String> { Ok(()) }'
frame() { printf 'ARC-SOURCE %s\n%s' "${#1}" "$1"; }

# Success: the reply header and exactly the wasm bytes; the source reached cargo unchanged.
setup 0
rc=$(frame "$src" | run_entry ok 100000)
expected="$(printf 'ARC-REPLY ok 0 8\n\000asmWASM' | od -c)"
[ "$rc" = 0 ] && [ "$(od -c <"$tmp/out")" = "$expected" ] && ok "success reply frame" ||
  { bad "success reply frame (rc $rc)"; od -c "$tmp/out" | head; cat "$tmp/err"; }
[ "$(cat "$tmp/seen")" = "$src" ] && ok "source written exactly" || bad "source written exactly"
grep -qx -- '--locked' "$tmp/args" && grep -qx -- '--offline' "$tmp/args" &&
  grep -qx -- 'source.crates-io.replace-with="arc-vendor"' "$tmp/args" &&
  ok "cargo offline, locked, vendored" || bad "cargo offline, locked, vendored"
grep -q compiling "$tmp/err" && ! grep -q compiling "$tmp/out" && ok "cargo stdout goes to stderr" ||
  bad "cargo stdout goes to stderr"

# A compiler failure: a failed reply with no bytes; the log on stderr only.
setup 0
rc=$(frame "$src" | run_entry fail 100000)
[ "$rc" = 0 ] && [ "$(cat "$tmp/out")" = "ARC-REPLY failed 0 0" ] && ok "failure reply frame" ||
  { bad "failure reply frame (rc $rc)"; cat "$tmp/out"; }
grep -q 'E0308' "$tmp/err" && grep -q 'on stderr' "$tmp/err" && ok "compiler log on stderr" ||
  bad "compiler log on stderr"

# The container's OOM kill count is reported (the host decides, B8).
setup 2
rc=$(frame "$src" | run_entry fail 100000)
[ "$(cat "$tmp/out")" = "ARC-REPLY failed 2 0" ] && ok "oom count in the reply" || bad "oom count"
setup 0
rm "$tmp/cgroup/memory.events"
rc=$(frame "$src" | run_entry ok 100000)
head -1 "$tmp/out" | grep -qx 'ARC-REPLY ok unknown 8' && ok "unreadable oom count is unknown" ||
  bad "unreadable oom count"

# Refused frames: no cargo run, nothing on stdout, a non-zero exit.
refused() { # name rc
  if [ "$2" != 0 ] && [ ! -s "$tmp/out" ] && [ ! -e "$tmp/args" ]; then ok "$1"
  else bad "$1 (rc $2)"; cat "$tmp/out"; fi
}
setup 0
refused "short frame" "$(printf 'ARC-SOURCE 100\nabc' | run_entry ok 100000 0)"
setup 0
refused "length over the cap" "$(frame "$src" | run_entry ok 10)"
setup 0
refused "huge length" "$(printf 'ARC-SOURCE 99999999999999999999\nx' | run_entry ok 100000)"
for header in 'ARC-SOURCE' 'ARC-SOURCE -1' 'ARC-SOURCE 1x' 'XRC-SOURCE 3' 'ARC-SOURCE  3' ''; do
  setup 0
  refused "malformed header '$header'" "$(printf '%s\nabc' "$header" | run_entry ok 100000)"
done

# stdin closed after the frame, or a byte after it, ends a running build at once, no reply.
for case in close trailing; do
  setup 0
  start=$(date +%s)
  if [ "$case" = close ]; then
    rc=$(frame "$src" | run_entry slow 100000 1)
  else
    rc=$({ frame "$src"; printf 'X'; } | run_entry slow 100000 0)
  fi
  took=$(($(date +%s) - start))
  if [ "$rc" != 0 ] && [ ! -s "$tmp/out" ] && [ "$took" -lt 10 ] &&
    { [ "$case" = trailing ] || [ -e "$tmp/args" ]; }; then
    ok "stdin $case ends the run ($took s)"
  else bad "stdin $case ends the run (rc $rc, $took s)"; cat "$tmp/out"; fi
done

# The probe reports one fact per line and ends with `end`.
mkdir -p "$tmp/cgroup"
for f in memory.max memory.swap.max pids.max cpu.max; do echo 1 >"$tmp/cgroup/$f"; done
out=$(env -i PATH="/usr/bin:/bin" ARC_ENTRY_CGROUP="$tmp/cgroup" sh "$entry" probe 2>/dev/null || true)
echo "$out" | grep -q '^uid [0-9]' && echo "$out" | grep -qx 'memory.max 1' &&
  [ "$(echo "$out" | tail -1)" = end ] && ok "probe lines" || { bad "probe lines"; echo "$out"; }

# Usage errors.
rc=0; sh "$entry" frobnicate >/dev/null 2>&1 </dev/null || rc=$?
[ "$rc" = 2 ] && ok "unknown mode is a usage error" || bad "unknown mode (rc $rc)"
exit "$fail"
