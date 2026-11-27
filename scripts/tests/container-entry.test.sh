#!/usr/bin/env bash
# gate-weight: 20
# Tests for container/entry.sh (M5/02 D3, A8, B7, B8, C3), run on the host under `sh` with a
# fake cargo and temporary directories (fake /proc, /sys and cgroup files for the probe): the
# source frame is read exactly (short frame, at and over the cap, malformed header, trailing
# bytes), cargo's argv and environment are the host build's (golden), the reply frames (ok,
# failed, missing artifact, OOM count), stdin close after the frame ends the run, only the
# reply reaches stdout, no process the script did not start is signalled, and every probe fact
# comes from the files it reads. Run: scripts/tests/container-entry.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
entry="$here/../../container/entry.sh"
tmp="$(mktemp -d)"
sibling=
trap 'kill "$sibling" 2>/dev/null; rm -rf "$tmp"' EXIT
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }
AS=4194304
# Hosts that refuse `ulimit -v` (macOS) run the entry with its test-only skip.
skip_as=
sh -c "ulimit -v $AS" 2>/dev/null || skip_as=1

# A fake install: $root/toolchain/bin/cargo records its argv, environment, RLIMIT_AS and the
# source it was given, then behaves as $tmp/mode says (ok: writes a wasm; fail: compiler
# error; missing: succeeds without a wasm; slow: sleeps).
setup() {
  rm -rf "$tmp/root" "$tmp/scratch" "$tmp/cgroup" "$tmp/out" "$tmp/err" "$tmp/args" "$tmp/env" \
    "$tmp/as" "$tmp/seen"
  mkdir -p "$tmp/root/toolchain/bin" "$tmp/root/guests/template/src" "$tmp/root/wit" \
    "$tmp/scratch" "$tmp/cgroup"
  echo "[package]" >"$tmp/root/guests/template/Cargo.toml"
  echo "oom_kill ${1:-0}" >"$tmp/cgroup/memory.events"
  cat >"$tmp/root/toolchain/bin/cargo" <<EOF
#!/bin/sh
printf '%s\n' "\$@" >"$tmp/args"
env | sort >"$tmp/env"
ulimit -v >"$tmp/as"
pwd >>"$tmp/env"
cp "$tmp/scratch/work/guests/template/src/generated.rs" "$tmp/seen"
case \$(cat "$tmp/mode") in
  ok) out="\$CARGO_TARGET_DIR/wasm32-wasip2/release"; mkdir -p "\$out"
      printf '\000asmWASM' >"\$out/cache_fn.wasm"; echo "compiling" ;;
  fail) echo "error[E0308]: mismatched types"; echo "on stderr" >&2; exit 101 ;;
  missing) echo "finished" ;;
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
    ARC_ENTRY_SCRATCH="$tmp/scratch" ARC_ENTRY_CGROUP="$tmp/cgroup" PLANTED=SENTINEL \
    ${skip_as:+ARC_ENTRY_SKIP_AS=1} sh "$entry" build "$2" "$AS" >"$tmp/out" 2>"$tmp/err") \
    2>/dev/null || rc=$?
  echo "$rc"
}

src='pub fn run() -> Result<(), String> { Ok(()) }'
frame() { printf 'ARC-SOURCE %s\n%s' "${#1}" "$1"; }

# A process of the same user the script did not start: it must survive every run (the entry
# never broadcasts a signal).
sleep 300 &
sibling=$!
disown "$sibling" 2>/dev/null || true

# Success: the reply header and exactly the wasm bytes; the source reached cargo unchanged; a
# source of exactly the cap is accepted.
setup 0
rc=$(frame "$src" | run_entry ok "${#src}")
expected="$(printf 'ARC-REPLY ok 0 8\n\000asmWASM' | od -c)"
[ "$rc" = 0 ] && [ "$(od -c <"$tmp/out")" = "$expected" ] && ok "success reply frame (source at the cap)" ||
  { bad "success reply frame (rc $rc)"; od -c "$tmp/out" | head; cat "$tmp/err"; }
