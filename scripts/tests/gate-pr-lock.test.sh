#!/usr/bin/env bash
# gate-weight: 12
# Tests for the shared-target lock in scripts/gate-pr (slice tooling/01, A1-A3). A throwaway origin
# serves refs/pull/<n>/head; a fake gh (below) reports the heads. PRs 8 and 9 carry a stub
# scripts/gate driven by STUB_MODE; PR 7 carries the real scripts/gate with a stub cargo.
# Run: scripts/tests/gate-pr-lock.test.sh
set -euo pipefail
# Under a git hook git exports GIT_DIR etc.; clear them so the throwaway repos below are the ones
# git acts on, never the real repository (A14).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
gate_pr="$here/../gate-pr"
t="$(cd "$(mktemp -d)" && pwd -P)"
pids=()
cleanup() {
  local i; for i in a b c d; do : >"$t/$i.release" 2>/dev/null || true; done
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done; wait 2>/dev/null || true
  rm -rf "$t"
}
trap cleanup EXIT
unset CI GATE_SLOT_HELD GATE_SLOT_OWNER CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR GATE_SLOT_WAIT GATE_NO_STAMP \
  GATE_PR_TARGET_DIR RUSTFLAGS GATE_POLL_INTERVAL GATE_REPORT_INTERVAL
# Hermetic against an enclosing gate, gate-pr, merge-pr or pre-push hook (tooling/03 r4): none of
# their knobs (GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_*) or build redirections reach the
# throwaway gates below; what this test needs, it sets itself.
unset $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') CARGO_INCREMENTAL \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 GATE_REPORT_INTERVAL=1 GATE_PR_NO_COMMENT=1 MARKS="$t" STUB="$t/gh" TEST_PID=$$
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$STUB"

# Minimal fake gh: `gh pr view <n> ...` prints the head recorded in $STUB/head-<n>. With
# $STUB/hold-view-<n>, the view after the gate (the "head moved" re-check) marks view-held and
# waits for view.release.
cat >"$t/bin/gh" <<'EOF'
#!/usr/bin/env bash
case "$1 $2" in
  "pr view")
    if [[ -e "$STUB/hold-view-$3" ]] && grep -q "^end" "$MARKS/order" 2>/dev/null; then
      : >"$MARKS/view-held"; w=0; while [[ ! -e "$MARKS/view.release" ]] && [[ -d "$MARKS" ]] && kill -0 "$TEST_PID" 2>/dev/null && ((w++ < 1200)); do sleep 0.05; done
    fi
    cat "$STUB/head-$3" ;;
  "pr comment") cat >>"$STUB/posted" ;;
  *) echo "fake gh: unhandled: $*" >&2; exit 1 ;;
esac
EOF
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
[[ "${1:-}" == -V ]] && echo "cargo 0.0.0 (stub)"
exit 0
EOF
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
cp "$t/bin/cargo-nextest" "$t/bin/cargo-machete"
cp "$t/bin/cargo-nextest" "$t/bin/zig"
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

g() { git -c user.name=t -c user.email=t@t.invalid "$@"; }
git init -q --bare "$t/origin.git"
repo="$t/repo"
g init -q "$repo"
mkdir -p "$repo/scripts"
cp "$here/../gate" "$repo/scripts/gate"
cp -R "$here/../lib" "$repo/scripts/lib"
g -C "$repo" add -A && g -C "$repo" commit -qm real
real="$(g -C "$repo" rev-parse HEAD)"
# Stub gate: marks start/end in $MARKS/order. STUB_MODE=hold waits for <id>.release; orphan
# leaves a child (stdout closed, so it does not hold the log pipe) that exits once <id>.release
# exists, and then sleeps until killed.
cat >"$repo/scripts/gate" <<'EOF'
#!/usr/bin/env bash
id="${STUB_ID:-x}"
echo "start $id" >>"$MARKS/order"
echo "$id ctd=${CARGO_TARGET_DIR-unset} cbtd=${CARGO_BUILD_TARGET_DIR-unset} bdir=${CARGO_BUILD_BUILD_DIR-unset} pwd=$(pwd -P)" >>"$MARKS/env"
echo "$id failed=${GATE_SCRIPT_FAILED_DIR-unset} pwd=$(pwd -P)" >>"$MARKS/faileddir"
case "${STUB_MODE:-}" in
  hold) : >"$MARKS/$id.started"; w=0; while [ ! -e "$MARKS/$id.release" ] && [ -d "$MARKS" ] && kill -0 "$TEST_PID" 2>/dev/null && [ $w -lt 1200 ]; do sleep 0.05; w=$((w + 1)); done ;;
  orphan)
    (w=0; while [ ! -e "$MARKS/$id.release" ] && [ -d "$MARKS" ] && kill -0 "$TEST_PID" 2>/dev/null && [ $w -lt 1200 ]; do sleep 0.05; w=$((w + 1)); done; echo "child-exit $id" >>"$MARKS/order") >/dev/null 2>&1 </dev/null &
    echo $$ >"$MARKS/$id.gate"; : >"$MARKS/$id.started"; exec perl -e 'for (1 .. 600) { exit 0 unless -d $ENV{MARKS} && kill(0, $ENV{TEST_PID}); select(undef, undef, undef, 0.1) }' ;;
