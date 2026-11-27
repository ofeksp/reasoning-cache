#!/usr/bin/env bash
# gate-weight: 60
# Tests for scripts/clean-targets (slice tooling/02, B2-B6, the "in use", "facts fail closed" and
# "path safety" rules, Bounds), part 1 of 3 (tooling/04 A5): options, --dry-run, --after-merge,
# the facts that fail closed, and a normal run over the full fixture of worktrees, review copies,
# gate-pr leftovers and in-use conditions (one checked by a real cargo build, so the build lock
# path is proved against real cargo). Parts 2 and 3: clean-targets-races.test.sh,
# clean-targets-more.test.sh; the shared fixture: clean-targets.fixture.sh.
# Run: scripts/tests/clean-targets.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
# shellcheck source=clean-targets.fixture.sh
. "$(dirname "$0")/clean-targets.fixture.sh"

# B2 merged: a merged PR at the tip (merged into origin main) -> deleted.
mkwt merged --push
# B2 merged under another name: the local branch differs from the PR's head branch (pushed with
# HEAD:<slice-branch>), and a detached checkout of a merged head -> both deleted.
mkwt renamed --push
mkwt detached --push
g -C "$wts/detached" checkout -q --detach
# B2: a merged PR whose head is an older commit than the tip -> kept.
mkwt moved --push
moved_old="$(tip moved)"
echo more >"$wts/moved/more.txt"; (cd "$wts/moved" && g add -A && g commit -qm more)
# B2: an open PR, recent commit -> kept.
mkwt open --push
# B2 gone: upstream deleted on origin -> deleted (gone2 is kept while the fetch fails).
mkwt gone --push
mkwt gone2 --push
# B2: never pushed, no PR -> kept.
mkwt fresh
# B2: at a commit that is in origin/main (the base) but is no merged PR's head, with untracked files (this
# fixture's base does not ignore target/), so not finished either (tooling/04 A1) -> kept.
g -C "$repo" worktree add -q -b behind "$wts/behind" "$base"
# B2: at a merged PR's head that never reached origin/main (gh says merged, git disagrees) -> kept.
mkwt notinmain --push
# B2 idle: everything dated 2020 -> deleted; with an untracked file, so B5 lists it as dirty.
mkwt idle --old
echo scratch >"$wts/idle/untracked.txt"
# In-use fixtures: all idle (would be deleted), each kept by one in-use condition.
mkwt usecargo --old
mkwt useslot --old
mkwt staleslot --old
mkwt usecwd --old
# (A fresh file makes a worktree active, not idle: this one is gone instead.)
mkwt usefresh --push
# Path safety: a worktree whose target is a symlink (to a decoy) is skipped.
mkwt symlink --old
# A worktree that sets its own target dir is skipped (G11: also as a dotted key, in a parent
# dir's config, or when git tracks files under target/).
mkwt owntarget --old
mkdir -p "$wts/owntarget/.cargo"
printf '[build]\ntarget-dir = "elsewhere"\n' >"$wts/owntarget/.cargo/config.toml"
mkwt dotted --old
mkdir -p "$wts/dotted/.cargo"
printf 'build.target-dir = "out"\n' >"$wts/dotted/.cargo/config.toml"
mkdir -p "$t/wtp/.cargo"; printf '[build]\ntarget-dir = "/elsewhere"\n' >"$t/wtp/.cargo/config.toml"
g -C "$repo" worktree add -q -b parentcfg "$t/wtp/parentcfg" "$base"
mkwt trackedtarget --old
mkdir -p "$wts/trackedtarget/target"; echo keep >"$wts/trackedtarget/target/keep.txt"
(cd "$wts/trackedtarget" && g add -f target/keep.txt && old g commit -qm tracked)
# G2: a registered worktree moved away by hand; another repository's checkout now sits at its path.
mkwt movedaway --old
mv "$wts/movedaway" "$t/movedaway-real"
g init -q "$wts/movedaway"; echo other >"$wts/movedaway/other.txt"
(cd "$wts/movedaway" && g add -A && old g commit -qm other)
# G10: a never-pushed branch created from another remote branch (tracks it), and a branch that
# tracks its own name on a remote other than origin: neither is gone when those branches go.
g -C "$t/hub" branch othersrc main && g -C "$t/hub" push -q origin othersrc
g -C "$repo" fetch -q origin
g -C "$repo" worktree add -q -b tracksother "$wts/tracksother" origin/othersrc
g -C "$repo" remote add fork "$t/origin.git"
mkwt forkremote
g -C "$wts/forkremote" push -q -u fork forkremote
# Idle rule: every file old but a recent commit -> not idle, kept.
mkwt recentcommit
# Held build lock under a target triple (every profile and triple counts).
mkwt usetriple --old
# G15: merged, but its PR is past the end of a truncated gh list.
mkwt oldmerged --push
# G12: an unrelated registered worktree whose dir is gone keeps its record.
g -C "$repo" worktree add -q --detach "$t/vanishing" "$base"
rm -rf "$t/vanishing"

