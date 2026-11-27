#!/usr/bin/env bash
# gate-weight: 5
# Tests for scripts/mark-ready: every refusal (usage, dirty tree, no or stale stamp, PR not open,
# PR head not HEAD, gh failures) posts nothing, and the happy path posts exactly
# `ready <full-sha> <token>`. A throwaway repository holds the real mark-ready, gate (for its
# --stamp-key, with a stub toolchain) and lib; gh is scripts/tests/stub-gh. Its own HOME and TMPDIR.
# Run: scripts/tests/mark-ready.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
scripts="$(cd "$here/.." && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
unset CI RUSTFLAGS
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GIT_CONFIG_NOSYSTEM=1 STUB_DIR="$t/stub"
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$STUB_DIR"
cp "$here/stub-gh" "$t/bin/gh"
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
printf '#!/bin/sh\n[ "$1" = -V ] && echo "cargo 0.0.0 (stub)"\nexit 0\n' >"$t/bin/cargo"
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

fail=0
g() { git -c user.name=t -c user.email=t@t.invalid -c init.defaultBranch=main "$@"; }
repo="$t/repo"
g init -q "$repo"
mkdir -p "$repo/scripts"
cp "$scripts/mark-ready" "$scripts/gate" "$repo/scripts/"
cp -R "$scripts/lib" "$repo/scripts/lib"
printf 'target/\n' >"$repo/.gitignore"
echo one >"$repo/file"
(cd "$repo" && g add -A && g commit -qm one)