esac
echo "end $id" >>"$MARKS/order"
EOF
g -C "$repo" commit -qam stub
stub="$(g -C "$repo" rev-parse HEAD)"
g -C "$repo" remote add origin "$t/origin.git"
g -C "$repo" push -q origin "$real:refs/heads/main" "$real:refs/pull/7/head" "$stub:refs/pull/8/head" "$stub:refs/pull/9/head"
echo "$real" >"$STUB/head-7"; echo "$stub" >"$STUB/head-8"; echo "$stub" >"$STUB/head-9"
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
# bg_gate_pr <out> <pr> [env...]: start gate-pr in the background; sets $bpid.
bg_gate_pr() {
  local out="$1" n="$2"; shift 2
  (exec env "$@" "$gate_pr" "$n" test) >"$t/$out" 2>&1 &
  bpid=$!; pids+=("$bpid")
}
order() { tr '\n' ',' <"$t/order" 2>/dev/null; }

# --- A1: two runs on one GATE_PR_TARGET_DIR run one after the other; the second names the first.
target="$t/target"
rm -f "$t/order"
bg_gate_pr a.out 8 STUB_MODE=hold STUB_ID=a GATE_PR_TARGET_DIR="$target"; a=$bpid
waitfile "$t/a.started" || bad "A1: first run never started its gate" "$t/a.out"
bg_gate_pr b.out 9 STUB_ID=b GATE_PR_TARGET_DIR="$target"; b=$bpid
waitgrep 2 "waiting for the target lock" "$t/b.out" || true
[[ "$(order)" == "start a," ]] && alive "$b" && ok "second run waits for the target lock" || bad "A1: order $(order)" "$t/b.out"
[[ -z "$(find "$TMPDIR" -maxdepth 1 -type d -name 'gate-pr-9.*')" ]] && ok "a run waiting for the target lock has not checked out its head yet" ||
  bad "A1: worktree exists while waiting: $(find "$TMPDIR" -maxdepth 1 -name 'gate-pr-9.*')" "$t/b.out"
grep -q "PR #8" "$t/b.out" && grep -q "pid $a" "$t/b.out" && grep -Eq "since [0-9]{4}-" "$t/b.out" &&
  ok "waiter names the holder (PR, pid, start time)" || bad "A1: holder not named" "$t/b.out"
n=$(grep -c "pid $a" "$t/b.out" || true)
((n >= 2)) && ok "waiter reports the holder again (every GATE_REPORT_INTERVAL)" || bad "A1: reported $n times" "$t/b.out"
bg_gate_pr r.out 9 STUB_ID=r GATE_PR_TARGET_DIR="$target" GATE_REPORT_INTERVAL=30; r=$bpid
sleep 2
n=$(grep -c "waiting for the target lock" "$t/r.out" || true)
[[ $n == 1 ]] && ok "target-lock waiter reports at once, then per GATE_REPORT_INTERVAL" || bad "A1: $n reports in 2 s with GATE_REPORT_INTERVAL=30" "$t/r.out"
killq "$r"
touch "$t/a.release"
set +e; wait "$a"; ra=$?; wait "$b"; rb=$?; set -e
[[ $ra == 0 && $rb == 0 && "$(order)" == "start a,end a,start b,end b," ]] &&
  ok "runs on a shared target do not interleave" || bad "A1: exits $ra/$rb, order $(order)" "$t/a.out" "$t/b.out"

# --- A1: the hold ends when the gate ends; the head re-check (and the comment) run after it.
rm -f "$t/order" "$t"/a.* "$t"/b.* "$t/view-held" "$t/view.release"
touch "$STUB/hold-view-8"
bg_gate_pr a.out 8 STUB_ID=a GATE_PR_TARGET_DIR="$target"; a=$bpid
waitfile "$t/view-held" || bad "A1 after: holder never reached the head re-check" "$t/a.out"
bg_gate_pr b.out 9 STUB_ID=b GATE_PR_TARGET_DIR="$target"; b=$bpid
i=0; while ! grep -q "end b" "$t/order" 2>/dev/null && ((i++ < 200)); do sleep 0.05; done
grep -q "end b" "$t/order" && ok "target lock released before the head re-check / comment" ||
  bad "A1 after: next run blocked while the holder re-checks the head, order $(order)" "$t/b.out"
