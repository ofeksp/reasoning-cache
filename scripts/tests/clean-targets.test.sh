#!/usr/bin/env bash
# Tests for scripts/clean-targets (slice tooling/02, B2-B6, the "in use", "facts fail closed" and
# "path safety" rules, Bounds). Everything lives in a throwaway directory: its own HOME, TMPDIR and
# XDG_CACHE_HOME, a throwaway origin, a main checkout with linked worktrees, and a stub gh. One
# fixture is checked by a real cargo build (one offline crate whose build.rs sleeps), so the build
# lock path is proved against real cargo.
# Run: scripts/tests/clean-targets.test.sh
set -euo pipefail
# Under a git hook git exports GIT_DIR etc.; clear them so the throwaway repos below are the ones
# git acts on, never the real repository (B12).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
scripts="$(cd "$here/.." && pwd)"
# Real cargo/rustc binaries (not the rustup proxies, which need the real HOME), found before HOME
# changes. Without rustup, whatever cargo/rustc are on PATH.
real_cargo="$(rustup which cargo 2>/dev/null || command -v cargo)"
real_rustc="$(rustup which rustc 2>/dev/null || command -v rustc)"
t="$(cd "$(mktemp -d)" && pwd -P)"
pids=()
cleanup() {
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  chmod -R u+w "$t" 2>/dev/null || true
  rm -rf "$t"
}
trap cleanup EXIT
unset CI GATE_SLOT_HELD GATE_SLOT_OWNER CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR GATE_SLOT_WAIT GATE_NO_STAMP \
  GATE_PR_TARGET_DIR RUSTFLAGS GATE_POLL_INTERVAL GATE_REPORT_INTERVAL CLEAN_RECENT_MIN \
  CARGO_INCREMENTAL CARGO_HOME RUSTUP_TOOLCHAIN CLEAN_TEST_HOLD
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 GATE_REPORT_INTERVAL=1 GATE_PR_NO_COMMENT=1 STUB="$t/stub"
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$STUB"
tmp="$TMPDIR"
cache="$XDG_CACHE_HOME/reasoning-cache"
slots="$cache/gate-slots"
mkdir -p "$slots"

# Stub gh. `pr list` prints $STUB/prs (the TSV clean-targets asks for with --jq); `pr view <n>`
# prints $STUB/view-<n> when the call asks for several fields, else the head in $STUB/head-<n>.
# $STUB/fail makes every call fail.
cat >"$t/bin/gh" <<'EOF'
#!/usr/bin/env bash
echo "gh $*" >>"$STUB/calls"
# A failing call may still have printed something: print the answer, then fail.
[[ -e "$STUB/fail" ]] && { [[ "$1 $2" == "pr list" ]] && cat "$STUB/prs"; echo "gh: simulated failure" >&2; exit 1; }
case "$1 $2" in
  "pr list") cat "$STUB/prs" 2>/dev/null ;;
  "pr view")
    if [[ "$*" == *headRefName* ]]; then cat "$STUB/view-$3"; else cat "$STUB/head-$3"; fi ;;
  "pr comment") cat >/dev/null ;;
  *) echo "stub gh: unhandled: $*" >&2; exit 1 ;;
esac
EOF
# Stub toolchain for the gate-pr runs (the real scripts/gate runs in the PR checkout).
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
[[ "${1:-}" == -V ]] && echo "cargo 0.0.0 (stub)"
# scripts/gate lists the workspace features for its doctest step (tooling/02, B8).
[[ "${1:-}" == metadata ]] && echo '{"packages":[{"name":"stub","features":{"f":[]}}]}'
exit 0
EOF
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
cp "$t/bin/cargo-nextest" "$t/bin/cargo-machete"
cp "$t/bin/cargo-nextest" "$t/bin/zig"
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
waitfile() { local i=0; while [[ ! -e "$1" ]]; do sleep 0.05; i=$((i + 1)); ((i < 1200)) || return 1; done; }
alive() { kill -0 "$1" 2>/dev/null; }
# backdate <path...>: set every file under <path> (symlinks themselves, not their targets) to 2020.
backdate() { find "$@" -exec touch -h -t 202001010000 {} + 2>/dev/null; }
# dayold <path...>: every file under <path> written a day ago (neither recent nor idle).
dayold() { find "$@" -print0 | perl -0ne 'chomp; my $t = time - 86400; utime($t, $t, $_)'; }
old() { (export GIT_AUTHOR_DATE=2020-01-01T00:00:00 GIT_COMMITTER_DATE=2020-01-01T00:00:00; "$@"); }
g() { git -c user.name=t -c user.email=t@t.invalid -c init.defaultBranch=main "$@"; }
# mktarget <dir>: a small fake cargo target (2 files, one of them 1 MB), backdated.
mktarget() {
  mkdir -p "$1/debug/deps"
  : >"$1/debug/.cargo-lock"
  dd if=/dev/zero of="$1/debug/deps/libbig.rlib" bs=1024 count=1024 2>/dev/null
  backdate "$1"
}
ct() { "$scripts/clean-targets" "$@"; }
# run_ct <out> [args...]: run clean-targets from the main checkout; sets $rc.
run_ct() {
  local out="$1"; shift
  set +e; (cd "$repo" && exec "$scripts/clean-targets" "$@") >"$t/$out" 2>&1; rc=$?; set -e
}
has() { grep -qF -- "$2" "$t/$1"; }

