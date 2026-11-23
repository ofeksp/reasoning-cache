#!/usr/bin/env bash
# gate-weight: 8
# Tests for the post-merge cleanup in scripts/merge-pr (slice tooling/02, B1) and for "no
# incremental data" in scripts/gate-pr and scripts/review-copy copies (B10). A throwaway origin
# serves refs/pull/<n>/head, a stub gh reports heads and merges, and the PR heads carry a stub
# scripts/gate (STUB_GATE=fail makes it fail). Its own HOME, TMPDIR and XDG_CACHE_HOME.
# Run: scripts/tests/merge-pr-cleanup.test.sh
set -euo pipefail
# Under a git hook git exports GIT_DIR etc.; clear them so the throwaway repos below are the ones
# git acts on, never the real repository (B12).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
scripts="$(cd "$here/.." && pwd)"
real_cargo="$(rustup which cargo 2>/dev/null || command -v cargo)"
real_rustc="$(rustup which rustc 2>/dev/null || command -v rustc)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap '[[ -n "${KEEP:-}" ]] || rm -rf "$t"' EXIT
unset CI GATE_SLOT_HELD GATE_SLOT_OWNER CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR GATE_SLOT_WAIT GATE_NO_STAMP \
  GATE_PR_TARGET_DIR RUSTFLAGS GATE_POLL_INTERVAL GATE_REPORT_INTERVAL CLEAN_RECENT_MIN \
  CARGO_INCREMENTAL CARGO_HOME RUSTUP_TOOLCHAIN CLEAN_TEST_HOLD STUB_GATE
# Hermetic against an enclosing gate, gate-pr, merge-pr or pre-push hook (tooling/03 r4): none of
# their knobs (GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_*) or build redirections reach the
# throwaway gates below; what this test needs, it sets itself.
unset $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') CARGO_INCREMENTAL \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 GATE_PR_NO_COMMENT=1 STUB="$t/stub" MARKS="$t"
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$STUB"
tmp="$TMPDIR"

# Stub gh: `pr view <n>` prints $STUB/view-<n> for the cleanup's multi-field query (fails with
# $STUB/viewfail-<n>), else the head in $STUB/head-<n>; `pr merge` records the call (fails with
# $STUB/mergefail-<n>).
cat >"$t/bin/gh" <<'EOF'
#!/usr/bin/env bash
case "$1 $2" in
  "pr view")
    if [[ "$*" == *headRefName* ]]; then
      [[ -e "$STUB/viewfail-$3" ]] && { echo "gh: simulated failure" >&2; exit 1; }
      cat "$STUB/view-$3"
    else cat "$STUB/head-$3"; fi ;;
  "pr merge") [[ -e "$STUB/mergefail-$3" ]] && exit 1; echo "$*" >>"$STUB/merged" ;;
  "pr comment") cat >/dev/null ;;
  *) echo "stub gh: unhandled: $*" >&2; exit 1 ;;
esac
EOF
chmod +x "$t/bin/gh"
export PATH="$t/bin:$PATH"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
backdate() { find "$@" -exec touch -h -t 202001010000 {} + 2>/dev/null; }
g() { git -c user.name=t -c user.email=t@t.invalid -c init.defaultBranch=main "$@"; }
mktarget() { mkdir -p "$1/debug/deps"; : >"$1/debug/.cargo-lock"; echo x >"$1/debug/deps/lib.rlib"; backdate "$1"; }
has_target() { [[ -f "$1/target/debug/deps/lib.rlib" ]]; }
tab="$(printf '\t')"

