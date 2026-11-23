#!/usr/bin/env bash
# gate-weight: 20
# Tests for the machine-wide gate slots, the job cap and the disk floor in scripts/gate (slice
# tooling/01, A4-A8, A10). Stub cargo/rustc on PATH; the gate runs in a throwaway repo with its
# own HOME, so no real build runs and no stamp lands in a real target.
# Run: scripts/tests/gate-slots.test.sh
set -euo pipefail
# Under a git hook git exports GIT_DIR etc.; clear them so the throwaway repos below are the ones
# git acts on, never the real repository (A14).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
pids=() ids=()
cleanup() {
  local i; for i in ${ids[@]+"${ids[@]}"} df; do : >"$t/$i.release" 2>/dev/null || true; done
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done; wait 2>/dev/null || true
  rm -rf "$t"
}
trap cleanup EXIT
# Isolate from an enclosing gate (gate test runs these tests while it holds a slot) and from CI.
unset CI GATE_SLOT_HELD GATE_SLOT_OWNER CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR GATE_SLOT_WAIT GATE_NO_STAMP \
  GATE_PR_TARGET_DIR RUSTFLAGS GATE_POLL_INTERVAL GATE_REPORT_INTERVAL
# Hermetic against an enclosing gate, gate-pr, merge-pr or pre-push hook (tooling/03 r4): none of
# their knobs (GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_*) or build redirections reach the
# throwaway gates below; what this test needs, it sets itself.
unset $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') CARGO_INCREMENTAL \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 GATE_REPORT_INTERVAL=1 STUB_LOG="$t/cargo.log" MARKS="$t" TEST_PID=$$
mkdir -p "$HOME" "$TMPDIR" "$t/bin"
slots="$XDG_CACHE_HOME/reasoning-cache/gate-slots"

# Stub cargo: logs each call with the caps it sees. `cargo nextest` can hold (STUB_HOLD=<id>: mark
# <id>.started, wait for <id>.release), leave an orphan (STUB_ORPHAN=<id>) or run a nested gate
# (STUB_NESTED=<rc-file>).
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
printf '%s|jobs=%s|nt=%s|rt=%s\n' "$*" "${CARGO_BUILD_JOBS:-}" "${NEXTEST_TEST_THREADS:-}" "${RUST_TEST_THREADS:-}" >>"$STUB_LOG"
[[ "${1:-}" == -V ]] && echo "cargo 0.0.0 (stub)"
if [[ "${1:-}" == nextest ]]; then
  if [[ -n "${STUB_ORPHAN:-}" ]]; then
    (exec sleep 30) >/dev/null 2>&1 </dev/null &
    echo $! >"$MARKS/$STUB_ORPHAN.orphan"
  fi
  if [[ -n "${STUB_NESTED:-}" ]]; then
    set +e; XDG_CACHE_HOME="${STUB_NESTED_CACHE:-$XDG_CACHE_HOME}" STUB_NESTED= GATE_SLOT_WAIT=0 scripts/gate test >"$STUB_NESTED.out" 2>&1; echo $? >"$STUB_NESTED"
  fi
  if [[ -n "${STUB_HOLD:-}" ]]; then
    : >"$MARKS/$STUB_HOLD.started"
    # Ends by itself once the test dir or the test is gone, or after 60 s (tooling/03, B7).
    w=0; while [[ ! -e "$MARKS/$STUB_HOLD.release" ]] && [[ -d "$MARKS" ]] && kill -0 "$TEST_PID" 2>/dev/null && ((w++ < 1200)); do sleep 0.05; done
  fi