# --- the repositories --------------------------------------------------------------------------
g init -q --bare "$t/origin.git"
repo="$t/repo"
g init -q "$repo"
mkdir -p "$repo/scripts"
cp "$scripts/gate" "$scripts/gate-pr" "$repo/scripts/"
cp -R "$scripts/lib" "$repo/scripts/lib"
echo base >"$repo/file"
(cd "$repo" && g add -A && old g commit -qm base)
g -C "$repo" remote add origin "$t/origin.git"
g -C "$repo" push -q origin main
base="$(g -C "$repo" rev-parse HEAD)"
# A second clone plays "GitHub": merges and branch deletions happen there and are pushed.
g clone -q "$t/origin.git" "$t/hub"

wts="$t/wt"
mkdir -p "$wts"
# mkwt <name> [--old] [--push]: worktree $wts/<name> on a new branch <name> with one commit of its
# own (dated 2020 with --old), pushed with upstream on --push.
mkwt() {
  local name="$1" w="$wts/$1"; shift
  local o="" push=""
  while (($#)); do case "$1" in --old) o=old ;; --push) push=1 ;; esac; shift; done
  g -C "$repo" worktree add -q -b "$name" "$w" "$base"
  echo "$name" >"$w/$name.txt"
  (cd "$w" && g add -A && $o g commit -qm "$name")
  [[ -z "$push" ]] || g -C "$w" push -q -u origin "$name"
}
tip() { g -C "$wts/$1" rev-parse HEAD; }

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
# B2: at a commit that is in origin/main (the base) but is no merged PR's head -> kept.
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
# A worktree that sets its own target dir is skipped.
mkwt owntarget --old
mkdir -p "$wts/owntarget/.cargo"
printf '[build]\ntarget-dir = "elsewhere"\n' >"$wts/owntarget/.cargo/config.toml"

for w in merged renamed detached moved open gone gone2 fresh behind notinmain idle usecargo useslot staleslot usecwd usefresh owntarget; do
  mktarget "$wts/$w/target"
done
# The idle ones: every file of the worktree dated 2020 too.
for w in idle usecargo useslot staleslot usecwd symlink owntarget; do backdate "$wts/$w"; done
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
g -C "$t/hub" push -q origin --delete gone gone2 usefresh
tab="$(printf '\t')"
{
  echo "1${tab}MERGED${tab}merged${tab}$(tip merged)${tab}false"
  echo "2${tab}MERGED${tab}moved${tab}$moved_old${tab}false"
  echo "3${tab}OPEN${tab}open${tab}$(tip open)${tab}false"
  echo "4${tab}MERGED${tab}slice/renamed${tab}$(tip renamed)${tab}false"
  echo "5${tab}MERGED${tab}detached${tab}$(tip detached)${tab}false"
  echo "6${tab}MERGED${tab}fork-branch${tab}$(tip moved)${tab}true"
  echo "7${tab}MERGED${tab}notinmain${tab}$(tip notinmain)${tab}false"
  echo "11${tab}MERGED${tab}x${tab}0123456789abcdef0123456789abcdef01234567${tab}false"
  echo "12${tab}OPEN${tab}y${tab}0123456789abcdef0123456789abcdef01234567${tab}false"
  echo "13${tab}OPEN${tab}z${tab}0123456789abcdef0123456789abcdef01234567${tab}false"
} >"$STUB/prs"

# Review copies: PR 11 merged -> deleted; PR 12 open and recent -> kept; PR 13 open but idle ->
# deleted. A dir that only looks similar (no PR number) is out of scope.
for d in review-rt-11 review-rt-12 review-rt-13 review-decoy; do
  mkdir -p "$tmp/$d/target/debug"; echo x >"$tmp/$d/file"; : >"$tmp/$d/target/debug/.cargo-lock"
done
backdate "$tmp/review-rt-13" "$tmp/review-decoy"
dayold "$tmp/review-rt-11" "$tmp/review-rt-12"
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
    -f "$tmp/review-decoy/file" && -f "$wts/owntarget/target/debug/deps/libbig.rlib" ]]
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
[[ $rc == 0 ]] && has help.out "--dry-run" && ok "B6: --help prints the usage" || bad "B6: --help exited $rc" "$t/help.out"