# --- repositories: main has the real merge-pr, gate-pr, clean-targets, lib and a stub gate ------
g init -q --bare "$t/origin.git"
repo="$t/repo"
g init -q "$repo"
mkdir -p "$repo/scripts" "$repo/src"
cp "$scripts/merge-pr" "$scripts/gate-pr" "$scripts/clean-targets" "$scripts/review-copy" "$repo/scripts/"
cp -R "$scripts/lib" "$repo/scripts/lib"
cat >"$repo/scripts/gate" <<'EOF'
#!/usr/bin/env bash
echo "level=$1 inc=${CARGO_INCREMENTAL-unset} ctd=${CARGO_TARGET_DIR-unset}" >>"$MARKS/gate-env"
[[ "${STUB_GATE:-}" == fail ]] && exit 1
exit 0
EOF
chmod +x "$repo/scripts/gate"
# A one-crate package (no dependencies) for the review-copy cargo check.
printf '[package]\nname = "tiny"\nversion = "0.1.0"\nedition = "2021"\n\n[dependencies]\n' >"$repo/Cargo.toml"
echo 'pub fn f() -> u32 { 1 }' >"$repo/src/lib.rs"
printf 'target/\n' >"$repo/.gitignore"
(cd "$repo" && g add -A && g commit -qm base)
g -C "$repo" remote add origin "$t/origin.git"
g -C "$repo" push -q origin main

wts="$t/wt"
# pr <n> <branch> [cross]: a PR branch off main with one code commit, pushed as <branch> and
# refs/pull/<n>/head; records head-<n> and view-<n> for the stub gh. Prints the head SHA.
pr() {
  local n="$1" b="$2" cross="${3:-false}" sha
  g -C "$repo" branch -q "$b" main
  g -C "$repo" worktree add -q "$wts/tmp-$b" "$b"
  echo "$b" >"$wts/tmp-$b/src/$b.rs"
  (cd "$wts/tmp-$b" && g add -A && g commit -qm "$b")
  sha="$(g -C "$wts/tmp-$b" rev-parse HEAD)"
  g -C "$repo" worktree remove "$wts/tmp-$b"
  g -C "$repo" push -q origin "$b" "$b:refs/pull/$n/head"
  echo "$sha" >"$STUB/head-$n"
  echo "MERGED${tab}$b${tab}$sha${tab}$cross" >"$STUB/view-$n"
  echo "$sha"
}
s5="$(pr 5 feat5)"
s6="$(pr 6 feat6)"
s7="$(pr 7 feat7 true)"
s8="$(pr 8 feat8)"
s9="$(pr 9 feat9)"
# Worktrees: PR 5's branch at the head (merge-pr runs from it), another local branch at the same
# SHA (as when an implementer pushes HEAD:<slice-branch>), a detached checkout of that SHA, and
# PR 5's parent commit on a third branch; PR 6's branch one commit behind the head; PR 7/8/9 at
# the head.
g -C "$repo" worktree add -q "$wts/a" feat5
g -C "$repo" worktree add -q -b other5 "$wts/c" "$s5"
g -C "$repo" worktree add -q --detach "$wts/d" "$s5"
g -C "$repo" worktree add -q -b parent5 "$wts/p" "$s5~1"
g -C "$repo" worktree add -q "$wts/e" feat6
g -C "$wts/e" reset -q --hard HEAD~1
g -C "$repo" worktree add -q "$wts/f" feat7
g -C "$repo" worktree add -q "$wts/g" feat8
g -C "$repo" worktree add -q "$wts/h" feat9
for w in a c d p e f g h; do mktarget "$wts/$w/target"; done
mktarget "$repo/target"
for d in review-a-5 review-b-5 review-a-15 review-a-6 review-x-8 review-busy-5 review-cwd-5; do
  mkdir -p "$tmp/$d/sub"; echo x >"$tmp/$d/file"; echo 0123456789abcdef0123456789abcdef01234567 >"$tmp/$d/.review-head"; backdate "$tmp/$d"
