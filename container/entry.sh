#!/bin/sh
# In-image entry of the container build environment (D60, M5/02). POSIX sh. It runs as the
# child of `timeout -s KILL <deadline>`, which is PID 1 of the container: processes of the
# build cannot signal or stop PID 1 (only end the run early), and when it exits the kernel ends
# every process of the container. So the deadline holds whatever the build does.
#
#   entry.sh build MAX_SOURCE_BYTES   read one source frame from stdin, compile, reply on stdout
#   entry.sh probe                    report the isolation in force (A8), one fact per line
#
# Source frame (stdin): "ARC-SOURCE <len>\n" then exactly <len> bytes. The host keeps stdin
# open for the rest of the run: its close (the client is gone) or any byte after the frame
# ends the run with no reply.
# Reply (stdout, nothing else is written there): "ARC-REPLY <ok|failed> <oom_kills> <len>\n"
# then <len> bytes of .wasm (0 when failed). The compiler log goes to stderr only.
# Paths can be moved for the host test (scripts/tests/container-entry.test.sh); the container
# environment never sets these variables (the probe refuses any name outside a fixed list).
set -u
root=${ARC_ENTRY_ROOT:-/opt/arc}
scratch=${ARC_ENTRY_SCRATCH:-/scratch}
cgroup=${ARC_ENTRY_CGROUP:-/sys/fs/cgroup}
toolchain=$root/toolchain

# Inside the container PID 1 is timeout, and `kill -1` ends every other process of the
# container. Anywhere else (the host test) only the processes this script started are killed.
in_container=no
[ "$(cat /proc/1/comm 2>/dev/null)" = timeout ] && in_container=yes

kill_all() { # pids to kill outside the container
  if [ "$in_container" = yes ]; then kill -s KILL -1 2>/dev/null; else kill -s KILL "$@" 2>/dev/null; fi
}

compile() {
  work=$scratch/work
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
  # stdin closed or a byte after the frame: end the run (C3).
  (dd bs=1 count=1 <&3 >/dev/null 2>&1; kill_all "$cpid" "$$") 1>&- 2>&- &
  wpid=$!
  exec 3<&-
  wait "$cpid"
  rc=$?
  kill_all "$wpid"
  oom=$(sed -n 's/^oom_kill \([0-9][0-9]*\)$/\1/p' "$cgroup/memory.events" 2>/dev/null)
  [ -n "$oom" ] || oom=unknown
  wasm=$scratch/target/wasm32-wasip2/release/cache_fn.wasm
  if [ "$rc" -eq 0 ] && [ -f "$wasm" ]; then
    printf 'ARC-REPLY ok %s %s\n' "$oom" "$(wc -c <"$wasm" | tr -d ' ')"
    cat "$wasm"
  else
    printf 'ARC-REPLY failed %s 0\n' "$oom"
  fi
}

probe() {
  echo "uid $(id -u)"
  nets=
  for n in /sys/class/net/*; do nets="$nets ${n##*/}"; done
  echo "net${nets}"
  if (: >/.arc-probe) 2>/dev/null; then echo "rootfs rw"; else echo "rootfs ro"; fi
  for f in memory.max memory.swap.max pids.max cpu.max; do
    v=$(cat "$cgroup/$f" 2>/dev/null) || v=missing
    echo "$f $v"
  done
  echo "swaptotal $(sed -n 's/^SwapTotal: *\([0-9]*\) kB$/\1/p' /proc/meminfo 2>/dev/null)"
  tr '\000' '\n' </proc/1/environ | sed 's/=.*//; s/^/env /'
  echo "end"
}

case ${1:-} in
  build) [ $# -eq 2 ] || exit 2; build "$2" ;;
  probe) probe ;;
  *) echo "entry.sh: usage: entry.sh build MAX_SOURCE_BYTES | entry.sh probe" >&2; exit 2 ;;
esac