fi
exit 0
EOF
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
cp "$t/bin/cargo-nextest" "$t/bin/cargo-machete"
cp "$t/bin/cargo-nextest" "$t/bin/cargo-deny"
cp "$t/bin/cargo-nextest" "$t/bin/gitleaks"
cp "$t/bin/cargo-nextest" "$t/bin/zig"
# getconf: STUB_NCPU (if set) is the CPU count, so the cap tests do not depend on the host.
cat >"$t/bin/getconf" <<'EOF'
#!/bin/sh
if [ -n "${STUB_NCPU:-}" ] && [ "$1" = _NPROCESSORS_ONLN ]; then echo "$STUB_NCPU"; exit 0; fi
exec "$REAL_GETCONF" "$@"
EOF
chmod +x "$t/bin"/*
export REAL_DF="$(command -v df)" DF_LOG="$t/df.log" REAL_GETCONF="$(command -v getconf)"
export PATH="$t/bin:$PATH"
# use_df <recording|failing>: put a df stub on PATH (records its arguments, or fails); no_df removes it.
use_df() {
  case "$1" in
    recording) printf '#!/bin/sh\nprintf "%%s\\n" "$*" >>"$DF_LOG"\nexec "$REAL_DF" "$@"\n' >"$t/bin/df" ;;
    failing) printf '#!/bin/sh\necho "df: simulated failure" >&2\nexit 1\n' >"$t/bin/df" ;;
    # blocking: with DF_BLOCK set, mark df.started (pid in df.pid) and hang until df.release.
    blocking) printf '#!/bin/sh\nif [ -n "$DF_BLOCK" ]; then echo $$ >"$MARKS/df.pid"; : >"$MARKS/df.started"\n  w=0; while [ ! -e "$MARKS/df.release" ] && [ -d "$MARKS" ] && kill -0 "$TEST_PID" 2>/dev/null && [ $w -lt 1200 ]; do sleep 0.05; w=$((w + 1)); done; fi\nexec "$REAL_DF" "$@"\n' >"$t/bin/df" ;;
  esac
  chmod +x "$t/bin/df"; : >"$DF_LOG"
}
no_df() { rm -f "$t/bin/df"; }

repo="$t/repo"
mkdir -p "$repo/scripts"
cp "$here/../gate" "$repo/scripts/gate"
cp -R "$here/../lib" "$repo/scripts/lib"
git -C "$repo" init -q
git -C "$repo" add -A
git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qm init
cd "$repo"

fail=0
killq() { kill -9 "$@" 2>/dev/null || true; wait "$@" 2>/dev/null || true; } # kill, without job noise
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
waitfile() { local i=0; while [[ ! -e "$1" ]]; do sleep 0.05; i=$((i + 1)); ((i < 600)) || return 1; done; }
# waitgrep <count> <pattern> <file>: wait up to 30 s until <pattern> occurs <count> times in <file>.
waitgrep() {
  local i=0
  local c
  while c="$(grep -c -- "$2" "$3" 2>/dev/null)"; ((${c:-0} < $1)); do sleep 0.05; i=$((i + 1)); ((i < 600)) || return 1; done
}
alive() { kill -0 "$1" 2>/dev/null; }
# start_holder <id> [env...]: a `gate test` that holds the slot until <id>.release exists. Sets $hpid.
start_holder() {
  local id="$1"; shift
  ids+=("$id")
  (exec env STUB_HOLD="$id" "$@" scripts/gate test) >"$t/$id.out" 2>&1 &
  hpid=$!; pids+=("$hpid")
  waitfile "$t/$id.started" || { bad "holder $id never started" "$t/$id.out"; exit 1; }
}
# hold_raw <file>: hold a flock on <file> from a plain process (not a gate). Sets $rpid.
hold_raw() {
  mkdir -p "$(dirname "$1")"
  perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
    open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 30' "$1" &
  rpid=$!; pids+=("$rpid")
  waitfile "$1.raw" || { bad "raw locker never started"; exit 1; }
}
run() { # name: run the rest, capture exit in $rc and output in $t/<name>.out
  local name="$1"; shift
  set +e; "$@" >"$t/$name.out" 2>&1; rc=$?; set -e
}

# --- A4/A5: a holder blocks a waiter; the waiter names the holder and keeps reporting.
start_holder h1
(exec scripts/gate test) >"$t/w1.out" 2>&1 &
w1=$!; pids+=("$w1")
waitgrep 2 "pid $hpid" "$t/w1.out" || true
if alive "$w1" && ! grep -q rustfmt "$t/w1.out"; then ok "waiter waits while the slot is held"
else bad "waiter did not wait" "$t/w1.out"; fi
grep -q "pid $hpid" "$t/w1.out" && grep -qF "$repo" "$t/w1.out" && grep -q "level test" "$t/w1.out" &&
  ok "waiter names the holder's pid, worktree and level" || bad "waiter does not name the holder" "$t/w1.out"
n=$(grep -c "pid $hpid" "$t/w1.out" || true)
((n >= 2)) && ok "waiter reports the holders again (every GATE_REPORT_INTERVAL)" || bad "waiter reported $n times" "$t/w1.out"
# With GATE_REPORT_INTERVAL=30 the waiter reports at once and then not again for 30 s.
(exec env GATE_REPORT_INTERVAL=30 scripts/gate test) >"$t/w1r.out" 2>&1 &
w1r=$!; pids+=("$w1r")
sleep 2
n=$(grep -c "waiting for one of" "$t/w1r.out" || true)
[[ $n == 1 ]] && grep -q "pid $hpid" "$t/w1r.out" && ok "waiter reports the holders once at the start, then per GATE_REPORT_INTERVAL" ||
  bad "report timing: $n reports in 2 s with GATE_REPORT_INTERVAL=30" "$t/w1r.out"
killq "$w1r"
touch "$t/h1.release"
set +e; wait "$hpid"; h=$?; wait "$w1"; w=$?; set -e
[[ $h == 0 && $w == 0 ]] && grep -q PASS "$t/w1.out" && ok "both pass once the holder is done" || bad "holder $h waiter $w" "$t/w1.out"

run rel scripts/gate test
[[ $rc == 0 && -e "$slots/slot-1" && ! -s "$slots/slot-1" ]] && ok "a passing gate clears its slot record" ||
  bad "slot record after a pass (exit $rc): $(cat "$slots/slot-1" 2>/dev/null)" "$t/rel.out"

# --- A7: kill -9 of the holder frees the slot within about 2 s at the default poll interval.
start_holder h2
(exec env -u GATE_POLL_INTERVAL GATE_SLOT_WAIT=6 scripts/gate test) >"$t/w2.out" 2>&1 &
w2=$!; pids+=("$w2")
waitgrep 1 "waiting for one of" "$t/w2.out" || true
alive "$w2" || bad "kill test: waiter did not wait" "$t/w2.out"
killq "$hpid"; s=$(date +%s)
set +e; wait "$w2"; w=$?; set -e
e=$(($(date +%s) - s))
[[ $w == 0 ]] && ((e <= 3)) && ok "kill -9 of the holder: waiter proceeds after ${e}s" || bad "kill: waiter exit $w after ${e}s" "$t/w2.out"
touch "$t/h2.release"

# --- A7: an orphan the holder left behind does not keep the slot.
rm -f "$t"/h3.*
(exec env STUB_ORPHAN=h3 scripts/gate test) >"$t/h3.out" 2>&1
orphan="$(cat "$t/h3.orphan")"; pids+=("$orphan")
if alive "$orphan"; then
  run w3 env GATE_SLOT_WAIT=3 scripts/gate test
  [[ $rc == 0 ]] && ok "orphan of a finished holder does not keep the slot" || bad "orphan kept the slot (exit $rc)" "$t/w3.out"
else bad "orphan test: orphan not alive"; fi
killq "$orphan"

# --- A5: a dead holder's leftover record is not listed; a held, unrecorded slot is "starting".
start_holder h4
killq "$hpid"; dead="$hpid"
sleep 0.2
grep -rqs "$dead" "$slots" || bad "dead-record test: no record with pid $dead left in $slots"
for f in "$slots"/*; do case "$f" in *.raw) ;; *) hold_raw "$f" ;; esac; done
run w4 env GATE_SLOT_WAIT=0 scripts/gate test
[[ $rc != 0 ]] && ! grep -q "$dead" "$t/w4.out" && grep -qi starting "$t/w4.out" &&
  ok "dead holder's record not listed; held slot shown as starting" || bad "dead record (exit $rc)" "$t/w4.out"
killq "$rpid"; touch "$t/h4.release"; sleep 0.2

# --- A6: GATE_SLOT_WAIT bounds the wait.
start_holder h5
run w5 env GATE_SLOT_WAIT=0 scripts/gate test
[[ $rc != 0 && $rc != 64 ]] && grep -qi busy "$t/w5.out" && grep -qi rerun "$t/w5.out" && grep -q "pid $hpid" "$t/w5.out" && ok "GATE_SLOT_WAIT=0: busy, holders, rerun (exit $rc)" || bad "GATE_SLOT_WAIT=0 (exit $rc)" "$t/w5.out"
s=$(date +%s); run w5b env GATE_SLOT_WAIT=1 scripts/gate test; e=$(($(date +%s) - s))
[[ $rc != 0 ]] && ((e >= 1 && e <= 3)) && grep -qi busy "$t/w5b.out" && ok "GATE_SLOT_WAIT=1 gives up after ${e}s" || bad "GATE_SLOT_WAIT=1 (exit $rc, ${e}s)" "$t/w5b.out"

# GATE_SLOT_WAIT=0 fails on the first busy pass, without a "waiting" report or a sleep.
run w5d env GATE_SLOT_WAIT=0 GATE_POLL_INTERVAL=5 scripts/gate test
[[ $rc == 75 ]] && ! grep -q "waiting for one of" "$t/w5d.out" && ok "GATE_SLOT_WAIT=0 fails at once (no wait)" ||
  bad "GATE_SLOT_WAIT=0 waited (exit $rc)" "$t/w5d.out"
# The disk floor is checked only once the slot is held: busy wins over the refusal.
: >"$STUB_LOG"
run w5e env GATE_SLOT_WAIT=0 GATE_MIN_FREE_GB=999999999 scripts/gate test
[[ $rc == 75 ]] && grep -qi busy "$t/w5e.out" && ! grep -q "Not building" "$t/w5e.out" &&
  ok "disk floor checked after the slot is taken" || bad "disk check before the slot (exit $rc)" "$t/w5e.out"
# GATE_SLOT_WAIT is an upper bound even with a long poll interval (the sleep is clamped).
s=$(date +%s); run w5c env GATE_SLOT_WAIT=1 GATE_POLL_INTERVAL=5 scripts/gate test; e=$(($(date +%s) - s))
[[ $rc == 75 ]] && ((e <= 3)) && ok "GATE_SLOT_WAIT=1 with a 5 s poll gives up after ${e}s" || bad "GATE_SLOT_WAIT=1, 5 s poll (exit $rc, ${e}s)" "$t/w5c.out"

# --- A4: full and live take a slot too (full is what merge-pr runs); the slot is held by h5.
run fl1 env GATE_SLOT_WAIT=0 scripts/gate full
[[ $rc == 75 ]] && grep -qi busy "$t/fl1.out" && ok "gate full queues for a slot" || bad "gate full did not queue (exit $rc)" "$t/fl1.out"
run fl2 env GATE_SLOT_WAIT=0 ARC_LIVE=1 scripts/gate live
[[ $rc == 75 ]] && grep -qi busy "$t/fl2.out" && ok "gate live queues for a slot" || bad "gate live did not queue (exit $rc)" "$t/fl2.out"

# --- An inherited GATE_SLOT_HELD whose owner is dead (an orphan of a finished gate) does not skip
#     acquisition: it queues like any gate. The slot is held by h5.
sh -c 'exit 0' & deadpid=$!; wait "$deadpid" || true
run or1 env GATE_SLOT_HELD="$slots" GATE_SLOT_OWNER="$deadpid" GATE_SLOT_WAIT=0 scripts/gate test
[[ $rc == 75 ]] && grep -qi busy "$t/or1.out" && ok "stale GATE_SLOT_HELD (dead owner): queues for a slot" ||
  bad "stale GATE_SLOT_HELD skipped acquisition (exit $rc)" "$t/or1.out"
run or2 env GATE_SLOT_HELD="$slots" GATE_SLOT_WAIT=0 scripts/gate test
[[ $rc == 75 ]] && ok "GATE_SLOT_HELD without an owner pid: queues for a slot" || bad "GATE_SLOT_HELD alone skipped acquisition (exit $rc)" "$t/or2.out"

# --- A4: fast, --stamp-key and CI never wait (the slot is still held by h5).
run f1 env GATE_SLOT_WAIT=1 scripts/gate fast
[[ $rc == 0 ]] && ok "gate fast does not wait for a slot" || bad "gate fast (exit $rc)" "$t/f1.out"
run f2 env GATE_SLOT_WAIT=1 scripts/gate --stamp-key
[[ $rc == 0 ]] && ok "--stamp-key does not wait for a slot" || bad "--stamp-key (exit $rc)" "$t/f2.out"
run f3 env CI=1 GATE_SLOT_WAIT=1 GATE_MIN_FREE_GB=999999999 scripts/gate test
[[ $rc == 0 ]] && ok "CI=1 gate test: no slot, no disk floor" || bad "CI=1 gate test (exit $rc)" "$t/f3.out"
touch "$t/h5.release"; sleep 0.3

# --- A4: GATE_SLOTS=2: two holders run at once, a third waits; freeing slot 2 lets it in while
#     slot 1 stays held.
start_holder s1 GATE_SLOTS=2; s1=$hpid
start_holder s2 GATE_SLOTS=2; s2=$hpid
(exec env GATE_SLOTS=2 scripts/gate test) >"$t/s3.out" 2>&1 &
s3=$!; pids+=("$s3")
waitgrep 1 "pid $s1" "$t/s3.out" || true; waitgrep 1 "pid $s2" "$t/s3.out" || true
alive "$s3" && grep -q "waiting for one of 2" "$t/s3.out" && grep -q "pid $s1" "$t/s3.out" && grep -q "pid $s2" "$t/s3.out" &&
  ok "GATE_SLOTS=2: two holders at once, the third waits and lists both" || bad "two slots: third did not wait" "$t/s3.out"
touch "$t/s2.release"
set +e; wait "$s2"; wait "$s3"; r3=$?; set -e
[[ $r3 == 0 ]] && alive "$s1" && ok "GATE_SLOTS=2: freeing slot 2 admits the waiter while slot 1 is held" ||
  bad "two slots: waiter exit $r3" "$t/s3.out"
touch "$t/s1.release"; wait "$s1" || true

# --- A4: a nested gate under a held slot (same slot dir) neither waits nor takes a second slot;
#     with another slot dir it behaves normally.
rm -f "$t/n1.rc"
run n1 env STUB_NESTED="$t/n1.rc" scripts/gate test
[[ $rc == 0 && "$(cat "$t/n1.rc" 2>/dev/null)" == 0 ]] && ok "nested gate (same slot dir, GATE_SLOTS=1) runs without waiting" ||
  bad "nested gate (outer $rc, nested $(cat "$t/n1.rc" 2>/dev/null))" "$t/n1.out" "$t/n1.rc.out"
# The same slot dir named another way (trailing slash, symlinked cache) is the same dir.
ln -s "$XDG_CACHE_HOME" "$t/cache-alias"
for alias in "$XDG_CACHE_HOME/" "$t/cache-alias"; do
  rm -f "$t/n3.rc"
  run n3 env STUB_NESTED="$t/n3.rc" STUB_NESTED_CACHE="$alias" scripts/gate test
  [[ $rc == 0 && "$(cat "$t/n3.rc" 2>/dev/null)" == 0 ]] && ok "nested gate, slot dir named via $alias: runs without waiting" ||
    bad "nested gate via $alias (outer $rc, nested $(cat "$t/n3.rc" 2>/dev/null))" "$t/n3.out" "$t/n3.rc.out"
done
hold_raw "$t/other-cache/reasoning-cache/gate-slots/slot-1"
run n2 env STUB_NESTED="$t/n2.rc" STUB_NESTED_CACHE="$t/other-cache" scripts/gate test
[[ $rc == 0 && "$(cat "$t/n2.rc" 2>/dev/null)" != 0 ]] && grep -qi busy "$t/n2.rc.out" &&
  ok "nested gate with another slot dir queues normally" || bad "nested gate, other slot dir (outer $rc, nested $(cat "$t/n2.rc" 2>/dev/null))" "$t/n2.rc.out"
killq "$rpid"

# --- A8: cap at max(1, ncpu / GATE_SLOTS) unless preset.
ncpu=$(getconf _NPROCESSORS_ONLN)
want=$((ncpu / 2)); ((want >= 1)) || want=1
: >"$STUB_LOG"
run c1 env GATE_SLOTS=2 scripts/gate test
grep -q "^nextest run.*|jobs=$want|nt=$want|" "$STUB_LOG" && grep -q "^test .*--doc.*|rt=$want$" "$STUB_LOG" &&
  grep -q "^clippy.*|jobs=$want|" "$STUB_LOG" &&
  ok "cap = $want with $ncpu cpus and 2 slots (build jobs, test threads, doctest threads)" || bad "cap (exit $rc)" "$STUB_LOG" "$t/c1.out"
: >"$STUB_LOG"
run c2 env GATE_SLOTS=2 CARGO_BUILD_JOBS=3 NEXTEST_TEST_THREADS=5 RUST_TEST_THREADS=7 scripts/gate test
grep -q "^nextest run.*|jobs=3|nt=5|rt=7$" "$STUB_LOG" && ok "preset cap values are kept" || bad "preset cap (exit $rc)" "$STUB_LOG"
: >"$STUB_LOG"
run c3 env GATE_SLOTS=2 scripts/gate fast
grep -q "^clippy.*|jobs=|" "$STUB_LOG" && ok "gate fast is not capped" || bad "gate fast capped" "$STUB_LOG"
: >"$STUB_LOG"; run c4 env STUB_NCPU=8 GATE_SLOTS=3 scripts/gate test
grep -q "^nextest run.*|jobs=2|nt=2|" "$STUB_LOG" && ok "cap = 2 with 8 cpus and 3 slots" || bad "cap with 8 cpus, 3 slots (want 2)" "$STUB_LOG"
: >"$STUB_LOG"; run c5 env STUB_NCPU=8 GATE_SLOTS=64 scripts/gate test
grep -q "^nextest run.*|jobs=1|nt=1|" "$STUB_LOG" && ok "cap floors at 1 (8 cpus, 64 slots)" || bad "cap floor (8 cpus, 64 slots)" "$STUB_LOG"

# --- A10: disk floor refuses test before any cargo call; fast is not refused.
: >"$STUB_LOG"
run d1 env GATE_MIN_FREE_GB=999999999 scripts/gate test
[[ $rc != 0 && ! -s "$STUB_LOG" ]] && grep -qi "free" "$t/d1.out" && grep -qF "$repo" "$t/d1.out" && grep -q "target/" "$t/d1.out" &&
  grep -q gate-pr-target "$t/d1.out" && ok "disk floor refuses gate test before any cargo call (exit $rc)" || bad "disk floor (exit $rc)" "$t/d1.out" "$STUB_LOG"
run d2 env GATE_MIN_FREE_GB=999999999 scripts/gate fast
[[ $rc == 0 ]] && ok "disk floor does not apply to gate fast" || bad "disk floor on fast (exit $rc)" "$t/d2.out"
use_df recording
run d3 env GATE_MIN_FREE_GB=999999999 CARGO_TARGET_DIR="$t/no/such/dir" scripts/gate test
[[ $rc != 0 ]] && [[ "$(cat "$DF_LOG")" == "-Pk $t" ]] && grep -q "holding $t " "$t/d3.out" &&
  ok "disk floor checks the nearest existing parent of a missing target" || bad "missing target dir (exit $rc)" "$t/d3.out" "$DF_LOG"
mkdir -p "$t/ctd-probe" "$t/cbtd-probe"
use_df recording
run d4 env GATE_MIN_FREE_GB=999999999 CARGO_TARGET_DIR="$t/ctd-probe/sub" CARGO_BUILD_TARGET_DIR="$t/cbtd-probe/sub" scripts/gate test
[[ "$(cat "$DF_LOG")" == "-Pk $t/ctd-probe" ]] && grep -q "holding $t/ctd-probe " "$t/d4.out" &&
  ok "disk floor probes CARGO_TARGET_DIR" || bad "disk floor probe path (CARGO_TARGET_DIR)" "$t/d4.out" "$DF_LOG"
use_df recording
run d5 env GATE_MIN_FREE_GB=999999999 CARGO_BUILD_TARGET_DIR="$t/cbtd-probe/sub" scripts/gate test
[[ "$(cat "$DF_LOG")" == "-Pk $t/cbtd-probe" ]] && grep -q "holding $t/cbtd-probe " "$t/d5.out" &&
  ok "disk floor probes CARGO_BUILD_TARGET_DIR when CARGO_TARGET_DIR is unset" || bad "disk floor probe path (CARGO_BUILD_TARGET_DIR)" "$t/d5.out" "$DF_LOG"
use_df failing
: >"$STUB_LOG"; run df1 env GATE_MIN_FREE_GB=30 scripts/gate test
[[ $rc == 0 ]] && grep -q "cannot read the free space" "$t/df1.out" && grep -q "^nextest run" "$STUB_LOG" &&
  ok "df failure: warns and runs (fail open)" || bad "df failure: exit $rc" "$t/df1.out"
no_df

# --- A gate killed while its disk probe hangs: the probe does not keep the slot.
use_df blocking; rm -f "$t/df.started" "$t/df.release" "$t/df.pid"
(exec env DF_BLOCK=1 scripts/gate test) >"$t/hd.out" 2>&1 &
hd=$!; pids+=("$hd")
waitfile "$t/df.started" || bad "hung df: probe never started" "$t/hd.out"
dfpid="$(cat "$t/df.pid" 2>/dev/null)"; pids+=("$dfpid")
killq "$hd"
run hdw env GATE_SLOT_WAIT=3 scripts/gate test
[[ $rc == 0 ]] && alive "$dfpid" && ok "hung disk probe of a killed gate does not keep the slot" ||
  bad "hung df kept the slot (exit $rc, df alive: $(alive "$dfpid" && echo yes || echo no))" "$t/hdw.out"
touch "$t/df.release"; no_df

# --- A relative XDG_CACHE_HOME is ignored (XDG spec): slots stay machine-wide under ~/.cache.
run xr env XDG_CACHE_HOME=relcache scripts/gate test
[[ $rc == 0 && -e "$HOME/.cache/reasoning-cache/gate-slots/slot-1" && ! -e "$repo/relcache" ]] &&
  ok "relative XDG_CACHE_HOME ignored: slots under \$HOME/.cache" || bad "relative XDG_CACHE_HOME (exit $rc)" "$t/xr.out"

# --- Releasing the slot record is best-effort: a passing gate whose slot dir vanished still passes.
start_holder h9
rm -rf "$slots"
touch "$t/h9.release"
set +e; wait "$hpid"; h=$?; set -e
[[ $h == 0 ]] && grep -q PASS "$t/h9.out" && ok "a failed record clear does not fail a passing gate" || bad "record clear failure (exit $h)" "$t/h9.out"

# --- kill -9 of the slot holder: the gate body stops before starting another phase.
start_holder h8 STUB_LOG="$t/h8.log"
killq "$hpid"; dead="$hpid"
touch "$t/h8.release"
i=0; while ! grep -q "slot holder" "$t/h8.out" && ! grep -q -- "--doc" "$t/h8.log" && ((i++ < 200)); do sleep 0.05; done
sleep 0.3
! grep -q -- "--doc" "$t/h8.log" && grep -q "slot holder (pid $dead)" "$t/h8.out" &&
  ok "holder killed: the gate body starts no further phase" || bad "holder killed: body went on" "$t/h8.out" "$t/h8.log"

# --- Only EWOULDBLOCK counts as busy: another flock error is an error, not contention.
if ! perl -e 'use Fcntl qw(:flock); open(my $f, ">&=", 7) or exit 0; exit(flock($f, LOCK_EX | LOCK_NB) ? 0 : 1)' 7> >(cat >/dev/null); then
  set +e; (. scripts/lib/gate-lib.sh; exec 7> >(cat >/dev/null); gate_trylock 7) >"$t/tl.out" 2>&1; rc=$?; set -e
  [[ $rc == 2 ]] && grep -qi "not supported" "$t/tl.out" && ok "a non-EWOULDBLOCK flock error is an error (exit 2), with the OS message" ||
    bad "flock error mapped to $rc" "$t/tl.out"
else
  echo "skip flock error case: flock on a pipe is supported here"
fi

# --- Malformed numbers are usage errors (exit 64).
for v in GATE_SLOTS=0 GATE_SLOTS=65 GATE_SLOTS=x GATE_SLOTS=-1 GATE_SLOT_WAIT=x GATE_SLOT_WAIT=-1 GATE_SLOT_WAIT=1.5 \
  GATE_MIN_FREE_GB=x GATE_MIN_FREE_GB=-1 "GATE_MIN_FREE_GB=1 0"; do
  run m env "$v" scripts/gate test
  [[ $rc == 64 ]] && ok "$v exits 64" || bad "$v exits $rc" "$t/m.out"
done
run m env GATE_SLOTS=64 GATE_SLOT_WAIT=0 scripts/gate test
[[ $rc == 0 ]] && ok "GATE_SLOTS=64 GATE_SLOT_WAIT=0 accepted" || bad "GATE_SLOTS=64 (exit $rc)" "$t/m.out"

exit "$fail"