done
# G3: copies of PR 5 in use: one being written now, one with a reviewer's process in a subdirectory.
echo now >"$tmp/review-busy-5/sub/draft.md"
# Ends by itself once the test dir or this shell is gone, or after 5 min (tooling/03, B7).
(cd "$tmp/review-cwd-5/sub" && exec perl -e 'for (1 .. 3000) { exit 0 unless -d $ARGV[0] && kill(0, $ARGV[1]); select(undef, undef, undef, 0.1) }' "$t" $$) &
cwdpid=$!
# G1: a linked worktree named like a copy of PR 5, with uncommitted work: never a review copy.
g -C "$repo" worktree add -q --detach "$tmp/review-wip-5" main
echo wip >"$tmp/review-wip-5/uncommitted.txt"; backdate "$tmp/review-wip-5"

# merge <n> <sha> <from-dir> [env...]: run merge-pr; sets $rc.
merge() {
  local n="$1" sha="$2" from="$3"; shift 3
  set +e; (cd "$from" && exec env "$@" "$repo/scripts/merge-pr" "$n" "$sha") >"$t/merge-$n.out" 2>&1; rc=$?; set -e
}

# --- B1: a failed gate deletes nothing -----------------------------------------------------------
merge 8 "$s8" "$wts/g" STUB_GATE=fail
[[ $rc == 1 ]] && has_target "$wts/g" && [[ -e "$tmp/review-x-8/file" && ! -e "$STUB/merged" ]] &&
  ok "B1: a failed gate merges and deletes nothing" || bad "B1: failed gate, exit $rc" "$t/merge-8.out"
touch "$STUB/mergefail-8"
merge 8 "$s8" "$wts/g"
[[ $rc != 0 ]] && has_target "$wts/g" && [[ -e "$tmp/review-x-8/file" ]] &&
  ok "B1: a failed merge deletes nothing" || bad "B1: failed merge, exit $rc" "$t/merge-8.out"

# --- B1: merged PR 5, run from its own worktree ---------------------------------------------------
merge 5 "$s5" "$wts/a"
[[ $rc == 0 ]] && grep -q "merge 5" "$STUB/merged" && ok "B1: merge-pr merges PR 5 (exit 0)" || bad "B1: merge 5 exit $rc" "$t/merge-5.out"
[[ ! -e "$wts/a/target" && -f "$wts/a/src/feat5.rs" ]] &&
  ok "B1: the target of the worktree running merge-pr (PR branch at the merged SHA) is deleted, worktree kept" ||
  bad "B1: worktree a" "$t/merge-5.out"
[[ ! -e "$tmp/review-a-5" && ! -e "$tmp/review-b-5" ]] && ok "B1: the PR's review copies are deleted" || bad "B1: review copies of 5" "$t/merge-5.out"
[[ -e "$tmp/review-a-15/file" && -e "$tmp/review-a-6/file" ]] && ok "B1: other PRs' review copies stay" || bad "B1: other review copies" "$t/merge-5.out"
[[ -f "$tmp/review-busy-5/sub/draft.md" ]] && grep -F "review-busy-5" "$t/merge-5.out" | grep -qi "written in the last" &&
  ok "G3: a review copy of the merged PR written just now is kept" || bad "G3: busy copy deleted" "$t/merge-5.out"
[[ -d "$tmp/review-cwd-5" ]] && grep -F "review-cwd-5" "$t/merge-5.out" | grep -qi "current directory" &&
  ok "G3: a review copy of the merged PR with a process inside is kept" || bad "G3: in-use copy deleted" "$t/merge-5.out"
kill -9 "$cwdpid" 2>/dev/null || true; wait "$cwdpid" 2>/dev/null || true
[[ -f "$tmp/review-wip-5/uncommitted.txt" ]] && ok "G1: a worktree named like a copy of the merged PR survives" ||
  bad "G1: review-wip-5 deleted" "$t/merge-5.out"
[[ ! -e "$wts/c/target" && ! -e "$wts/d/target" ]] &&
  ok "B1: another local branch at the merged SHA and a detached checkout of it lose their targets" ||
  bad "B1: c/d" "$t/merge-5.out"