for w in merged renamed detached moved open gone gone2 fresh behind notinmain idle usecargo useslot staleslot usecwd \
  usefresh owntarget dotted trackedtarget movedaway tracksother forkremote recentcommit usetriple oldmerged; do
  mktarget "$wts/$w/target"
done
mktarget "$t/wtp/parentcfg/target"
mkdir -p "$wts/usetriple/target/x86_64-unknown-linux-gnu/debug" "$wts/usecwd/crates/x"
: >"$wts/usetriple/target/x86_64-unknown-linux-gnu/debug/.cargo-lock"
# 300 rustc incremental session locks in a merged target (G6: not held, so no fd exhaustion).
for i in $(seq 1 300); do mkdir -p "$wts/merged/target/debug/incremental/c$i"; : >"$wts/merged/target/debug/incremental/c$i/s-$i.lock"; done
# A leftover of an interrupted deletion (dead pid) in idle: the next run removes it (G7).
mkdir -p "$wts/idle/.target.clean-targets-999999/debug"; echo x >"$wts/idle/.target.clean-targets-999999/debug/f"
# The idle ones: every file of the worktree dated 2020 too.
for w in idle usecargo useslot staleslot usecwd symlink owntarget dotted trackedtarget movedaway recentcommit \
  usetriple; do backdate "$wts/$w"; done
backdate "$t/wtp" "$t/movedaway-real" "$wts/merged/target"
# Recently built (fresh files) for the kept, non-idle ones.
touch "$wts/open/target/debug/deps/libbig.rlib" "$wts/moved/target/debug/deps/libbig.rlib" \
  "$wts/fresh/target/debug/deps/libbig.rlib"
mkdir -p "$t/decoy/inner"; echo keep >"$t/decoy/inner/file"
ln -s "$t/decoy" "$wts/symlink/target"
# The main checkout's own target: idle, never deleted.
mktarget "$repo/target"

# "GitHub": PR 1 (merged) merged into main, branch gone deleted, PR heads recorded for gh.
g -C "$t/hub" fetch -q origin
g -C "$t/hub" merge -q --no-ff -m "Merge PR 1" "origin/merged"
g -C "$t/hub" merge -q --no-ff -m "Merge PR 4" "origin/renamed"
g -C "$t/hub" merge -q --no-ff -m "Merge PR 5" "origin/detached"
g -C "$t/hub" push -q origin main
g -C "$t/hub" merge -q --no-ff -m "Merge PR 40" "origin/oldmerged"
g -C "$t/hub" push -q origin main
g -C "$t/hub" push -q origin --delete gone gone2 usefresh othersrc forkremote
{
  echo "1${tab}MERGED${tab}merged${tab}$(tip merged)${tab}false"
  echo "2${tab}MERGED${tab}moved${tab}$moved_old${tab}false"
  echo "3${tab}OPEN${tab}open${tab}$(tip open)${tab}false"
  echo "4${tab}MERGED${tab}slice/renamed${tab}$(tip renamed)${tab}false"
  echo "5${tab}MERGED${tab}detached${tab}$(tip detached)${tab}false"
  echo "6${tab}MERGED${tab}fork-branch${tab}$(tip moved)${tab}true"
  echo "7${tab}MERGED${tab}notinmain${tab}$(tip notinmain)${tab}false"
  echo "11${tab}MERGED${tab}x${tab}$FAKE${tab}false"
  echo "12${tab}OPEN${tab}y${tab}$FAKE${tab}false"
  echo "13${tab}OPEN${tab}z${tab}$FAKE${tab}false"
  echo "21${tab}MERGED${tab}r21${tab}$FAKE${tab}false"
  echo "22${tab}MERGED${tab}r22${tab}$FAKE${tab}false"
  echo "23${tab}MERGED${tab}r23${tab}$FAKE${tab}false"

} >"$STUB/prs"