# --- In-use conditions --------------------------------------------------------------------------
# A real cargo build into usecargo's target, held in build.rs until $t/cargo.release exists.
crate="$t/crate"
mkdir -p "$crate/src"
printf '[package]\nname = "sleepy"\nversion = "0.1.0"\nedition = "2021"\nbuild = "build.rs"\n\n[dependencies]\n' >"$crate/Cargo.toml"
echo 'pub fn f() {}' >"$crate/src/lib.rs"
cat >"$crate/build.rs" <<EOF
fn main() {
    std::fs::write("$t/cargo.started", "").unwrap();
    while !std::path::Path::new("$t/cargo.release").exists() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
EOF
cargo_build() { # <target-dir> <log>
  (cd "$crate" && exec env CARGO_HOME="$t/cargo-home" RUSTC="$real_rustc" CARGO_TARGET_DIR="$1" \
    "$real_cargo" build --offline -q) >"$2" 2>&1
}
cargo_build "$wts/usecargo/target" "$t/cargo.log" &
cpid=$!; pids+=("$cpid")
waitfile "$t/cargo.started" || bad "fixture: the real cargo build never reached build.rs" "$t/cargo.log"
backdate "$wts/usecargo/target" # only the lock keeps it, not fresh files

# A live gate slot naming useslot: a holder that keeps the slot's flock and records its own pid.
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  truncate($f, 0); print $f "pid=$$ level=test start=2026-11-23T00:00:00 worktree=$ARGV[1]\n"; close STDOUT;
  $f->flush; open(my $m, ">", "$ARGV[0].ready") or die; close $m; sleep 600' "$slots/slot-1" "$wts/useslot" &
spid=$!; pids+=("$spid")
waitfile "$slots/slot-1.ready" || bad "fixture: slot holder never started"
# A stale slot record (dead pid, lock free) naming staleslot: not in use.
echo "pid=999999 level=test start=2026-11-23T00:00:00 worktree=$wts/staleslot" >"$slots/slot-2"
# A process with its cwd inside usecwd.
(cd "$wts/usecwd" && exec sleep 600) &
wpid=$!; pids+=("$wpid")
# A fresh file in usefresh's target.
touch "$wts/usefresh/target/debug/fresh"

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

# --- Facts fail closed: no origin -> merged and gone are not cleaned, exit non-zero --------------
g -C "$repo" remote set-url origin "$t/no-such-origin.git"
run_ct nofetch.out --gate-pr-cap-gb 100
g -C "$repo" remote set-url origin "$t/origin.git"
[[ $rc != 0 ]] && exists "$wts/merged/target/debug/deps/libbig.rlib" && exists "$wts/gone/target/debug/deps/libbig.rlib" && exists "$wts/gone2/target/debug/deps/libbig.rlib" &&
  grep -qi "warning.*fetch" "$t/nofetch.out" && ok "facts: fetch fails -> merged and gone kept, warning, non-zero exit" ||
  bad "facts: fetch failure, exit $rc" "$t/nofetch.out"
decoys_ok && ok "Bounds: decoys survive (no fetch)" || bad "Bounds: decoy touched (no fetch)" "$t/nofetch.out"

# (That run deleted the merged review copy: gh worked. Put it back for the next one.)
mkdir -p "$tmp/review-rt-11/target/debug"; echo x >"$tmp/review-rt-11/file"; dayold "$tmp/review-rt-11"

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
exists "$wts/behind/target/debug/deps/libbig.rlib" && ok "B2: a commit in origin/main that is no merged PR's head: kept" ||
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
grep -F "$wts/symlink/target" "$t/run.out" | grep -qi "symlink" && ok "path safety: a symlinked target is skipped with a reason" ||
  bad "path safety: symlink not reported" "$t/run.out"
grep -F "$wts/owntarget" "$t/run.out" | grep -qi "target dir" && ok "path safety: a worktree with its own target dir is skipped" ||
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
grep -A2 -F "$wts/gone" "$t/stale.out" | grep -qi "gone" && ok "B5: a gone worktree is listed" || bad "B5: gone listing" "$t/stale.out"
grep -A2 -F "$wts/idle" "$t/stale.out" | grep -qi "unpushed commits: 1" && ! grep -qF "$wts/open" "$t/stale.out" && ! grep -qF "$wts/fresh" "$t/stale.out" &&
  ok "B5: listing shows unpushed state; active worktrees are not listed" || bad "B5: listing" "$t/stale.out"
exists "$wts/merged/merged.txt" && exists "$wts/idle/idle.txt" && ok "B5: no worktree deleted" || bad "B5: a worktree was deleted"

# Released in-use conditions: the same fixtures are now deleted (so the conditions were what kept them).
touch "$t/cargo.release"; wait "$cpid" || bad "fixture: the real cargo build failed" "$t/cargo.log"
kill -9 "$spid" "$wpid" 2>/dev/null || true; wait "$spid" "$wpid" 2>/dev/null || true
backdate "$wts/usecargo/target" "$wts/usefresh/target"
run_ct release.out --gate-pr-cap-gb 100
[[ ! -e "$wts/usecargo/target" && ! -e "$wts/useslot/target" && ! -e "$wts/usecwd/target" && ! -e "$wts/usefresh/target" ]] &&
  ok "in use: once released, the same targets are deleted (control)" || bad "in use: control" "$t/release.out"

# --- A cargo build that starts during a deletion waits for it, then builds ----------------------
mkwt racing --old
cargo_build "$wts/racing/target" "$t/race0.log" & # build once (build.rs waits for cargo.release, which exists)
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
sleep 2
alive "$bpid" && grep -qi "blocking" "$t/race1.log" && ok "race: a cargo build started during the deletion waits for its lock" ||
  bad "race: cargo did not wait" "$t/race1.log"
touch "$t/hold"
set +e; wait "$rpid"; rr=$?; wait "$bpid"; rb=$?; set -e
[[ $rb == 0 && -d "$wts/racing/target/debug" ]] && ok "race: after the deletion the waiting build succeeds" ||
  bad "race: build exit $rb (clean-targets exit $rr)" "$t/race1.log" "$t/race.out"

# --- B3: a gate-pr run waiting for a slot is kept; B4: gate-pr target cap -----------------------
g -C "$repo" push -q origin "$base:refs/pull/31/head"
echo "$base" >"$STUB/head-31"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 600' "$slots/slot-1" &
hpid=$!; pids+=("$hpid")
waitfile "$slots/slot-1.raw" || bad "fixture: raw slot holder never started"
(cd "$repo" && exec "$repo/scripts/gate-pr" 31 test) >"$t/gpwait.out" 2>&1 &
gpid=$!; pids+=("$gpid")
i=0; until grep -q "waiting for one of" "$t/gpwait.out" 2>/dev/null || ((i++ > 300)); do sleep 0.1; done
wdir="$(find "$tmp" -maxdepth 1 -type d -name 'gate-pr-31.*' | head -1)"
[[ -n "$wdir" ]] || bad "fixture: waiting gate-pr has no dir" "$t/gpwait.out"
backdate "$wdir" "$wdir.log" # only the alive mark keeps it
run_ct gpwait-ct.out --gate-pr-cap-gb 100
[[ -n "$wdir" && -d "$wdir" ]] && grep -F "$wdir" "$t/gpwait-ct.out" | grep -qi "alive" &&
  ok "B3: a gate-pr dir whose run waits for a slot is kept (its run is alive)" || bad "B3: waiting gate-pr dir" "$t/gpwait-ct.out"
kill -9 "$hpid" 2>/dev/null || true; wait "$hpid" 2>/dev/null || true
set +e; wait "$gpid"; rg=$?; set -e
[[ $rg == 0 ]] || bad "fixture: the waiting gate-pr did not pass once the slot was free (exit $rg)" "$t/gpwait.out"

# B4: with the target lock held, the trim is skipped with a message.
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 600' "$gpt.lock" &
lpid=$!; pids+=("$lpid")
waitfile "$gpt.lock.raw" || bad "fixture: target lock holder never started"
run_ct cap-held.out --gate-pr-cap-gb 0
exists "$gpt/debug/deps/libbig.rlib" && grep -qi "gate-pr.*lock\|lock.*gate-pr" "$t/cap-held.out" &&
  ok "B4: gate-pr target above the cap with its lock held: skipped with a message" || bad "B4: held" "$t/cap-held.out"
kill -9 "$lpid" 2>/dev/null || true; wait "$lpid" 2>/dev/null || true
rm -f "$gpt.lock.raw"
run_ct cap.out --gate-pr-cap-gb 0
[[ ! -e "$gpt/debug" && -e "$gpt.lock" ]] && ok "B4: gate-pr target above the cap emptied; its lock file survives" ||
  bad "B4: trim: $(ls -R "$gpt" 2>&1 | head -5)" "$t/cap.out"
set +e; (cd "$repo" && GATE_PR_TARGET_DIR="$gpt" exec "$repo/scripts/gate-pr" 31 test) >"$t/gpafter.out" 2>&1; rg=$?; set -e
[[ $rg == 0 ]] && ok "B4: the next gate-pr run on the trimmed target works" || bad "B4: gate-pr after trim exit $rg" "$t/gpafter.out"

decoys_ok && ok "Bounds: decoys survive every run" || bad "Bounds: decoy touched at the end"
exit "$fail"