has_target "$wts/p" && has_target "$repo" && ok "B1: a worktree at another commit and the main checkout keep their targets" ||
  bad "B1: p/main" "$t/merge-5.out"
grep -q "inc=0" "$t/gate-env" && ! grep -q "inc=unset" "$t/gate-env" &&
  ok "B10: gate-pr runs the gate with CARGO_INCREMENTAL=0" || bad "B10: gate env" "$t/gate-env"
# Cold merge gates (owner, 2026-11-23): with no GATE_PR_TARGET_DIR, merge-pr's gate builds in the
# throwaway gate-pr worktree's own target/, never a shared one under the cache.
grep -Eq "ctd=$tmp/gate-pr-[0-9]+\.[^/ ]+/target$" "$t/gate-env" && ! grep -q "ctd=$XDG_CACHE_HOME" "$t/gate-env" &&
  ok "merge-pr builds cold in the gate-pr worktree's target/" || bad "merge-pr target dir" "$t/gate-env"
[[ ! -e "$XDG_CACHE_HOME/reasoning-cache/gate-pr-target" ]] &&
  ok "merge-pr creates no shared gate-pr target" || bad "a shared gate-pr target was created"

# --- B1: the PR branch checked out at another SHA is untouched -----------------------------------
merge 6 "$s6" "$repo"
[[ $rc == 0 ]] && has_target "$wts/e" && ok "B1: a worktree on the PR's branch at a different SHA is untouched" ||
  bad "B1: e, exit $rc" "$t/merge-6.out"

# --- B1: cross-repository PR: nothing deleted ----------------------------------------------------
merge 7 "$s7" "$repo"
[[ $rc == 0 ]] && has_target "$wts/f" && ok "B1: a cross-repository PR deletes nothing" || bad "B1: cross-repo, exit $rc" "$t/merge-7.out"

# --- B1: a cleanup failure is reported and does not change merge-pr's exit status ----------------
touch "$STUB/viewfail-9"
merge 9 "$s9" "$repo"
[[ $rc == 0 ]] && has_target "$wts/h" && grep -qi "warning.*cleanup" "$t/merge-9.out" &&
  ok "B1: a failing cleanup is reported; merge-pr still exits 0" || bad "B1: cleanup failure, exit $rc" "$t/merge-9.out"

# --- B10: review-copy: no incremental data, tracked files untouched -----------------------------
build() { # <dir> <target-dir> <log>
  (cd "$1" && exec env CARGO_HOME="$t/cargo-home" RUSTC="$real_rustc" CARGO_TARGET_DIR="$2" \
    "$real_cargo" build --offline -q) >"$3" 2>&1
}
copy="$(cd "$repo" && "$repo/scripts/review-copy" 5 rev 2>"$t/rc.err" | tail -n 1)"
[[ "$copy" == "$tmp/review-rev-5" ]] || bad "B10: review-copy printed '$copy'" "$t/rc.err"
# Every tracked file of the head is in the copy byte for byte.
same=1
while IFS="$tab" read -r meta path; do
  [[ "$(g -C "$repo" hash-object "$copy/$path")" == "${meta##* }" ]] || { same=0; echo "differs: $path"; }
done < <(g -C "$repo" ls-tree -r "$s5")
((same)) && ok "B10: the copy's tracked files are exactly the head's" || bad "B10: tracked files changed"
grep -q "incremental = false" "$copy/.cargo/config.toml" && ! g -C "$repo" ls-tree -r --name-only "$s5" | grep -q '^.cargo/' &&
  ok "B10: the copy has an untracked cargo config turning incremental off" || bad "B10: config" "$copy/.cargo/config.toml"
build "$copy" "$copy/target" "$t/b1.log" || bad "B10: build in the copy failed" "$t/b1.log"
[[ -d "$copy/target/debug" && -z "$(ls -A "$copy/target/debug/incremental" 2>/dev/null)" ]] &&
  ok "B10: a real cargo build in the copy writes no incremental data" || bad "B10: incremental data in the copy: $(ls "$copy/target/debug/incremental" 2>&1)"