[ "$(cat "$tmp/seen")" = "$src" ] && ok "source written exactly" || bad "source written exactly"
golden_args="build
--release
--locked
--offline
--target
wasm32-wasip2
-p
cache-fn
--manifest-path
$tmp/scratch/work/guests/template/Cargo.toml
--config
build.rustc-wrapper=\"\"
--config
build.rustc-workspace-wrapper=\"\"
--config
build.rustflags=[]
--config
target.wasm32-wasip2.linker=\"$tmp/root/wasm-component-ld\"
--config
source.crates-io.replace-with=\"arc-vendor\"
--config
source.arc-vendor.directory=\"$tmp/root/vendor\""
[ "$(cat "$tmp/args")" = "$golden_args" ] && ok "cargo argv is the host build's (golden)" ||
  { bad "cargo argv"; diff <(echo "$golden_args") "$tmp/args"; }
golden_env="CARGO_BUILD_BUILD_DIR=$tmp/scratch/target
CARGO_ENCODED_RUSTFLAGS=--remap-path-prefix=$tmp/scratch/work=/build
CARGO_HOME=$tmp/scratch/cargo-home
CARGO_TARGET_DIR=$tmp/scratch/target
PATH=$tmp/root/toolchain/bin:/usr/bin:/bin
RUSTC=$tmp/root/toolchain/bin/rustc
RUSTC_WORKSPACE_WRAPPER=
RUSTC_WRAPPER=
/"
# The shell running the fake may add its own bookkeeping (PWD, SHLVL, _); nothing else.
got_env="$(grep -v -E '^(PWD|OLDPWD|SHLVL|_)=' "$tmp/env")"
[ "$got_env" = "$golden_env" ] && ok "cargo env is exactly the fixed list, cwd /" ||
  { bad "cargo env"; diff <(echo "$golden_env") <(echo "$got_env"); }
if [ -z "$skip_as" ]; then
  [ "$(cat "$tmp/as")" = "$AS" ] && ok "cargo runs under RLIMIT_AS" || bad "RLIMIT_AS $(cat "$tmp/as")"
else
  echo "skip RLIMIT_AS check (this host refuses ulimit -v)"
fi
grep -q compiling "$tmp/err" && ! grep -q compiling "$tmp/out" && ok "cargo stdout goes to stderr" ||
  bad "cargo stdout goes to stderr"

# A compiler failure: a failed reply with no bytes; the log on stderr only.
setup 0
rc=$(frame "$src" | run_entry fail 100000)
[ "$rc" = 0 ] && [ "$(cat "$tmp/out")" = "ARC-REPLY failed 0 0" ] && ok "failure reply frame" ||
  { bad "failure reply frame (rc $rc)"; cat "$tmp/out"; }
grep -q 'E0308' "$tmp/err" && grep -q 'on stderr' "$tmp/err" && ok "compiler log on stderr" ||
  bad "compiler log on stderr"