stamp() { (cd "$repo" && mkdir -p target/gate-stamp && scripts/gate --stamp-key >target/gate-stamp/test); }
pr() { jq -n --arg s "$1" --arg h "$2" '{state: $s, headRefOid: $h}' >"$STUB_DIR/pr.json"; }
reset_stub() { rm -f "$STUB_DIR"/*; }
# check <name> <want-exit> <want-stdout> <args>...: runs from a subdirectory of the repository.
check() {
  local name="$1" want="$2" want_out="$3" out got; shift 3
  mkdir -p "$repo/sub"
  set +e; out="$(cd "$repo/sub" && ../scripts/mark-ready "$@" 2>"$t/err")"; got=$?; set -e
  if [[ "$got" == "$want" && "$out" == "$want_out" ]]; then echo "ok   $name"
  else echo "FAIL $name: exit $got (want $want), stdout '$out' (want '$want_out')"; sed 's/^/     /' "$t/err"; fail=1; fi
}
nothing_posted() {
  if [[ ! -e "$STUB_DIR/posted" ]] && ! grep -q '^pr comment' "$STUB_DIR/calls" 2>/dev/null; then echo "ok   $1: nothing posted"
  else echo "FAIL $1: a comment was posted"; fail=1; fi
}
no_gh() {
  if [[ ! -e "$STUB_DIR/calls" ]]; then echo "ok   $1: gh not called"
  else echo "FAIL $1: gh was called: $(cat "$STUB_DIR/calls")"; fail=1; fi
}

head1="$(git -C "$repo" rev-parse HEAD)"
other=$(printf 'b%.0s' {1..40})

# --- usage -----------------------------------------------------------------------------------------
for args in "" "7" "7 r1 extra" "x r1" "7 R1" "7 r" "7 r1xy" "7 ready" "7 1"; do
  reset_stub; stamp; pr OPEN "$head1"
  # shellcheck disable=SC2086 # split on purpose
  check "usage: '$args'" 64 "" $args
  no_gh "usage: '$args'"
done

# --- dirty trees -------------------------------------------------------------------------------------
reset_stub; stamp; pr OPEN "$head1"
echo two >"$repo/file"
check "modified file" 2 "" 7 r1
no_gh "modified file"
grep -q 'file' "$t/err" && echo "ok   dirty: the file is named" || { echo "FAIL dirty: file not named"; fail=1; }
git -C "$repo" checkout -q -- file

reset_stub; stamp; pr OPEN "$head1"
echo new >"$repo/file"; git -C "$repo" add file
check "staged change" 2 "" 7 r1
no_gh "staged change"
git -C "$repo" reset -q; git -C "$repo" checkout -q -- file

reset_stub; stamp; pr OPEN "$head1"
echo u >"$repo/untracked"
check "untracked file" 2 "" 7 r1
no_gh "untracked file"
rm -f "$repo/untracked"

reset_stub; stamp; pr OPEN "$head1"
mkdir -p "$repo/target/x"; echo ignored >"$repo/target/x/f"
check "ignored file only: not dirty" 0 "$head1" 7 r1
rm -rf "$repo/target/x"

# --- the pass stamp ----------------------------------------------------------------------------------
reset_stub; rm -rf "$repo/target"; pr OPEN "$head1"
check "no stamp" 3 "" 7 r1
no_gh "no stamp"

reset_stub; stamp; pr OPEN "$head1"
echo "0000000000000000000000000000000000000000 rustc 0.0.0 (stub) | cargo 0.0.0 (stub) | RUSTFLAGS=" >"$repo/target/gate-stamp/test"
check "stamp of another tree" 3 "" 7 r1
no_gh "stamp of another tree"

# A stamp written for an earlier tree no longer matches after a commit.
reset_stub; stamp
echo three >"$repo/file"; (cd "$repo" && g commit -qam three)
head2="$(git -C "$repo" rev-parse HEAD)"; pr OPEN "$head2"
check "stamp from before the last commit" 3 "" 7 r1
no_gh "stamp from before the last commit"

reset_stub; stamp; pr OPEN "$head2"
RUSTFLAGS="-Cfoo" check "stamp with other RUSTFLAGS" 3 "" 7 r1

# --- the PR ------------------------------------------------------------------------------------------
reset_stub; stamp; pr OPEN "$head1"
check "PR head is an older commit" 4 "" 7 r1
nothing_posted "PR head is an older commit"
grep -q "$head1" "$t/err" && echo "ok   head refusal names the PR head" || { echo "FAIL head refusal message"; fail=1; }

reset_stub; stamp; pr OPEN "$other"
check "PR head is another commit" 4 "" 7 r1
nothing_posted "PR head is another commit"

for st in MERGED CLOSED; do
  reset_stub; stamp; pr "$st" "$head2"
  check "PR $st" 5 "" 7 r1
  nothing_posted "PR $st"
done

reset_stub; stamp; pr OPEN "$head2"; touch "$STUB_DIR/fail-pr"
check "gh pr view fails" 6 "" 7 r1
nothing_posted "gh pr view fails"

reset_stub; stamp; pr OPEN "$head2"; touch "$STUB_DIR/fail-comment"
check "gh pr comment fails" 6 "" 7 r1

# --- happy path -------------------------------------------------------------------------------------
reset_stub; stamp; pr OPEN "$head2"
check "all checks hold: posts and prints the sha" 0 "$head2" 7 r12
if [[ "$(cat "$STUB_DIR/posted")" == "ready $head2 r12" ]] && [[ "$(grep -c '^pr comment' "$STUB_DIR/calls")" == 1 ]] &&
  grep -q "^pr comment 7 --body ready $head2 r12\$" "$STUB_DIR/calls"; then
  echo "ok   happy path: exactly one comment on PR 7, body 'ready <sha> r12'"
else
  echo "FAIL happy path body: '$(cat "$STUB_DIR/posted" 2>&1)'; calls: $(cat "$STUB_DIR/calls")"; fail=1
fi
# The marker is what scripts/wait-pr --ready accepts.
jq -n --rawfile b "$STUB_DIR/posted" '[{body: $b}]' >"$STUB_DIR/comments.json"
set +e; w="$("$scripts/wait-pr" 7 --ready r12 --timeout 2 --interval 1 2>"$t/werr")"; wrc=$?; set -e
if [[ $wrc == 0 && "$w" == "$head2" ]]; then echo "ok   wait-pr --ready r12 accepts the posted marker"
else echo "FAIL wait-pr on the posted marker: exit $wrc, '$w'"; sed 's/^/     /' "$t/werr"; fail=1; fi

# Neither a push nor a gate run: git refs and the stamp are as before.
before="$(git -C "$repo" for-each-ref; cat "$repo/target/gate-stamp/test")"
reset_stub; pr OPEN "$head2"
check "happy path again (r13)" 0 "$head2" 7 r13
after="$(git -C "$repo" for-each-ref; cat "$repo/target/gate-stamp/test")"
[[ "$before" == "$after" ]] && echo "ok   refs and stamp unchanged (no push, no gate run)" ||
  { echo "FAIL refs or stamp changed"; fail=1; }
# --- the shared token table (T1): the same file wait-pr.test.sh reads -----------------------------
while IFS=$'\t' read -r verdict tok; do
  [[ "$verdict" == accept || "$verdict" == refuse ]] || continue
  [[ "$tok" == "(empty)" ]] && tok=""
  reset_stub; pr OPEN "$head2"
  if [[ "$verdict" == accept ]]; then
    check "token '$tok' accepted" 0 "$head2" 7 "$tok"
    [[ "$(cat "$STUB_DIR/posted")" == "ready $head2 $tok" ]] && echo "ok   token '$tok': marker posted" ||
      { echo "FAIL token '$tok': posted '$(cat "$STUB_DIR/posted" 2>&1)'"; fail=1; }
  else
    check "token '$tok' refused" 64 "" 7 "$tok"
    no_gh "token '$tok' refused"
    grep -qxF "mark-ready: token must match ^r[0-9]+[a-z]?\$ (r1, r2, r1a): '$tok'" "$t/err" &&
      echo "ok   token '$tok': the refusal line names the pattern" ||
      { echo "FAIL token '$tok': pattern not named"; sed 's/^/     /' "$t/err"; fail=1; }
  fi
done <"$here/tokens.txt"
[[ "$(grep -c $'^accept\t' "$here/tokens.txt")" -ge 4 && "$(grep -c $'^refuse\t' "$here/tokens.txt")" -ge 8 ]] &&
  echo "ok   token table read" || { echo "FAIL token table missing or short"; fail=1; }
# A skip-worktree file hides a modification from `git status`: the working tree is not HEAD's tree,
# and a stamp written for it must not let mark-ready post.
reset_stub; pr OPEN "$head2"
git -C "$repo" update-index --skip-worktree file
echo hidden >"$repo/file"
stamp
check "skip-worktree change: stamp is for another tree than HEAD's" 3 "" 7 r1
nothing_posted "skip-worktree change"
git -C "$repo" update-index --no-skip-worktree file; git -C "$repo" checkout -q -- file
exit "$fail"
