# shellcheck shell=bash
# Shared fixture of the clean-targets tests (scripts/tests/clean-targets*.test.sh; slice tooling/02,
# split in tooling/04 A5 so that no single script test takes much more than a minute). Sourced by
# each test after its env reset; not a test itself. Everything lives in a throwaway directory: its
# own HOME, TMPDIR and XDG_CACHE_HOME, a throwaway origin, a main checkout with linked worktrees,
# and a stub gh. Defines the helpers, the repositories ($repo, $t/origin.git, the "GitHub" clone
# $t/hub), mkwt/tip, the offline crate $crate whose build.rs waits (cargo_build), and decoys /
# decoys_ok. With CT_IGNORE_TARGET=1 the base commit ignores target/ (as the real repository
# does), so a worktree with nothing but a target/ is clean.
here="$(cd "$(dirname "$0")" && pwd)"
scripts="$(cd "$here/.." && pwd)"
# Real cargo/rustc binaries (not the rustup proxies, which need the real HOME), found before HOME
# changes. Without rustup, whatever cargo/rustc are on PATH.
real_cargo="$(rustup which cargo 2>/dev/null || command -v cargo)"
real_rustc="$(rustup which rustc 2>/dev/null || command -v rustc)"
t="$(cd "$(mktemp -d)" && pwd -P)"
pids=()
# Perl for a fixture process that holds something until killed: it also ends by itself once this
# test's dir or this shell is gone, or after 10 min, so a killed test leaves nothing running
# (slice tooling/03, B7).
hold_pl='for (1 .. 6000) { exit 0 unless -d $ENV{HOLD_DIR} && kill(0, $ENV{HOLD_PID}); select(undef, undef, undef, 0.1) }'
export HOLD_DIR="$t" HOLD_PID=$$
cleanup() {
  # Release the held cargo build first: killed, it would orphan its build script.
  : >"$t/cargo.release" 2>/dev/null || true
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  # (A deletion waiter a failed case left ends by itself once $t is gone or its run died: hold_pl
  # and the waiter's own loop; known waiters are in pids. No pattern kills.)
  chmod -R u+w "$t" 2>/dev/null || true
  rm -rf "$t"
}
trap cleanup EXIT
unset CI CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS RUSTFLAGS CLEAN_RECENT_MIN \
  CARGO_HOME RUSTUP_TOOLCHAIN CLEAN_TEST_HOLD
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 GATE_REPORT_INTERVAL=1 GATE_PR_NO_COMMENT=1 STUB="$t/stub"
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$STUB"
tmp="$TMPDIR"
cache="$XDG_CACHE_HOME/reasoning-cache"
slots="$cache/gate-slots"
mkdir -p "$slots"

# Stub gh. `pr list` prints the first --limit lines of $STUB/prs (the TSV clean-targets asks for
# with --jq); with --search <sha> the numbers of the merged same-repo PRs at that head. `pr view
# <n>` prints $STUB/view-<n> for the after-merge query, the state from $STUB/prs for `--json
# state`, else the head in $STUB/head-<n>. $STUB/fail makes every call fail.
cat >"$t/bin/gh" <<'EOF'
#!/usr/bin/env bash
echo "gh $*" >>"$STUB/calls"
# $STUB/lock-on-gh names a worktree to lock when gh is first asked (after the worktree listing).
if [[ -s "$STUB/lock-on-gh" ]]; then git worktree lock "$(cat "$STUB/lock-on-gh")" 2>/dev/null; : >"$STUB/lock-on-gh"; fi
# A failing call may still have printed something: print the answer, then fail.
[[ -e "$STUB/fail" ]] && { [[ "$1 $2" == "pr list" ]] && cat "$STUB/prs"; echo "gh: simulated failure" >&2; exit 1; }
case "$1 $2" in
  "pr list")
    lim=1000000 search="" prev=""
    for a in "$@"; do
      case "$prev" in --limit) lim="$a" ;; --search) search="$a" ;; esac
      prev="$a"
    done
    if [[ -n "$search" ]]; then
      awk -F'\t' -v s="$search" '$2 == "MERGED" && $4 == s && $5 == "false" { print $1 }' "$STUB/prs"
    else head -n "$lim" "$STUB/prs" 2>/dev/null; fi ;;
  "pr view")
    if [[ "$*" == *headRefName* ]]; then cat "$STUB/view-$3"
    elif [[ "$*" == *"--json state "* ]]; then awk -F'\t' -v n="$3" '$1 == n { print $2 }' "$STUB/prs"
    else cat "$STUB/head-$3"; fi ;;
  "pr comment") cat >/dev/null ;;
  *) echo "stub gh: unhandled: $*" >&2; exit 1 ;;