# Review copies: PR 11 merged -> deleted; PR 12 open and recent -> kept; PR 13 open but idle ->
# deleted. A dir that only looks similar (no PR number) is out of scope.
for d in review-rt-11 review-rt-12 review-rt-13 review-decoy; do
  mkdir -p "$tmp/$d/target/debug"; echo x >"$tmp/$d/file"; : >"$tmp/$d/target/debug/.cargo-lock"
  echo "$FAKE" >"$tmp/$d/.review-head"
done
backdate "$tmp/review-rt-13" "$tmp/review-decoy"
dayold "$tmp/review-rt-11" "$tmp/review-rt-12"
# G1: dirs named like a copy of merged PR 11 that review-copy did not make: a linked worktree with
# uncommitted work, a plain git checkout (with a .review-head), a dir without .review-head; and a
# gate-pr-named dir without gate-pr's .alive marker. All survive every run.
g -C "$repo" worktree add -q --detach "$tmp/review-wip-11" "$base"
echo "work in progress" >"$tmp/review-wip-11/uncommitted.txt"
g init -q "$tmp/review-git-11"; echo "$FAKE" >"$tmp/review-git-11/.review-head"; echo w >"$tmp/review-git-11/work.txt"
mkdir -p "$tmp/review-nohead-11"; echo w >"$tmp/review-nohead-11/notes.md"
mkdir -p "$tmp/gate-pr-22.ZzZz99"; echo w >"$tmp/gate-pr-22.ZzZz99/notes.md"
backdate "$tmp/review-wip-11" "$tmp/review-git-11" "$tmp/review-nohead-11" "$tmp/gate-pr-22.ZzZz99"
# A valid copy of PR 11 (deleted by the --after-merge 11 run below).
rcopy review-ok-11
# G3: copies of merged PRs in use: one written just now, one with a process in a subdirectory.
rcopy review-rt-21; echo now >"$tmp/review-rt-21/sub/draft.md"
rcopy review-rt-22
# Decoys out of scope: a target under HOME, a target dir directly in TMPDIR.
mktarget "$HOME/target"
mktarget "$tmp/target"

# A dead gate-pr run's leftovers: its registered worktree, its log, its alive file.
dead="$tmp/gate-pr-21.AbCd12"
g -C "$repo" worktree add -q --detach "$dead" "$base"
mktarget "$dead/target"
echo log >"$dead.log"; : >"$dead.alive"
backdate "$dead" "$dead.log" "$dead.alive"

# The gate-pr target (2 MB) with its lock file.
gpt="$cache/gate-pr-target"
mktarget "$gpt"
dd if=/dev/zero of="$gpt/debug/deps/libmore.rlib" bs=1024 count=1024 2>/dev/null
backdate "$gpt"
: >"$gpt.lock"

# everything that must exist after every run (decoys, symlink target, main checkout's target).
decoys_ok() {
  [[ -f "$t/decoy/inner/file" && -L "$wts/symlink/target" && -f "$repo/target/debug/deps/libbig.rlib" &&
    -f "$HOME/target/debug/deps/libbig.rlib" && -f "$tmp/target/debug/deps/libbig.rlib" &&
    -f "$tmp/review-decoy/file" && -f "$wts/owntarget/target/debug/deps/libbig.rlib" &&
    -f "$tmp/review-wip-11/uncommitted.txt" && -f "$tmp/review-git-11/work.txt" &&
    -f "$tmp/review-nohead-11/notes.md" && -f "$tmp/gate-pr-22.ZzZz99/notes.md" ]]
}
exists() { [[ -e "$1" ]]; }
for w in merged moved open gone fresh idle; do
  exists "$wts/$w/target/debug/deps/libbig.rlib" || bad "fixture: $w target missing"
done

# --- B6: options --------------------------------------------------------------------------------
for args in "--bogus" "--days" "--days x" "--days -1" "--days 1.5" "--gate-pr-cap-gb" "--gate-pr-cap-gb abc" \
  "--days 1234567" "--after-merge" "--after-merge 5" "--after-merge x $base" "--after-merge 5 abc" extra; do
  # shellcheck disable=SC2086 # split on purpose
  run_ct opt.out $args
  [[ $rc == 64 ]] && ok "B6: '$args' exits 64" || bad "B6: '$args' exited $rc" "$t/opt.out"
