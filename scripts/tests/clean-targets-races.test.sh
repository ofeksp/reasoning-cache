#!/usr/bin/env bash
# gate-weight: 15
# Tests for scripts/clean-targets, part 2 of 3 (tooling/04 A5; slice tooling/02 G7, tooling/03 B7):
# a deletion renames the target aside under its locks, so a cargo build that starts meanwhile
# lands in a fresh dir or waits for the lock (real cargo); an interrupted test's deletion waiter
# ends by itself. Fixture: clean-targets.fixture.sh; part 1: clean-targets.test.sh.
# Run: scripts/tests/clean-targets-races.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
# shellcheck source=clean-targets.fixture.sh
. "$(dirname "$0")/clean-targets.fixture.sh"

bound=90
: >"$STUB/prs"
: >"$t/cargo.release" # build.rs does not wait in this file
decoys
# --- G7: a build into a new profile during a deletion lands in a fresh target, untouched ----------
mkwt newprofile --old
mktarget "$wts/newprofile/target"; backdate "$wts/newprofile"
rm -f "$t/hold2" "$t/hold2.held"
(cd "$repo" && CLEAN_TEST_HOLD_RENAMED="$t/hold2" exec "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/rename.out" 2>&1 &
rnpid=$!; pids+=("$rnpid")
waitfile "$t/hold2.held" || bad "G7: deletion never reached the renamed state" "$t/rename.out"
# C2: the renamed-aside dir is invisible to git while it exists (an interrupted deletion never
# dirties git status or the stamp key).
[[ -n "$(find "$wts/newprofile" -maxdepth 1 -name '.target.clean-targets-*')" ]] &&
  ! g -C "$wts/newprofile" status --porcelain --untracked-files=all | grep -q "clean-targets" &&
  ok "C2: git status does not show the renamed-aside dir" ||
  bad "C2: renamed dir visible: $(g -C "$wts/newprofile" status --porcelain --untracked-files=all | grep clean-targets | head -3)"
(cd "$crate" && exec env CARGO_HOME="$t/cargo-home" RUSTC="$real_rustc" CARGO_TARGET_DIR="$wts/newprofile/target" \
  "$real_cargo" build --offline --release -q) >"$t/rename-build.log" 2>&1 || bad "G7: release build failed" "$t/rename-build.log"
touch "$t/hold2"
wait "$rnpid" || true
[[ -n "$(find "$wts/newprofile/target/release" -name 'libsleepy*.rlib' 2>/dev/null)" ]] &&
  [[ -z "$(find "$wts/newprofile" -maxdepth 1 -name '.target.clean-targets-*')" ]] &&
  ok "G7: the old target was moved aside and deleted; the new build's output is intact" || bad "G7: new build damaged" "$t/rename.out"

# --- A cargo build that starts during a deletion waits for it, then builds ----------------------
mkwt racing --old
cargo_build "$wts/racing/target" "$t/race0.log" & # build once
wait $! || bad "race: first build failed" "$t/race0.log"
backdate "$wts/racing"
rm -f "$t/hold" "$t/hold.held" "$t/cargo.started"
(cd "$repo" && CLEAN_TEST_HOLD="$t/hold" exec "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/race.out" 2>&1 &
rpid=$!; pids+=("$rpid")
waitfile "$t/hold.held" || bad "race: deletion never held the locks" "$t/race.out"
touch "$crate/src/lib.rs" # make the next build do work
(cd "$crate" && exec env CARGO_HOME="$t/cargo-home" RUSTC="$real_rustc" CARGO_TARGET_DIR="$wts/racing/target" \
  "$real_cargo" build --offline) >"$t/race1.log" 2>&1 &
bpid=$!; pids+=("$bpid")
i=0; until grep -qi "blocking" "$t/race1.log" 2>/dev/null || ((i++ > 200)); do sleep 0.1; done
alive "$bpid" && grep -qi "blocking" "$t/race1.log" && ok "race: a cargo build started during the deletion waits for its lock" ||
  bad "race: cargo did not wait" "$t/race1.log"
touch "$t/hold"
set +e; wait "$rpid"; rr=$?; wait "$bpid"; rb=$?; set -e
[[ $rb == 0 && -d "$wts/racing/target/debug" ]] && ok "race: after the deletion the waiting build succeeds" ||
  bad "race: build exit $rb (clean-targets exit $rr)" "$t/race1.log" "$t/race.out"

# --- tooling/03 B7: an interrupted test's CLEAN_TEST_HOLD(_RENAMED) waiter ends by itself -------
# kill -9 of clean-targets while its deletion waits; once the hold file's dir is gone the waiter
# exits and frees the target's cargo lock.
for knob in CLEAN_TEST_HOLD CLEAN_TEST_HOLD_RENAMED; do
  mkwt "intr-$knob" --old; mktarget "$wts/intr-$knob/target"; backdate "$wts/intr-$knob"
  hd="$t/holddir-$knob"; mkdir -p "$hd"
  (cd "$repo" && exec env "$knob=$hd/hold" "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/intr.out" 2>&1 &
  ipid=$!; pids+=("$ipid")
  waitfile "$hd/hold.held" || bad "B7: $knob: the deletion never waited" "$t/intr.out"
  # The waiting deletion (clean-targets' perl child) ends once its hold dir is gone; if not, it is
  # killed so the test goes on.
  hw="$(waiter "$ipid")" || bad "B7: $knob: fixture: no single waiter seen" "$t/intr.out"
  [[ -z "$hw" ]] || pids+=("$hw")
  kill -9 "$ipid"; wait "$ipid" 2>/dev/null || true
  rm -rf "$hd"
  { [[ -n $hw ]] && within "$bound" dead "$hw"; } &&
    ok "B7: $knob: after kill -9, the waiter ends once its dir is gone (its locks with it)" ||
    { bad "B7: $knob: the waiting deletion (pid $hw) still runs $bound s after the hold dir went away" \
      "$t/intr.out"; [[ -z $hw ]] || kill -9 "$hw"; }
done

# Each end condition of the waiter on its own (reviewer-tests round 2, m2).
# (a) clean-targets alive, the hold file's dir removed: the deletion goes on at once.
mkwt rhold1 --old; mktarget "$wts/rhold1/target"; backdate "$wts/rhold1"
hd="$t/rholddir1"; mkdir -p "$hd"
(cd "$repo" && exec env CLEAN_TEST_HOLD="$hd/hold" "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/rh1.out" 2>&1 &
cpid=$!; pids+=("$cpid")
waitfile "$hd/hold.held" || bad "B7 (a): never waited" "$t/rh1.out"
rm -rf "$hd"
within "$bound" dead "$cpid" && ok "B7: hold dir removed while clean-targets runs: it finishes" ||
  { bad "B7 (a): clean-targets still waiting $bound s after the hold dir went away" "$t/rh1.out"
    hw="$(waiter "$cpid")" && kill -9 "$hw"; kill -9 "$cpid"; }
wait "$cpid" 2>/dev/null || true
# (b) clean-targets killed, the hold dir kept: the waiter ends by itself (before and after the rename).
for knob in CLEAN_TEST_HOLD CLEAN_TEST_HOLD_RENAMED; do
  mkwt "rhold2-$knob" --old; mktarget "$wts/rhold2-$knob/target"; backdate "$wts/rhold2-$knob"
  hd="$t/rholddir2-$knob"; mkdir -p "$hd"
  (cd "$repo" && exec env "$knob=$hd/hold" "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/rh2.out" 2>&1 &
  cpid=$!; pids+=("$cpid")
  waitfile "$hd/hold.held" || bad "B7 (b): $knob: never waited" "$t/rh2.out"
  hw="$(waiter "$cpid")" || bad "B7 (b): $knob: fixture: no single waiter seen" "$t/rh2.out"
  [[ -z "$hw" ]] || pids+=("$hw")
  kill -9 "$cpid"; wait "$cpid" 2>/dev/null || true
  { [[ -n $hw ]] && within "$bound" dead "$hw"; } &&
    ok "B7: $knob: clean-targets killed, hold dir kept: the waiter ends" ||
    { bad "B7 (b): $knob: waiter (pid $hw) still running $bound s after clean-targets died" \
      "$t/rh2.out"; [[ -z $hw ]] || kill -9 "$hw"; }
  rm -rf "$hd"
done

decoys_ok && ok "Bounds: decoys survive every run" || bad "Bounds: decoy touched at the end"
exit "$fail"