esac
EOF
# Stub toolchain for the gate-pr runs (the real scripts/gate runs in the PR checkout).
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

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
waitfile() { local i=0; while [[ ! -e "$1" ]]; do sleep 0.05; i=$((i + 1)); ((i < 1200)) || return 1; done; }
alive() { kill -0 "$1" 2>/dev/null; }
dead() { ! alive "$1"; }
# waiter <clean-targets pid>: the pid of its deletion helper (its perl child, waiting on a hold):
# this run's own process, never another test copy's. within <seconds> <command...>: 0 once
# <command> succeeds, 1 if not within <seconds> (the bound, below hold_pl's 600 s, decides a hang).
waiter() { local w; w="$(pgrep -P "$1" perl)" && [[ $w =~ ^[0-9]+$ ]] && echo "$w"; }
within() {
  local end=$((SECONDS + $1)); shift
  until "$@"; do ((SECONDS < end)) || return 1; sleep 0.1; done
}
bound=90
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
  # A low open-file limit, as in a default macOS Terminal (G6: never open every lock file).
  set +e; (ulimit -n 200 2>/dev/null; cd "$repo" && exec "$scripts/clean-targets" "$@") >"$t/$out" 2>&1; rc=$?; set -e
}
# rcopy <name>: a review copy as scripts/review-copy makes it (.review-head, no .git), a day old.
rcopy() { mkdir -p "$tmp/$1/sub" "$tmp/$1/target/debug"; echo x >"$tmp/$1/file"; echo "$FAKE" >"$tmp/$1/.review-head"; dayold "$tmp/$1"; }
has() { grep -qF -- "$2" "$t/$1"; }

# --- the repositories --------------------------------------------------------------------------
g init -q --bare "$t/origin.git"
repo="$t/repo"
g init -q "$repo"
mkdir -p "$repo/scripts"
cp "$scripts/gate" "$scripts/gate-pr" "$repo/scripts/"
cp -R "$scripts/lib" "$repo/scripts/lib"
echo base >"$repo/file"
[[ "${CT_IGNORE_TARGET:-}" != 1 ]] || printf 'target/\n' >"$repo/.gitignore"
(cd "$repo" && g add -A && old g commit -qm base)
g -C "$repo" remote add origin "$t/origin.git"
g -C "$repo" push -q origin main
base="$(g -C "$repo" rev-parse HEAD)"
# A second clone plays "GitHub": merges and branch deletions happen there and are pushed.
g clone -q "$t/origin.git" "$t/hub"

wts="$t/wt"
mkdir -p "$wts"
tab="$(printf '\t')"
FAKE=0123456789abcdef0123456789abcdef01234567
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

# An offline crate whose build.rs waits until $t/cargo.release exists (or the test is gone).
crate="$t/crate"
mkdir -p "$crate/src"
printf '[package]\nname = "sleepy"\nversion = "0.1.0"\nedition = "2021"\nbuild = "build.rs"\n\n[dependencies]\n' >"$crate/Cargo.toml"
echo 'pub fn f() {}' >"$crate/src/lib.rs"
cat >"$crate/build.rs" <<EOF
fn main() {
    std::fs::write("$t/cargo.started", "").unwrap();
    // Also ends once the test's dir or its shell is gone, or after 10 min (tooling/03, B7).
    let alive = || std::process::Command::new("kill").args(["-0", "$$"]).status().is_ok_and(|s| s.success());
    for i in 0..12000 {
        if std::path::Path::new("$t/cargo.release").exists() || !std::path::Path::new("$t").is_dir() {
            break;
        }
        if i % 20 == 0 && !alive() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
EOF
cargo_build() { # <target-dir> <log>
  (cd "$crate" && exec env CARGO_HOME="$t/cargo-home" RUSTC="$real_rustc" CARGO_TARGET_DIR="$1" \
    "$real_cargo" build --offline -q) >"$2" 2>&1
}

# Decoys out of scope that every run must leave alone (Bounds, path safety): a target under HOME,
# a target dir directly in TMPDIR, the main checkout's own target, dirs named like review copies
# that review-copy did not make (G1) and a gate-pr-named dir without gate-pr's .alive marker.
decoys() {
  mktarget "$HOME/target"
  mktarget "$tmp/target"
  mktarget "$repo/target"
  mkdir -p "$tmp/review-decoy/target/debug"; echo x >"$tmp/review-decoy/file"; echo "$FAKE" >"$tmp/review-decoy/.review-head"
  g -C "$repo" worktree add -q --detach "$tmp/review-wip-11" "$base"
  echo "work in progress" >"$tmp/review-wip-11/uncommitted.txt"
  g init -q "$tmp/review-git-11"; echo "$FAKE" >"$tmp/review-git-11/.review-head"; echo w >"$tmp/review-git-11/work.txt"
  mkdir -p "$tmp/review-nohead-11"; echo w >"$tmp/review-nohead-11/notes.md"
  mkdir -p "$tmp/gate-pr-22.ZzZz99"; echo w >"$tmp/gate-pr-22.ZzZz99/notes.md"
  backdate "$tmp/review-decoy" "$tmp/review-wip-11" "$tmp/review-git-11" "$tmp/review-nohead-11" "$tmp/gate-pr-22.ZzZz99"
}
exists() { [[ -e "$1" ]]; }
decoys_ok() {
  [[ -f "$repo/target/debug/deps/libbig.rlib" && -f "$HOME/target/debug/deps/libbig.rlib" &&
    -f "$tmp/target/debug/deps/libbig.rlib" && -f "$tmp/review-decoy/file" &&
    -f "$tmp/review-wip-11/uncommitted.txt" && -f "$tmp/review-git-11/work.txt" &&
    -f "$tmp/review-nohead-11/notes.md" && -f "$tmp/gate-pr-22.ZzZz99/notes.md" ]]
}