# cargo succeeds without the component: `missing`, not a compiler failure.
setup 0
rc=$(frame "$src" | run_entry missing 100000)
[ "$(cat "$tmp/out")" = "ARC-REPLY missing 0 0" ] && ok "success without the wasm is missing" ||
  { bad "missing artifact (rc $rc)"; cat "$tmp/out"; }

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
refused "length one over the cap" "$(frame "$src" | run_entry ok "$((${#src} - 1))")"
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
kill -0 "$sibling" 2>/dev/null && ok "a process the entry did not start survives every run" ||
  bad "the entry killed a process it did not start"

# Usage errors.
for args in "frobnicate" "build 10" "build 10 x" "probe" "probe 1x"; do
  rc=0; sh "$entry" $args >/dev/null 2>&1 </dev/null || rc=$?
  [ "$rc" = 2 ] && ok "usage error: $args" || bad "usage error: $args (rc $rc)"
done

# ---- probe: every fact comes from the (fake) kernel files ----------------------------------
fake_probe_env() { # a fake /proc, /sys and cgroup of a correctly isolated container
  rm -rf "$tmp/proc" "$tmp/sys" "$tmp/cg"
  mkdir -p "$tmp/proc/self" "$tmp/proc/1" "$tmp/sys/class/net/lo" "$tmp/cg"
  printf '%s\n' \
    '600 500 0:80 / / ro,relatime master:1 - overlay overlay ro,lowerdir=x' \
    '601 600 0:81 / /proc rw,nosuid - proc proc rw' \
    '602 600 0:82 / /scratch rw,nosuid,nodev - tmpfs tmpfs rw,size=1k' \
    '603 600 0:83 / /etc/hosts ro - ext4 /dev/vda1 rw' >"$tmp/proc/self/mountinfo"
  printf 'MemTotal: 1 kB\nSwapTotal:       0 kB\n' >"$tmp/proc/meminfo"
  printf '%s\n' 'Limit                     Soft Limit           Hard Limit           Units' \
    'Max cpu time              240                  245                  seconds' \
    'Max file size             536870912            536870912            bytes' \
    'Max core file size        0                    0                    bytes' \
    'Max address space         8589934592           8589934592           bytes' >"$tmp/proc/self/limits"
  printf 'PATH=/usr/bin\0HOME=/nonexistent\0HOSTNAME=x\0' >"$tmp/proc/1/environ"
  echo 6442450944 >"$tmp/cg/memory.max"
  echo 0 >"$tmp/cg/memory.swap.max"
  echo 512 >"$tmp/cg/pids.max"
  echo "400000 100000" >"$tmp/cg/cpu.max"
}
probe() {
  env -i PATH=/usr/bin:/bin ARC_ENTRY_PROC="$tmp/proc" ARC_ENTRY_SYS="$tmp/sys" \
    ARC_ENTRY_CGROUP="$tmp/cg" ${skip_as:+ARC_ENTRY_SKIP_AS=1} sh "$entry" probe "$AS" 2>/dev/null || true
}
has() { # name line...
  local name="$1" out; shift
  out="$(probe)"
  for line in "$@"; do
    printf '%s\n' "$out" | grep -qxF -- "$line" || { bad "$name: missing '$line'"; printf '%s\n' "$out"; return; }
  done
  ok "$name"
}
lacks() { # name line
  printf '%s\n' "$(probe)" | grep -qxF -- "$2" && bad "$1: has '$2'" || ok "$1"
}
fake_probe_env
has "probe reports the files' facts" "uid $(id -u)" "net lo" "rootfs ro" "mount /" "mount /proc" \
  "mount /scratch" "mount /etc/hosts" "memory.max 6442450944" "memory.swap.max 0" "pids.max 512" \
  "cpu.max 400000 100000" "swaptotal 0" "rlimit cpu 240 245" "rlimit fsize 536870912 536870912" \
  "rlimit as 8589934592 8589934592" "rlimit core 0 0" "env PATH" "env HOME" "env HOSTNAME" "env-ok" "end"
sed -i.bak 's#/ / ro,relatime#/ / rw,relatime#' "$tmp/proc/self/mountinfo"
has "a read-write root mount is reported rw" "rootfs rw"
echo '700 600 0:90 / /run/secrets ro - tmpfs tmpfs ro' >>"$tmp/proc/self/mountinfo"
has "every mount point is listed" "mount /run/secrets"
rm "$tmp/proc/self/mountinfo"
lacks "no mount table: no rootfs fact" "rootfs ro"
fake_probe_env
rm "$tmp/cg/pids.max"
has "an unreadable cgroup file is missing" "pids.max missing"
rm "$tmp/proc/1/environ"
lacks "an unreadable environment: no env-ok" "env-ok"
fake_probe_env
mkdir "$tmp/sys/class/net/eth0"
has "every interface is listed" "net eth0 lo"
exit "$fail"