done
for v in abc 0 -5 1.5; do
  set +e; (cd "$repo" && CLEAN_RECENT_MIN="$v" exec "$scripts/clean-targets" --dry-run) >"$t/opt.out" 2>&1; rc=$?; set -e
  [[ $rc == 64 ]] && ok "B6: CLEAN_RECENT_MIN=$v exits 64" || bad "B6: CLEAN_RECENT_MIN=$v exited $rc" "$t/opt.out"
done
run_ct help.out --help
[[ $rc == 0 ]] && has help.out "--dry-run" && has help.out "belong to a full run" && ok "B6: --help prints the usage" || bad "B6: --help exited $rc" "$t/help.out"
# Options of the other mode (quality/03, A4), "<args>|<words the message contains>": refused
# before any discovery, so outside a git repository too.
mkdir -p "$t/nogit"
for row in "--also-head $base|--also-head --after-merge" "--dry-run --also-head $base|--also-head --after-merge" \
  "--after-merge 5 $base --days 7|--days --after-merge" "--days 7 --after-merge 5 $base|--days --after-merge" \
  "--after-merge 5 $base --gate-pr-cap-gb 20|--gate-pr-cap-gb --after-merge" \
  "--after-merge 5 $base --after-merge 6 $base|--after-merge once"; do
  args="${row%|*}" named=1
  # shellcheck disable=SC2086 # split on purpose
  set +e; (cd "$t/nogit" && GIT_CEILING_DIRECTORIES="$t" exec "$scripts/clean-targets" $args) >"$t/opt.out" 2>&1; rc=$?; set -e
  for o in ${row#*|}; do has opt.out "$o" || named=0; done
  [[ $rc == 64 && $named == 1 ]] && ok "A4: '${args//$base/<sha>}' exits 64 naming ${row#*|}" ||
    bad "A4: '${args//$base/<sha>}' exited $rc" "$t/opt.out"
done
calls="$(cat "$STUB/calls" 2>/dev/null || true)"
run_ct alsohead.out --also-head "$base"
[[ $rc == 64 && "$(cat "$STUB/calls" 2>/dev/null || true)" == "$calls" ]] &&
  exists "$wts/merged/target/debug/deps/libbig.rlib" && exists "$wts/idle/target/debug/deps/libbig.rlib" &&
  ok "A4: --also-head without --after-merge deletes nothing and calls no gh" || bad "A4: --also-head alone (rc $rc)" "$t/alsohead.out"

# --- In-use conditions --------------------------------------------------------------------------
# A real cargo build into usecargo's target, held in build.rs until $t/cargo.release exists.
cargo_build "$wts/usecargo/target" "$t/cargo.log" &
cpid=$!; pids+=("$cpid")
waitfile "$t/cargo.started" || bad "fixture: the real cargo build never reached build.rs" "$t/cargo.log"
backdate "$wts/usecargo/target" # only the lock keeps it, not fresh files

# A live gate slot naming useslot: a holder that keeps the slot's flock and records its own pid.
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  truncate($f, 0); print $f "pid=$$ level=test start=2026-11-23T00:00:00 worktree=$ARGV[1]\n"; close STDOUT;
  $f->flush; open(my $m, ">", "$ARGV[0].ready") or die; close $m; '"$hold_pl" "$slots/slot-1" "$wts/useslot" &
spid=$!; pids+=("$spid")
waitfile "$slots/slot-1.ready" || bad "fixture: slot holder never started"
# A stale slot record (dead pid, lock free) naming staleslot: not in use.
echo "pid=999999 level=test start=2026-11-23T00:00:00 worktree=$wts/staleslot" >"$slots/slot-2"
# A process with its cwd in a subdirectory of usecwd (as tests run in their crate dir).
(cd "$wts/usecwd/crates/x" && exec perl -e "$hold_pl") &
wpid=$!; pids+=("$wpid")
# A file deep in usefresh's target rewritten in place (no directory mtime changes).
touch "$wts/usefresh/target/debug/deps/libbig.rlib"
# A held build lock under a target triple of usetriple.
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", $ARGV[1]) or die; close $m; '"$hold_pl" "$wts/usetriple/target/x86_64-unknown-linux-gnu/debug/.cargo-lock" "$t/triple.raw" &
tpid=$!; pids+=("$tpid")
waitfile "$t/triple.raw" || bad "fixture: triple lock holder never started"
# A process in a subdirectory of the in-use review copy review-rt-22.
(cd "$tmp/review-rt-22/sub" && exec perl -e "$hold_pl") &
cpid22=$!; pids+=("$cpid22")

# --- B6: --dry-run deletes nothing --------------------------------------------------------------
snapshot() { (cd "$t" && find wt tmp cache repo/target home decoy -print 2>/dev/null | LC_ALL=C sort); }
before="$(snapshot)"
run_ct dry.out --dry-run
after="$(snapshot)"
[[ "$before" == "$after" ]] && ok "B6: --dry-run deletes nothing" ||
  bad "B6: --dry-run changed: $(diff <(echo "$before") <(echo "$after") | head -5)" "$t/dry.out"
has dry.out "would delete $wts/merged/target" && has dry.out "would delete $wts/idle/target" &&
  has dry.out "would delete $tmp/review-rt-11" && grep -q "would free" "$t/dry.out" &&
  ok "B6: --dry-run lists what it would delete and the space it would free" || bad "B6: dry-run listing" "$t/dry.out"
[[ $rc == 0 ]] && ok "B6: --dry-run exits 0 when every fact was established" || bad "B6: dry-run exit $rc" "$t/dry.out"

# --- --after-merge: provenance (G1) and its own fact checks -------------------------------------
# C1 (reviewer-tests X-NEST): a real copy holding a registered worktree, one holding a clone, and
# C3: a copy whose .review-head is not a 40-hex SHA. All kept, in both modes.
rcopy review-nest-11
g -C "$repo" worktree add -q --detach "$tmp/review-nest-11/wt" "$base"
echo precious >"$tmp/review-nest-11/wt/uncommitted.txt"
backdate "$tmp/review-nest-11"
rcopy review-clone-11
g init -q "$tmp/review-clone-11/deep/repo"; echo precious >"$tmp/review-clone-11/deep/repo/work.txt"
backdate "$tmp/review-clone-11"
rcopy review-badhead-11; echo junk >"$tmp/review-badhead-11/.review-head"; backdate "$tmp/review-badhead-11"
nested_ok() {
  [[ -f "$tmp/review-nest-11/wt/uncommitted.txt" && -f "$tmp/review-clone-11/deep/repo/work.txt" &&
    -f "$tmp/review-badhead-11/file" ]]
}
echo "MERGED${tab}x${tab}$FAKE${tab}false" >"$STUB/view-11"
run_ct am11.out --after-merge 11 "$FAKE"
nested_ok && grep -F "review-nest-11" "$t/am11.out" | grep -qi "worktree" && grep -F "review-clone-11" "$t/am11.out" | grep -q ".git" &&
  ok "C1: --after-merge keeps a copy holding a registered worktree or a clone" || bad "C1: nested worktree/clone deleted" "$t/am11.out"
grep -F "review-badhead-11" "$t/am11.out" | grep -qi "SHA" && ok "C3: a copy whose .review-head is not a SHA is skipped" ||
  bad "C3: bad .review-head" "$t/am11.out"
[[ $rc == 0 && ! -e "$tmp/review-ok-11" ]] && ok "--after-merge 11 deletes the PR's real review copy" || bad "after-merge 11, exit $rc" "$t/am11.out"
decoys_ok && grep -F "$tmp/review-wip-11" "$t/am11.out" | grep -qi "worktree\|review-head\|git checkout" &&
  ok "G1: --after-merge keeps a linked worktree, a git checkout and a dir without .review-head named like copies" ||
  bad "G1: after-merge deleted a non-copy" "$t/am11.out"
echo "OPEN${tab}y${tab}$FAKE${tab}false" >"$STUB/view-12"
run_ct am12.out --after-merge 12 "$FAKE"
[[ $rc != 0 && -f "$tmp/review-rt-12/file" ]] && ok "--after-merge of a PR that is not merged: nothing deleted, exit 1" || bad "after-merge 12, exit $rc" "$t/am12.out"
echo "MERGED${tab}z${tab}$base${tab}false" >"$STUB/view-13"
run_ct am13.out --after-merge 13 "$FAKE"
[[ $rc != 0 && -f "$tmp/review-rt-13/file" ]] && ok "--after-merge at another SHA than the PR's head: nothing deleted, exit 1" || bad "after-merge 13, exit $rc" "$t/am13.out"

# --- Facts fail closed: no origin -> merged and gone are not cleaned, exit non-zero --------------
g -C "$repo" remote set-url origin "$t/no-such-origin.git"
run_ct nofetch.out --gate-pr-cap-gb 100
g -C "$repo" remote set-url origin "$t/origin.git"
[[ $rc != 0 ]] && exists "$wts/merged/target/debug/deps/libbig.rlib" && exists "$wts/gone/target/debug/deps/libbig.rlib" && exists "$wts/gone2/target/debug/deps/libbig.rlib" &&
  grep -qi "warning.*fetch" "$t/nofetch.out" && ok "facts: fetch fails -> merged and gone kept, warning, non-zero exit" ||
  bad "facts: fetch failure, exit $rc" "$t/nofetch.out"
decoys_ok && ok "Bounds: decoys survive (no fetch)" || bad "Bounds: decoy touched (no fetch)" "$t/nofetch.out"

# (That run deleted the merged review copy: gh worked. Put it back for the next one.)
rcopy review-rt-11

# --- Facts fail closed: gh fails -> merged worktree and merged review copy kept -------------------
touch "$STUB/fail"
run_ct nogh.out --gate-pr-cap-gb 100
rm -f "$STUB/fail"
[[ $rc != 0 ]] && exists "$wts/merged/target/debug/deps/libbig.rlib" && exists "$tmp/review-rt-11/file" &&
  grep -qi "warning.*gh" "$t/nogh.out" && ok "facts: gh fails -> merged worktree and merged review copy kept, non-zero exit" ||
  bad "facts: gh failure, exit $rc" "$t/nogh.out"
[[ ! -e "$wts/gone/target" && ! -e "$wts/gone2/target" ]] && ok "B2: gone (upstream deleted on origin) targets deleted (need no gh)" ||
  bad "B2: gone target kept" "$t/nogh.out"
[[ ! -e "$wts/idle/target" ]] && ok "B2: idle target deleted (needs neither gh nor the fetch)" ||
  bad "B2: idle kept" "$t/nogh.out"
decoys_ok && ok "Bounds: decoys survive (no gh)" || bad "Bounds: decoy touched (no gh)" "$t/nogh.out"

# --- Facts fail closed: origin/main missing -> merged and gone are not cleaned --------------------
mainref="$(g -C "$t/origin.git" rev-parse refs/heads/main)"
g -C "$t/origin.git" update-ref -d refs/heads/main
run_ct nomain.out --gate-pr-cap-gb 100
g -C "$t/origin.git" update-ref refs/heads/main "$mainref"
[[ $rc != 0 ]] && exists "$wts/merged/target/debug/deps/libbig.rlib" && grep -qi "warning.*origin/main" "$t/nomain.out" &&
  ok "facts: origin/main missing -> merged kept, warning, non-zero exit" || bad "facts: no origin/main, exit $rc" "$t/nomain.out"

# --- A normal run -------------------------------------------------------------------------------
run_ct run.out --gate-pr-cap-gb 100
[[ $rc == 0 ]] && ok "normal run exits 0" || bad "normal run exited $rc" "$t/run.out"
[[ ! -e "$wts/merged/target" && -f "$wts/merged/merged.txt" ]] && ok "B2: merged (PR merged at the tip) target deleted, worktree kept" ||
  bad "B2: merged target" "$t/run.out"
exists "$wts/moved/target/debug/deps/libbig.rlib" && ok "B2: merged PR at another SHA than the tip (and a cross-repository PR at the tip): kept" || bad "B2: moved deleted" "$t/run.out"
exists "$wts/behind/target/debug/deps/libbig.rlib" && ok "B2/A1: a commit in origin/main that is no merged PR's head, with untracked files: kept" ||
  bad "B2: behind deleted" "$t/run.out"
exists "$wts/notinmain/target/debug/deps/libbig.rlib" && ok "B2: a merged PR's head that is not in origin/main: kept" ||
  bad "B2: notinmain deleted" "$t/run.out"
[[ ! -e "$wts/renamed/target" && ! -e "$wts/detached/target" ]] &&
  ok "B2: merged at the tip under another local branch name, or detached: deleted" || bad "B2: renamed/detached kept" "$t/run.out"
exists "$wts/open/target/debug/deps/libbig.rlib" && ok "B2: open, recently built: kept" || bad "B2: open deleted" "$t/run.out"
exists "$wts/fresh/target/debug/deps/libbig.rlib" && ok "B2: never pushed, no PR: kept" || bad "B2: fresh deleted" "$t/run.out"
exists "$repo/target/debug/deps/libbig.rlib" && ok "B2: the main checkout's target is never deleted" || bad "B2: main target deleted" "$t/run.out"
[[ ! -e "$wts/staleslot/target" ]] && ok "in use: a stale slot record (dead pid, free lock) does not keep a target" ||
  bad "in use: staleslot kept" "$t/run.out"
check_kept() { # <name> <reason pattern>
  if exists "$wts/$1/target/debug/deps/libbig.rlib" && grep -F "$wts/$1/target" "$t/run.out" | grep -qi -- "$2"; then
    ok "in use: $1 kept ($2)"
  else bad "in use: $1 not kept with reason '$2'" "$t/run.out"; fi
}
check_kept usecargo "cargo build"
check_kept useslot "gate slot"
check_kept usecwd "current directory"
check_kept usefresh "written in the last"
check_kept usetriple "cargo build"
grep -F "$tmp/review-rt-21" "$t/run.out" | grep -qi "written in the last" && [[ -f "$tmp/review-rt-21/sub/draft.md" ]] &&
  ok "G3: a review copy of a merged PR written just now is kept" || bad "G3: busy copy" "$t/run.out"
grep -F "$tmp/review-rt-22" "$t/run.out" | grep -qi "current directory" && [[ -d "$tmp/review-rt-22" ]] &&
  ok "G3: a review copy of a merged PR with a process in a subdirectory is kept" || bad "G3: cwd copy" "$t/run.out"
exists "$wts/merged/target" || ok "G6: a target with 300 incremental locks is deleted under ulimit -n 200"
exists "$wts/merged/target" && bad "G6: merged target with many locks kept" "$t/run.out"
[[ ! -e "$wts/idle/.target.clean-targets-999999" ]] && ok "G7: a leftover of an interrupted deletion is removed" ||
  bad "G7: leftover kept" "$t/run.out"
for w in dotted trackedtarget movedaway tracksother forkremote recentcommit; do
  exists "$wts/$w/target/debug/deps/libbig.rlib" || bad "kept: $w target deleted" "$t/run.out"
done
exists "$t/wtp/parentcfg/target/debug/deps/libbig.rlib" || bad "kept: parentcfg target deleted" "$t/run.out"
grep -F "$wts/dotted" "$t/run.out" | grep -q "target-dir" && grep -F "$t/wtp/parentcfg" "$t/run.out" | grep -q "target-dir" &&
  grep -F "$wts/trackedtarget" "$t/run.out" | grep -q "tracks files under target" && [[ -f "$wts/trackedtarget/target/keep.txt" ]] &&
  ok "G11: dotted target-dir, a parent dir's config and tracked files under target/ skip the worktree" || bad "G11" "$t/run.out"
grep -F "$wts/movedaway" "$t/run.out" | grep -qi "not this repository" &&
  ok "G2: the checkout at a moved worktree's old path (another repository) keeps its target" || bad "G2" "$t/run.out"
exists "$wts/tracksother/target/debug/deps/libbig.rlib" && exists "$wts/forkremote/target/debug/deps/libbig.rlib" &&
  ok "G10: a branch tracking another branch, or its own name on another remote, is not gone" || bad "G10" "$t/run.out"
exists "$wts/recentcommit/target/debug/deps/libbig.rlib" && ok "idle: old files but a recent commit is not idle" || bad "idle: recentcommit deleted" "$t/run.out"
g -C "$repo" worktree list --porcelain | grep -qF "$t/vanishing" && ok "G12: an unrelated unavailable worktree keeps its record" ||
  bad "G12: unrelated worktree record pruned" "$t/run.out"
grep -F "$wts/symlink/target" "$t/run.out" | grep -qi "symlink" && ok "path safety: a symlinked target is skipped with a reason" ||
  bad "path safety: symlink not reported" "$t/run.out"
grep -F "$wts/owntarget" "$t/run.out" | grep -q "target-dir" && ok "path safety: a worktree with its own target dir is skipped" ||
  bad "path safety: owntarget not reported" "$t/run.out"
decoys_ok && ok "Bounds/path safety: decoys, the symlink's target and the main checkout's target survive" || bad "Bounds: decoy touched" "$t/run.out"
[[ ! -e "$tmp/review-rt-11" ]] && ok "B3: review copy of a merged PR deleted" || bad "B3: review-rt-11 kept" "$t/run.out"
exists "$tmp/review-rt-12/file" && ok "B3: review copy of an open, recent PR kept" || bad "B3: review-rt-12 deleted" "$t/run.out"
[[ ! -e "$tmp/review-rt-13" ]] && ok "B3: idle review copy deleted" || bad "B3: review-rt-13 kept" "$t/run.out"
[[ ! -e "$dead" && ! -e "$dead.log" && ! -e "$dead.alive" ]] && ok "B3: a dead gate-pr run's dir, log and alive file removed" ||
  bad "B3: dead gate-pr leftovers: $(ls -d "$dead"* 2>&1)" "$t/run.out"
! g -C "$repo" worktree list --porcelain | grep -qF "$dead" && ok "B3: the dead gate-pr worktree is deregistered" ||
  bad "B3: still registered" "$t/run.out"
exists "$gpt/debug/deps/libbig.rlib" && ok "B4: gate-pr target below the cap is left alone" || bad "B4: trimmed below the cap" "$t/run.out"
grep -q "freed" "$t/run.out" && ok "B6: the run ends with the space freed" || bad "B6: no freed line" "$t/run.out"
# B5: stale worktrees listed, never deleted.
sed -n '/stale worktree/,$p' "$t/run.out" >"$t/stale.out"
grep -A2 -F "$wts/idle" "$t/stale.out" | grep -qi "uncommitted changes: yes" && [[ -f "$wts/idle/untracked.txt" ]] &&
  ok "B5: a stale worktree with uncommitted changes is listed with that flag and still exists" || bad "B5: idle listing" "$t/stale.out"
grep -A2 -F "$wts/merged" "$t/stale.out" | grep -qi "merged" && grep -A2 -F "$wts/merged" "$t/stale.out" | grep -qi "last activity" &&
  ok "B5: a merged worktree is listed with its branch state and last activity" || bad "B5: merged listing" "$t/stale.out"
# M5/09b B3 (reviewer-tests r1 m2): merged comes before finished. This worktree is both (its PR's
# merge commit contains its HEAD), and it keeps the merged reason and PR number.
grep -A2 -xF "  $wts/merged" "$t/stale.out" | grep -qF ": merged (PR #1 at its HEAD);" &&
  ok "09b B3: a merged worktree that is also finished keeps the merged reason" || bad "09b B3: merged vs finished order" "$t/stale.out"
grep -A2 -F "$wts/gone" "$t/stale.out" | grep -qi "gone" && ok "B5: a gone worktree is listed" || bad "B5: gone listing" "$t/stale.out"
grep -A2 -F "$wts/idle" "$t/stale.out" | grep -qi "unpushed commits: 1" && ! grep -qF "$wts/open" "$t/stale.out" && ! grep -qF "$wts/fresh" "$t/stale.out" &&
  ok "B5: listing shows unpushed state; active worktrees are not listed" || bad "B5: listing" "$t/stale.out"
exists "$wts/merged/merged.txt" && exists "$wts/idle/idle.txt" && ok "B5: no worktree deleted" || bad "B5: a worktree was deleted"

# Released in-use conditions: the same fixtures are now deleted (so the conditions were what kept them).
touch "$t/cargo.release"; wait "$cpid" || bad "fixture: the real cargo build failed" "$t/cargo.log"
kill -9 "$spid" "$wpid" "$tpid" "$cpid22" 2>/dev/null || true; wait "$spid" "$wpid" "$tpid" "$cpid22" 2>/dev/null || true
backdate "$wts/usecargo/target" "$wts/usefresh/target"
dayold "$tmp/review-rt-21"
run_ct release.out --gate-pr-cap-gb 100
[[ ! -e "$wts/usecargo/target" && ! -e "$wts/useslot/target" && ! -e "$wts/usecwd/target" && ! -e "$wts/usefresh/target" &&
  ! -e "$wts/usetriple/target" && ! -e "$tmp/review-rt-21" && ! -e "$tmp/review-rt-22" ]] &&
  ok "in use: once released, the same targets are deleted (control)" || bad "in use: control" "$t/release.out"

nested_ok && ok "C1/C3: the nested worktree, the nested clone and the bad-head copy survive every full run" ||
  bad "C1/C3: deleted in a full run"
decoys_ok && ok "Bounds: decoys survive every run" || bad "Bounds: decoy touched at the end"
exit "$fail"