touch "$t/view.release"; rm -f "$STUB/hold-view-8"
set +e; wait "$a"; wait "$b"; set -e

# --- A1: one target named two ways (symlink, trailing slash) is one lock, next to the physical dir.
ln -s "$target" "$t/target-alias"
rm -f "$t/order" "$t/env" "$t"/a.* "$t"/b.*
bg_gate_pr a.out 8 STUB_MODE=hold STUB_ID=a GATE_PR_TARGET_DIR="$target"; a=$bpid
waitfile "$t/a.started" || bad "alias: first run never started its gate" "$t/a.out"
bg_gate_pr b.out 9 STUB_ID=b GATE_PR_TARGET_DIR="$t/target-alias/"; b=$bpid
waitgrep 1 "waiting for the target lock $target.lock" "$t/b.out" || true
[[ "$(order)" == "start a," ]] && alive "$b" && ok "a symlinked / trailing-slash alias of the target waits for the same lock" ||
  bad "alias: order $(order)" "$t/b.out"
touch "$t/a.release"
set +e; wait "$a"; wait "$b"; set -e
grep -q "^b ctd=$target " "$t/env" && [[ ! -e "$t/target-alias.lock" && ! -e "$target/.lock" ]] &&
  ok "the gate builds in the physical target path" || bad "alias: env $(grep '^b ' "$t/env")" "$t/b.out"

# --- A1: without GATE_PR_TARGET_DIR there is no target lock.
rm -f "$t/order" "$t"/a.*
bg_gate_pr a.out 8 STUB_MODE=hold STUB_ID=a; a=$bpid
waitfile "$t/a.started" || bad "A1b: first run never started" "$t/a.out"
set +e; (exec env STUB_ID=b "$gate_pr" 9 test) >"$t/b.out" 2>&1; rb=$?; set -e
[[ $rb == 0 && "$(order)" == "start a,start b,end b," ]] && ok "fresh-target runs take no target lock" || bad "A1b: exit $rb, order $(order)" "$t/b.out"
touch "$t/a.release"; wait "$a" || true

# --- A1: a fresh-target run builds in its own worktree's target, whatever cargo target env is set.
rm -f "$t/env" "$t/order"
set +e; (exec env STUB_ID=e CARGO_TARGET_DIR="$t/shared" CARGO_BUILD_TARGET_DIR="$t/shared" "$gate_pr" 8 test) >"$t/e.out" 2>&1; re=$?; set -e
envline="$(grep '^e ' "$t/env" || true)"
wt="$(printf '%s' "$envline" | sed -n 's/.* pwd=\(.*\)$/\1/p')"
[[ $re == 0 && -n "$wt" && "$envline" == "e ctd=$wt/target cbtd=unset bdir=$wt/target pwd=$wt" ]] &&
  ok "fresh-target run: CARGO_TARGET_DIR and CARGO_BUILD_BUILD_DIR are the worktree's target, CARGO_BUILD_TARGET_DIR cleared" || bad "fresh env: exit $re, $envline" "$t/e.out"
set +e; (exec env STUB_ID=s CARGO_BUILD_BUILD_DIR="$t/shared" GATE_PR_TARGET_DIR="$target" "$gate_pr" 8 test) >"$t/s.out" 2>&1; rs=$?; set -e
envline="$(grep '^s ' "$t/env" || true)"
[[ $rs == 0 && "$envline" == "s ctd=$target cbtd=unset bdir=$target "* ]] &&
  ok "shared-target run: CARGO_BUILD_BUILD_DIR is the locked target" || bad "shared env: exit $rs, $envline" "$t/s.out"

# --- A2: kill -9 of gate-pr and its gate; an orphan of the gate keeps the lock until it exits.
rm -f "$t/order" "$t"/c.* "$t"/d.*
bg_gate_pr c.out 8 STUB_MODE=orphan STUB_ID=c GATE_PR_TARGET_DIR="$target"; c=$bpid
waitfile "$t/c.started" || bad "A2: holder never started" "$t/c.out"
killq "$c" "$(cat "$t/c.gate")"
bg_gate_pr d.out 9 STUB_ID=d GATE_PR_TARGET_DIR="$target"; d=$bpid
waitgrep 1 "waiting for the target lock" "$t/d.out" || true
sleep 0.5
[[ "$(order)" == "start c," ]] && alive "$d" && ok "next run waits while the dead run's child lives" || bad "A2: order $(order)" "$t/d.out"
touch "$t/c.release"
set +e; wait "$d"; rd=$?; set -e
[[ $rd == 0 && "$(order)" == "start c,child-exit c,start d,end d," ]] &&
  ok "target lock held by the dead run's leftover child until it exits" || bad "A2: exit $rd, order $(order)" "$t/d.out"
