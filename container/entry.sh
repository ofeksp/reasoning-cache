#!/bin/sh
# In-image entry of the container build environment (D60, M5/02). POSIX sh. It runs as the
# child of `timeout -s KILL <deadline>`, which is PID 1 of the container: other processes of
# the container cannot kill or stop PID 1 with a signal (they can only end the run early), and
# when PID 1 exits the kernel ends every process of the container. So the deadline holds, and
# this script never signals anything but the processes it started itself.
#
#   entry.sh build MAX_SOURCE_BYTES AS_KIB   read one source frame from stdin, compile, reply
#   entry.sh probe AS_KIB                    report the isolation in force (A8), one fact a line
#
# AS_KIB is RLIMIT_AS (`ulimit -v`, KiB) for cargo and every process it starts: the engines'
# `--ulimit` cannot set it. Source frame (stdin): "ARC-SOURCE <len>\n" then exactly <len>
# bytes. The host keeps stdin open for the rest of the run: its close (the client is gone) or
# any byte after the frame ends the run with no reply.
# Reply (stdout, nothing else is written there): "ARC-REPLY <ok|failed|missing> <oom_kills>
# <len>\n" then <len> bytes of .wasm (0 unless ok). `missing`: cargo succeeded without the
# component. <oom_kills> is `unknown` if the cgroup's memory.events cannot be read. The
# compiler log goes to stderr only.
# Paths can be moved for the host test (scripts/tests/container-entry.test.sh); the container
# environment never sets these variables (the probe refuses any name outside a fixed list).
set -u
root=${ARC_ENTRY_ROOT:-/opt/arc}
scratch=${ARC_ENTRY_SCRATCH:-/scratch}
cgroup=${ARC_ENTRY_CGROUP:-/sys/fs/cgroup}
proc=${ARC_ENTRY_PROC:-/proc}
sys=${ARC_ENTRY_SYS:-/sys}
toolchain=$root/toolchain

kib() { case $1 in '' | *[!0-9]*) exit 2 ;; esac; }

# RLIMIT_AS for this shell and what it starts. ARC_ENTRY_SKIP_AS=1 is for the host test only,
# on hosts that refuse `ulimit -v` (macOS); in the container the probe reports the limit that
# is in force from /proc/self/limits, and a variable outside the fixed list is a refusal.
set_as() { [ "${ARC_ENTRY_SKIP_AS:-}" = 1 ] || ulimit -v "$as_kib"; }

compile() {
  work=$scratch/work
  set_as || exit 3
  exec env -i PATH="$toolchain/bin:/usr/bin:/bin" CARGO_HOME="$scratch/cargo-home" \
    RUSTC="$toolchain/bin/rustc" RUSTC_WRAPPER= RUSTC_WORKSPACE_WRAPPER= \
    CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$work=/build" \
    CARGO_TARGET_DIR="$scratch/target" CARGO_BUILD_BUILD_DIR="$scratch/target" \
    "$toolchain/bin/cargo" build --release --locked --offline --target wasm32-wasip2 \
    -p cache-fn --manifest-path "$work/guests/template/Cargo.toml" \
    --config 'build.rustc-wrapper=""' --config 'build.rustc-workspace-wrapper=""' \
    --config 'build.rustflags=[]' \
    --config "target.wasm32-wasip2.linker=\"$root/wasm-component-ld\"" \
    --config 'source.crates-io.replace-with="arc-vendor"' \
    --config "source.arc-vendor.directory=\"$root/vendor\""
}

build() {
  max=$1
  IFS= read -r header || exit 3
  case $header in "ARC-SOURCE "*) len=${header#ARC-SOURCE } ;; *) exit 3 ;; esac
  case $len in '' | *[!0-9]*) exit 3 ;; esac
  [ "${#len}" -le 9 ] && [ "$len" -le "$max" ] || exit 3
  work=$scratch/work
  mkdir -p "$work" "$scratch/cargo-home" "$scratch/target" || exit 3
  cp -R "$root/guests" "$root/wit" "$work/" || exit 3
  src=$work/guests/template/src/generated.rs
  dd bs=1 count="$len" of="$src" 2>/dev/null
  [ "$(wc -c <"$src" | tr -d ' ')" = "$len" ] || exit 3
  cd / || exit 3
  exec 3<&0
  (compile) </dev/null 3<&- 1>&2 &
  cpid=$!
  # stdin closed or a byte after the frame: end the run (C3). Only cargo and this script are
  # killed; PID 1 then exits and the kernel ends the rest of the container.
  (dd bs=1 count=1 <&3 >/dev/null 2>&1; kill -s KILL "$cpid" "$$" 2>/dev/null) 1>&- 2>&- &
  wpid=$!
  exec 3<&-
  wait "$cpid"
  rc=$?
  kill -s KILL "$wpid" 2>/dev/null
  oom=$(sed -n 's/^oom_kill \([0-9][0-9]*\)$/\1/p' "$cgroup/memory.events" 2>/dev/null)
  [ -n "$oom" ] || oom=unknown
  wasm=$scratch/target/wasm32-wasip2/release/cache_fn.wasm
  if [ "$rc" -ne 0 ]; then
    printf 'ARC-REPLY failed %s 0\n' "$oom"
  elif [ -f "$wasm" ]; then
    printf 'ARC-REPLY ok %s %s\n' "$oom" "$(wc -c <"$wasm" | tr -d ' ')"
    cat "$wasm"
  else
    printf 'ARC-REPLY missing %s 0\n' "$oom"
  fi
}

# Every fact comes from the kernel's view of this container; a fact that cannot be read is
# left out (or reported as `missing`), and the host refuses a report without it.
probe() {
  set_as || exit 3
  uid=$(id -u) && echo "uid $uid"
  nets=
  for n in "$sys"/class/net/*; do [ -e "$n" ] && nets="$nets ${n##*/}"; done
  echo "net${nets}"
  awk '$5 == "/" { n = split($6, o, ","); r = "rw"; for (i = 1; i <= n; i++) if (o[i] == "ro") r = "ro"; print "rootfs " r }
       { print "mount " $5 }' "$proc/self/mountinfo"
  for f in memory.max memory.swap.max pids.max cpu.max; do
    v=$(cat "$cgroup/$f" 2>/dev/null) || v=missing
    echo "$f $v"
  done
  echo "swaptotal $(sed -n 's/^SwapTotal: *\([0-9]*\) kB$/\1/p' "$proc/meminfo" 2>/dev/null)"
  awk '/^Max cpu time / { print "rlimit cpu", $4, $5 }
       /^Max file size / { print "rlimit fsize", $4, $5 }
       /^Max address space / { print "rlimit as", $4, $5 }
       /^Max core file size / { print "rlimit core", $5, $6 }' "$proc/self/limits"
  if names=$(tr '\000' '\n' <"$proc/1/environ"); then
    printf '%s\n' "$names" | sed '/^$/d; s/=.*//; s/^/env /'
    echo "env-ok"
  fi
  echo "end"
}

case ${1:-} in
  build) [ $# -eq 3 ] || exit 2; as_kib=$3; kib "$as_kib"; build "$2" ;;
  probe) [ $# -eq 2 ] || exit 2; as_kib=$2; kib "$as_kib"; probe ;;
  *) echo "entry.sh: usage: entry.sh build MAX_SOURCE_BYTES AS_KIB | entry.sh probe AS_KIB" >&2; exit 2 ;;
esac