# Control: the same build in a plain checkout does write incremental data.
g -C "$repo" worktree add -q --detach "$t/plain" "$s5"
build "$t/plain" "$t/plain/target" "$t/b2.log" || bad "B10: control build failed" "$t/b2.log"
[[ -n "$(ls -A "$t/plain/target/debug/incremental" 2>/dev/null)" ]] &&
  ok "B10: control: the same build outside a copy writes incremental data" || bad "B10: control wrote none"
# A head that tracks its own cargo config: left exactly as is, with a warning.
g -C "$repo" switch -q -c withcfg main
mkdir -p "$repo/.cargo"; printf '[build]\njobs = 1\n' >"$repo/.cargo/config.toml"
(cd "$repo" && g add -A && g commit -qm cfg)
scfg="$(g -C "$repo" rev-parse HEAD)"
g -C "$repo" push -q origin "withcfg:refs/pull/10/head"
echo "$scfg" >"$STUB/head-10"
copy="$(cd "$repo" && "$repo/scripts/review-copy" 10 rev 2>"$t/rc10.err" | tail -n 1)"
[[ "$(cat "$copy/.cargo/config.toml")" == "$(printf '[build]\njobs = 1')" ]] && grep -qi "warning" "$t/rc10.err" &&
  ok "B10: a tracked cargo config is left unchanged (with a warning)" || bad "B10: tracked config" "$t/rc10.err" "$copy/.cargo/config.toml"
# G13: a head whose .cargo is a symlink: nothing is written through it.
g -C "$repo" switch -q -c withlink main
mkdir -p "$t/outside"
ln -s "$t/outside" "$repo/.cargo"
(cd "$repo" && g add -A && g commit -qm link)
g -C "$repo" push -q origin "withlink:refs/pull/11/head"
g -C "$repo" rev-parse HEAD >"$STUB/head-11"
copy="$(cd "$repo" && "$repo/scripts/review-copy" 11 rev 2>"$t/rc11.err" | tail -n 1)"
[[ -L "$copy/.cargo" && -z "$(ls -A "$t/outside")" ]] && grep -qi "warning" "$t/rc11.err" &&
  ok "G13: a tracked .cargo symlink: nothing written through it (with a warning)" || bad "G13: wrote through the link: $(ls -A "$t/outside")" "$t/rc11.err"

# C4: review-copy replaces only its own previous copy; any other dir at that path is refused, intact.
set +e; (cd "$repo" && "$repo/scripts/review-copy" 5 rev) >"$t/rc-again.out" 2>&1; ragain=$?; set -e
[[ $ragain == 0 && -f "$tmp/review-rev-5/.review-head" ]] && ok "C4: a previous review copy is replaced" || bad "C4: rerun exit $ragain" "$t/rc-again.out"
g init -q "$tmp/review-mine-5"; echo 0123456789abcdef0123456789abcdef01234567 >"$tmp/review-mine-5/.review-head"
echo precious >"$tmp/review-mine-5/work.txt"
mkdir -p "$tmp/review-notes-5"; echo precious >"$tmp/review-notes-5/notes.md"
for a in mine notes; do
  set +e; (cd "$repo" && "$repo/scripts/review-copy" 5 "$a") >"$t/rc-$a.out" 2>&1; ra=$?; set -e
  [[ $ra != 0 ]] && ok "C4: review-copy refuses to replace review-$a-5 (exit $ra)" || bad "C4: review-$a-5 replaced" "$t/rc-$a.out"
done
[[ -f "$tmp/review-mine-5/work.txt" && -d "$tmp/review-mine-5/.git" && -f "$tmp/review-notes-5/notes.md" ]] &&
  ok "C4: the refused dirs are intact" || bad "C4: refused dirs touched"

exit "$fail"