grep -q "pid $c" "$t/d.out" && grep -Eqi "not running|dead" "$t/d.out" &&
  ok "waiter shows the dead holder's pid and that it is not running" || bad "A2: dead holder not reported" "$t/d.out"

# --- A3: a gate-pr run (real gate, stub cargo) writes no pass stamp into the shared target.
t3="$t/target3"
set +e; (exec "$gate_pr" 7 test) >"$t/e.out" 2>&1; re=$?; set -e
set +e; (exec env GATE_PR_TARGET_DIR="$t3" "$gate_pr" 7 test) >"$t/f.out" 2>&1; rf=$?; set -e
[[ $re == 0 && $rf == 0 ]] && grep -q PASS "$t/f.out" && [[ ! -e "$t3/gate-stamp" ]] &&
  ok "gate-pr writes no pass stamp in the shared target" || bad "A3: exits $re/$rf, $(ls -R "$t3" 2>&1 | head -5)" "$t/f.out"
# tooling/03 B6: gate-pr keeps failed script-test output next to its log, outside the worktree
# it removes: GATE_SCRIPT_FAILED_DIR=<worktree dir>.failed.
line="$(head -n 1 "$t/faileddir" 2>/dev/null)"
fdir="$(sed -n 's/.* failed=\([^ ]*\) .*/\1/p' <<<"$line")" wdir="${line##* pwd=}"
[[ -n "$fdir" && "$fdir" == "$wdir.failed" ]] && ok "B6: gate-pr points the gate's kept failing output to <its dir>.failed" ||
  bad "B6: GATE_SCRIPT_FAILED_DIR from gate-pr: '$line'" "$t/faileddir"
# tooling/03 B1: the comment carries the gate's phase summary (the block after "Phase times").
body="$(awk '/^\*\*gate-pr:\*\*/ { f = 1 } f' "$t/e.out")"
summary="$(awk '/^Phase times:/ { f = 1 } /<details>/ { f = 0 } f' <<<"$body")"
grep -q "phase times, slowest first (total" <<<"$summary" && grep -Eq "^  [0-9]+\.[0-9]s  tests \(excluding e2e\)" <<<"$summary" &&
  grep -Eq "^  [0-9]+\.[0-9]s  rustfmt" <<<"$summary" && ok "B1: the gate-pr comment includes the phase summary" ||
  bad "B1: no phase summary in the comment" "$t/e.out"

# --- A gate that found no free slot is reported as busy, not as a failure of the head.
mkdir -p "$XDG_CACHE_HOME/reasoning-cache/gate-slots"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 30' "$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1" &
rpid=$!; pids+=("$rpid")
waitfile "$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1.raw" || bad "busy: raw locker never started"
rm -f "$STUB/posted"
set +e; (exec env -u GATE_PR_NO_COMMENT GATE_SLOT_WAIT=0 "$gate_pr" 7 test) >"$t/busy.out" 2>&1; rbusy=$?; set -e
[[ $rbusy == 75 && ! -e "$STUB/posted" ]] && grep -q "not run" "$t/busy.out" && grep -qi busy "$t/busy.out" && ! grep -q FAILED "$t/busy.out" &&
  ok "no free slot: gate-pr exits 75, says not run / busy, posts nothing" || bad "busy: exit $rbusy, posted: $(cat "$STUB/posted" 2>/dev/null | head -1)" "$t/busy.out"
cp "$gate_pr" "$here/../merge-pr" "$repo/scripts/"
set +e; (exec env GATE_SLOT_WAIT=0 GATE_PR_TARGET_DIR="$t/target5" "$here/../merge-pr" 7 "$real") >"$t/mbusy.out" 2>&1; rm=$?; set -e
[[ $rm == 75 ]] && grep -q "not run" "$t/mbusy.out" && grep -qi busy "$t/mbusy.out" && ! grep -q FAILED "$t/mbusy.out" &&
  ok "merge-pr passes gate-pr's 75 (busy, not run) through, not as FAILED" || bad "merge-pr busy: exit $rm" "$t/mbusy.out"
rm -f "$repo/scripts/gate-pr" "$repo/scripts/merge-pr"
killq "$rpid"

# Control: the same real gate run by hand does write a stamp, so the check above is not vacuous.
g -C "$repo" checkout -q "$real"
set +e; (exec env CARGO_TARGET_DIR="$t/target4" scripts/gate test) >"$t/g.out" 2>&1; rg=$?; set -e
[[ $rg == 0 && -s "$t/target4/gate-stamp/test" ]] && ok "control: a hand-run gate test does stamp" || bad "control: exit $rg" "$t/g.out"

exit "$fail"
