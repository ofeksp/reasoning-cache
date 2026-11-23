#!/usr/bin/env bash
# gate-weight: 15
# Tests for `scripts/merge-pr --update` and the pre-push hook's skip for its push (slice
# tooling/03, D1-D9; owner decision O1 (d)). A throwaway origin, a stub gh that reads PR heads from
# that origin, a stub gate-pr and gate (they record what they were asked to run), and a git
# pre-push hook that hands the pushed ref to scripts/pre-push-gate the way prek does
# (PRE_COMMIT_FROM_REF, PRE_COMMIT_TO_REF, PRE_COMMIT_REMOTE_BRANCH). Its own HOME and TMPDIR;
# nothing is pushed anywhere but the throwaway origin.
# Run: scripts/tests/merge-pr-update.test.sh
set -euo pipefail
# Under a git hook git exports GIT_DIR etc.; clear them so the throwaway repos below are the ones
# git acts on, never the real repository (A14).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
scripts="$(cd "$here/.." && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
unset CI GATE_SLOT_HELD GATE_SLOT_OWNER GATE_SLOT_WAIT GATE_NO_STAMP GATE_PR_TARGET_DIR \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR MERGE_PR_UPDATE_TRIES \
  MERGE_PR_UPDATE_AUTH GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL EMAIL
# Hermetic against an enclosing gate, gate-pr, merge-pr or pre-push hook (tooling/03 r4): none of
# their knobs (GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_*) or build redirections reach the
# throwaway gates below; what this test needs, it sets itself.
unset $(env | sed -nE 's/^((GATE|MERGE_PR|PRE_COMMIT|PRE_PUSH)_[A-Za-z0-9_]*)=.*/\1/p') CARGO_INCREMENTAL \
  CARGO_TARGET_DIR CARGO_BUILD_TARGET_DIR CARGO_BUILD_BUILD_DIR
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" STUB="$t/stub" MARKS="$t/marks"
export GIT_CONFIG_NOSYSTEM=1 MERGE_PR_HEAD_WAIT=5
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$STUB" "$MARKS"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
g() { git -c user.name=t -c user.email=t@t.invalid -c init.defaultBranch=main "$@"; }

origin="$t/origin.git"
export ORIGIN="$origin"
# Stub gh. `pr view <n>`: the head is refs/heads/<branch> of the origin ($STUB/branch-<n>, default
# feat), unless $STUB/stale-head holds one (a view taken before someone else pushed); it also
# points refs/pull/<n>/head at the branch, as GitHub does. `pr merge` refuses unless the branch is
# at --match-head-commit, else records the merge.
cat >"$t/bin/gh" <<'EOF'
#!/usr/bin/env bash
n="$3"; b="$(cat "$STUB/branch-$n" 2>/dev/null || echo feat)"
head() { git --git-dir="$ORIGIN" rev-parse "refs/heads/$b"; }
case "$1 $2" in
  "pr view")
    git --git-dir="$ORIGIN" update-ref "refs/pull/$n/head" "refs/heads/$b"
    if [[ "$*" == *headRefName* && -e "$STUB/move-main-on-name" ]]; then
      rm -f "$STUB/move-main-on-name"; w="$(mktemp -d)"; git clone -q "$ORIGIN" "$w/c"
      (cd "$w/c" && echo "$RANDOM" >"name-$RANDOM.txt" && git add -A &&
        git -c user.name=m -c user.email=m@m.invalid commit -qm "main moves" && git push -q origin HEAD:main)
      rm -rf "$w"
    fi
    if [[ "$*" == *headRefName* ]]; then printf '%s\t%s\n' "$b" "$(cat "$STUB/cross-$n" 2>/dev/null || echo false)"
    elif [[ -s "$STUB/stale-head" ]]; then cat "$STUB/stale-head"
    else head; fi ;;
  "pr merge")
    want=""; while (($#)); do [[ "$1" == --match-head-commit ]] && want="$2"; shift; done
    [[ "$(head)" == "$want" ]] || { echo "gh: head is not $want" >&2; exit 1; }
    echo "merged $n $want" >>"$STUB/merged" ;;
  "pr comment") cat >/dev/null ;;
  *) echo "stub gh: unhandled: $*" >&2; exit 1 ;;
esac
EOF
chmod +x "$t/bin/gh"
export PATH="$t/bin:$PATH"

# --- the repository: real merge-pr, pre-push-gate and lib; stub gate-pr, gate, clean-targets ----
repo="$t/repo"
g init -q "$repo"
git -C "$repo" config user.name "Repo Owner"
git -C "$repo" config user.email "owner@example.invalid"
mkdir -p "$repo/scripts"
cp "$scripts/merge-pr" "$scripts/pre-push-gate" "$repo/scripts/"
cp -R "$scripts/lib" "$repo/scripts/lib"
# Stub gate-pr: records "<level> <sha>"; $STUB/gate-fail fails it, $STUB/gate-busy exits 75;
# $STUB/move-main (a count) pushes a new commit to origin main during that many runs;
# $STUB/move-head pushes someone else's commit to the PR branch during the run.
cat >"$repo/scripts/gate-pr" <<'EOF'
#!/usr/bin/env bash
echo "$2 $3" >>"$MARKS/gate-pr.calls"
[[ -e "$STUB/gate-busy" ]] && exit 75
w="$(mktemp -d)"; git clone -q "$ORIGIN" "$w/c"
if [[ -s "$STUB/move-main" && "$(cat "$STUB/move-main")" -gt 0 ]]; then
  echo $(( $(cat "$STUB/move-main") - 1 )) >"$STUB/move-main"
  (cd "$w/c" && echo "$RANDOM$RANDOM" >"main-$RANDOM.txt" && git add -A &&
    git -c user.name=m -c user.email=m@m.invalid commit -qm "main moves" && git push -q origin HEAD:main)
fi
if [[ -e "$STUB/move-head" ]]; then
  (cd "$w/c" && git checkout -q feat && echo x >other.txt && git add -A &&
    git -c user.name=o -c user.email=o@o.invalid commit -qm "someone else" && git push -q origin feat 2>/dev/null)
fi
rm -rf "$w"
[[ -e "$STUB/gate-fail" ]] && exit 1
exit 0
EOF
# Stub gate (run by pre-push-gate): records "<level> <HEAD>".
cat >"$repo/scripts/gate" <<'EOF'
#!/usr/bin/env bash
echo "$1 $(git rev-parse HEAD)" >>"$MARKS/gate.calls"
EOF
printf '#!/usr/bin/env bash\necho "$*" >>"$MARKS/clean.calls"\n' >"$repo/scripts/clean-targets"
chmod +x "$repo/scripts"/*
printf 'shared line 1\nshared line 2\n' >"$repo/shared.txt"
(cd "$repo" && g add -A && g commit -qm base)
g init -q --bare "$origin"
g -C "$repo" remote add origin "$origin"
g -C "$repo" push -q origin main
# The pre-push hook, as prek runs it: the first pushed ref in PRE_COMMIT_*, then pre-push-gate.
hooks="$(git -C "$repo" rev-parse --git-path hooks)"
case "$hooks" in /*) ;; *) hooks="$repo/$hooks" ;; esac
mkdir -p "$hooks"
cat >"$hooks/pre-push" <<'EOF'
#!/usr/bin/env bash
read -r lref lsha rref rsha || exit 0
export PRE_COMMIT_FROM_REF="$rsha" PRE_COMMIT_TO_REF="$lsha" PRE_COMMIT_REMOTE_BRANCH="$rref" PRE_COMMIT_REMOTE_NAME="$1"
exec scripts/pre-push-gate
EOF
chmod +x "$hooks/pre-push"

# on_main <file> <text>: a commit on origin main (from a side clone). Prints its SHA.
on_main() {
  local c="$t/side"; rm -rf "$c"; g clone -q "$origin" "$c"
  printf '%s\n' "$2" >"$c/$1"; (cd "$c" && g add -A && g commit -qm "main: $1" && g push -q origin HEAD:main)
  g -C "$c" rev-parse HEAD; rm -rf "$c"
}
# feature <file> <text> [base]: a fresh PR branch feat (from origin main, or <base>) with one
# commit, pushed (forced: each case starts over). Prints its SHA.
feature() {
  local c="$t/side"; rm -rf "$c"; g clone -q "$origin" "$c"
  g -C "$c" checkout -q -b feat "${3:-origin/main}"
  printf '%s\n' "$2" >"$c/$1"; (cd "$c" && g add -A && g commit -qm "feat: $1" && g push -q -f origin feat)
  g -C "$c" rev-parse HEAD; rm -rf "$c"
}
branch_head() { git --git-dir="$origin" rev-parse refs/heads/feat; }
reset_marks() { rm -f "$MARKS"/*.calls "$STUB"/merged "$STUB"/gate-fail "$STUB"/gate-busy "$STUB"/move-main "$STUB"/move-head "$STUB"/stale-head "$STUB"/move-main-on-name; }
# merge <out> [args...]: run merge-pr from the repo's main checkout; sets $rc.
merge() {
  local out="$1"; shift
  g -C "$repo" fetch -q origin
  set +e; (cd "$repo" && exec "$repo/scripts/merge-pr" "$@") >"$t/$out" 2>&1; rc=$?; set -e
}
worktrees() { git -C "$repo" worktree list --porcelain | grep -c '^worktree '; }

# =================================================================================================
# D6/D9: the pre-push hook on its own (scripts/pre-push-gate with prek's variables).
reset_marks
head="$(feature feat1.txt one)"
main1="$(on_main main1.txt one)"
g -C "$repo" fetch -q origin
# U: the clean update commit, made the way merge-pr makes it.
mk_merge() { # <first parent> <second parent> [extra file]: prints the merge commit's SHA
  local w="$t/mk"; rm -rf "$w"; g -C "$repo" worktree add -q --detach "$w" "$1"
  (cd "$w" && g merge -q --no-ff --no-edit "$2" >/dev/null)
  if [[ -n "${3:-}" ]]; then (cd "$w" && echo extra >"$3" && g add -A && g commit -q --amend --no-edit); fi
  g -C "$w" rev-parse HEAD; g -C "$repo" worktree remove --force "$w"
}
U="$(mk_merge "$head" "$main1")"
auth() { # <sha> [from] [branch] [pid]: a fresh authorisation file, as merge-pr writes it, bound
  # to this test shell (an ancestor of the hook) unless [pid] says otherwise; prints its path
  local d; d="$(mktemp -d "$TMPDIR/merge-pr-auth.XXXXXX")"
  printf 'sha=%s from=%s branch=%s pid=%s\n' "$1" "${2:-$head}" "${3:-refs/heads/feat}" "${4:-$$}" >"$d/auth"
  printf '%s\n' "$d/auth"
}
hook() { # <out> <to> [env...]: run pre-push-gate in a worktree at <to>, as a push of <to> to feat
  local out="$1" to="$2" w="$t/hookwt"; shift 2
  rm -rf "$w"; g -C "$repo" worktree add -q --detach "$w" "$to"
  rm -f "$MARKS/gate.calls"
  set +e
  (cd "$w" && exec env PRE_COMMIT_FROM_REF="$head" PRE_COMMIT_TO_REF="$to" PRE_COMMIT_REMOTE_BRANCH=refs/heads/feat \
    PRE_COMMIT_REMOTE_NAME=origin "$@" scripts/pre-push-gate) >"$t/$out" 2>&1
  hrc=$?; set -e
  g -C "$repo" worktree remove --force "$w"
}
level_run() { cut -d' ' -f1 "$MARKS/gate.calls" 2>/dev/null | tr '\n' ' ' | sed 's/ $//'; }

hook plain.out "$U"
[[ "$(level_run)" == test ]] && ok "D6: an ordinary push (no authorisation) runs gate test" || bad "D6: plain push ran '$(level_run)'" "$t/plain.out"
a="$(auth "$U")"
hook auth.out "$U" MERGE_PR_UPDATE_AUTH="$a"
[[ $hrc == 0 && "$(level_run)" == fast ]] && grep -q "$U" "$t/auth.out" && grep -qi "gate test" "$t/auth.out" &&
  ok "D6: an authorised clean update push runs gate fast, not gate test, naming the SHA" || bad "D6: authorised push ran '$(level_run)'" "$t/auth.out"
[[ ! -e "$a" ]] && ok "D6: the authorisation is used up by that push" || bad "D6: authorisation still on disk"
hook reuse.out "$U" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: a reused authorisation (variable left in the environment) runs gate test" || bad "D6: reuse ran '$(level_run)'" "$t/reuse.out"
a="$(auth "$U")"
hook nomark.out "$U"
[[ "$(level_run)" == test && -e "$a" ]] && ok "D6: an authorisation on disk without the push's variable runs gate test" || bad "D6: marker alone ran '$(level_run)'" "$t/nomark.out"
other="$(mk_merge "$head" "$main1" other.txt)"
a="$(auth "$U")"
hook othersha.out "$other" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: a push of another SHA than the authorised one runs gate test" || bad "D6: other SHA ran '$(level_run)'" "$t/othersha.out"
a="$(auth "$other")"
hook extra.out "$other" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && grep -qi "tree" "$t/extra.out" && ok "D6: an update commit with an extra change (tree is not the clean merge) runs gate test" ||
  bad "D6: extra change ran '$(level_run)'" "$t/extra.out"
swapped="$(mk_merge "$main1" "$head")"
a="$(auth "$swapped")"
hook swapped.out "$swapped" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: parents in the wrong order (main first) run gate test" || bad "D6: swapped ran '$(level_run)'" "$t/swapped.out"
side="$(feature side.txt s "$head")"; g -C "$repo" fetch -q origin  # not in origin/main
notmain="$(mk_merge "$head" "$side")"
a="$(auth "$notmain")"
hook notmain.out "$notmain" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: a second parent not in origin/main runs gate test" || bad "D6: not-main ran '$(level_run)'" "$t/notmain.out"
single="$main1"
a="$(auth "$single")"
hook single.out "$single" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: a one-parent commit runs gate test" || bad "D6: single parent ran '$(level_run)'" "$t/single.out"
# Crafted commits that pass every check but one.
craft() { # <tree> <parent>...: a commit with exactly that tree and those parents
  local tree="$1" args=(); shift
  for p in "$@"; do args+=(-p "$p"); done
  g -C "$repo" commit-tree "$tree" "${args[@]}" -m crafted
}
clean_tree="$(g -C "$repo" merge-tree --write-tree "$head" "$main1")"
twin="$(craft "$clean_tree" "$head" "$main1")" # another clean update commit, another SHA
[[ "$twin" != "$U" ]] || twin="$(g -C "$repo" commit-tree "$clean_tree" -p "$head" -p "$main1" -m twin2)"
a="$(auth "$U")"
hook twin.out "$twin" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: a clean update commit other than the authorised SHA runs gate test" || bad "D6: twin ran '$(level_run)'" "$t/twin.out"
octopus="$(craft "$clean_tree" "$head" "$main1" "$main1~1")"
a="$(auth "$octopus")"
hook octopus.out "$octopus" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: three parents (the clean tree otherwise) run gate test" || bad "D6: octopus ran '$(level_run)'" "$t/octopus.out"
side_tree="$(g -C "$repo" merge-tree --write-tree "$side" "$main1")"
wrongfirst="$(craft "$side_tree" "$side" "$main1")" # a clean merge, but not of the branch head
a="$(auth "$wrongfirst")"
hook wrongfirst.out "$wrongfirst" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: a first parent other than the remote branch head runs gate test" || bad "D6: wrong first parent ran '$(level_run)'" "$t/wrongfirst.out"
a="$(auth "$U" "$head" refs/heads/elsewhere)"
hook branch.out "$U" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: an authorisation for another branch runs gate test" || bad "D6: branch ran '$(level_run)'" "$t/branch.out"
a="$(auth "$U" "$main1")"
hook from.out "$U" MERGE_PR_UPDATE_AUTH="$a"
[[ "$(level_run)" == test ]] && ok "D6: an authorisation naming another previous head runs gate test" || bad "D6: from ran '$(level_run)'" "$t/from.out"
# The remote branch is not at the authorised previous head (it is at an ancestor, so the push is
# still a fast-forward and carries $head along): no skip.
a="$(auth "$U")"
hook behind.out "$U" MERGE_PR_UPDATE_AUTH="$a" PRE_COMMIT_FROM_REF="$(g -C "$repo" rev-parse "$head~1")"
[[ "$(level_run)" == test ]] && ok "D6: remote branch head before the push is not the first parent: gate test" ||
  bad "D6: remote at head~1 ran '$(level_run)'" "$t/behind.out"
# A symlink to a real authorisation, a record no running merge-pr wrote (no pid, an unrelated
# live pid), and a file outside a merge-pr-auth dir: gate test; that file is left untouched.
real="$(auth "$U")"; d="$(mktemp -d "$TMPDIR/merge-pr-auth.XXXXXX")"; ln -s "$real" "$d/auth"
hook symlink.out "$U" MERGE_PR_UPDATE_AUTH="$d/auth"
[[ "$(level_run)" == test && -e "$real" ]] && ok "D6: a symlinked authorisation runs gate test" || bad "D6: symlink ran '$(level_run)'" "$t/symlink.out"
d="$(mktemp -d "$TMPDIR/merge-pr-auth.XXXXXX")"
printf 'sha=%s from=%s branch=refs/heads/feat\n' "$U" "$head" >"$d/auth"
hook nopid.out "$U" MERGE_PR_UPDATE_AUTH="$d/auth"
[[ "$(level_run)" == test ]] && ok "D6: a standalone record (no merge-pr pid) runs gate test" || bad "D6: no pid ran '$(level_run)'" "$t/nopid.out"
(exec sleep 60) & stranger=$!
a="$(auth "$U" "$head" refs/heads/feat "$stranger")"
hook stranger.out "$U" MERGE_PR_UPDATE_AUTH="$a"
kill "$stranger" 2>/dev/null || true; wait "$stranger" 2>/dev/null || true
[[ "$(level_run)" == test && -e "$a" ]] && ok "D6: an authorisation bound to a process that is not running the push runs gate test, unconsumed" ||
  bad "D6: stranger pid ran '$(level_run)'" "$t/stranger.out"
mkdir -p "$t/precious"; printf 'sha=%s from=%s branch=refs/heads/feat pid=%s\n' "$U" "$head" "$$" >"$t/precious/auth"
hook precious.out "$U" MERGE_PR_UPDATE_AUTH="$t/precious/auth"
[[ "$(level_run)" == test && -f "$t/precious/auth" ]] && ok "D6: a file outside a merge-pr-auth dir runs gate test and is left untouched" ||
  bad "D6: other file ran '$(level_run)'" "$t/precious.out"
# The local origin/main ref rewritten to a commit that is not on the remote: the second parent
# is checked against the remote's live main, so no skip.
evil="$(g -C "$repo" commit-tree "$(g -C "$repo" rev-parse "$main1^{tree}")" -p "$main1" -m evil)"
real_main="$(g -C "$repo" rev-parse refs/remotes/origin/main)"
g -C "$repo" update-ref refs/remotes/origin/main "$evil"
evilmerge="$(mk_merge "$head" "$evil")"
a="$(auth "$evilmerge")"
hook evil.out "$evilmerge" MERGE_PR_UPDATE_AUTH="$a"
g -C "$repo" update-ref refs/remotes/origin/main "$real_main"
[[ "$(level_run)" == test ]] && ok "D6: a second parent only in a rewritten local origin/main (not the remote's main) runs gate test" ||
  bad "D6: forged origin/main ran '$(level_run)'" "$t/evil.out"
# The remote name is checked before `git ls-remote` (security round 2, I6): an option-shaped name
# runs gate test and is never passed to git.
a="$(auth "$U")"
hook badremote.out "$U" MERGE_PR_UPDATE_AUTH="$a" PRE_COMMIT_REMOTE_NAME="--upload-pack=touch $t/pwned"
[[ "$(level_run)" == test && ! -e "$t/pwned" ]] && grep -q "unexpected remote name" "$t/badremote.out" &&
  ok "D6: an option-shaped remote name runs gate test, never reaching git" || bad "D6: bad remote ran '$(level_run)'" "$t/badremote.out"
# A remote that does not answer (I8): ls-remote is cut off after PRE_PUSH_LS_REMOTE_TIMEOUT.
mkdir -p "$t/slowgit"
printf '#!/usr/bin/env bash\n[[ "$1" == ls-remote ]] && exec sleep 60\nexec "%s" "$@"\n' "$(command -v git)" >"$t/slowgit/git"
chmod +x "$t/slowgit/git"
a="$(auth "$U")"
start=$SECONDS
hook slow.out "$U" MERGE_PR_UPDATE_AUTH="$a" PRE_PUSH_LS_REMOTE_TIMEOUT=1 PATH="$t/slowgit:$PATH"
took=$((SECONDS - start))
[[ "$(level_run)" == test && $took -lt 20 ]] && ok "D6: a remote that does not answer: ls-remote is cut off (${took}s), gate test runs" ||
  bad "D6: slow remote ran '$(level_run)' in ${took}s" "$t/slow.out"

# =================================================================================================
# D1/D2/D7: a clean update, gated and merged.
reset_marks
head="$(feature f2.txt two)"
main2="$(on_main m2.txt two)"
before_wt="$(worktrees)"
g -C "$repo" fetch -q origin
set +e; (cd "$repo" && exec env GIT_AUTHOR_NAME=Intruder GIT_AUTHOR_EMAIL=i@i.invalid GIT_COMMITTER_NAME=Intruder \
  GIT_COMMITTER_EMAIL=i@i.invalid "$repo/scripts/merge-pr" --update 9 "$head") >"$t/clean.out" 2>&1; rc=$?; set -e
U="$(branch_head)"
g -C "$repo" fetch -q origin
if [[ $rc == 0 && "$U" != "$head" ]]; then ok "D1: --update merges origin/main into the head and pushes the update commit"
else bad "D1: clean update, exit $rc" "$t/clean.out"; fi
[[ "$(g -C "$repo" rev-list --parents -n 1 "$U")" == "$U $head $main2" ]] &&
  ok "D1: the update commit has exactly two parents, the previous head first, origin/main second" ||
  bad "D1: parents $(g -C "$repo" rev-list --parents -n 1 "$U")"
[[ "$(g -C "$repo" rev-parse "$U^{tree}")" == "$(g -C "$repo" merge-tree --write-tree "$head" "$main2")" ]] &&
  ok "D1: its tree is git's conflict-free merge of the two" || bad "D1: tree differs"
[[ "$(g -C "$repo" log -1 --format='%an <%ae>|%cn <%ce>' "$U")" == "Repo Owner <owner@example.invalid>|Repo Owner <owner@example.invalid>" ]] &&
  ok "D1/D9: author and committer are the repository's configured git user (not the environment's)" ||
  bad "D1: identity $(g -C "$repo" log -1 --format='%an <%ae>|%cn <%ce>' "$U")"
[[ "$(cat "$MARKS/gate.calls" 2>/dev/null)" == "fast $U" ]] &&
  ok "D6/D9: its own push ran gate fast, not gate test, on the update commit" || bad "D6: hook ran" "$MARKS/gate.calls" "$t/clean.out"
[[ "$(cat "$MARKS/gate-pr.calls" 2>/dev/null)" == "full $U" ]] && grep -q "merged 9 $U" "$STUB/merged" &&
  ok "D2/D7: gate-pr full ran on exactly the pushed head, then the merge matched that head" || bad "D2: gate/merge" "$MARKS/gate-pr.calls" "$STUB/merged" "$t/clean.out"
[[ "$(worktrees)" == "$before_wt" && -z "$(find "$TMPDIR" -maxdepth 1 -name 'merge-pr-update*' 2>/dev/null)" ]] &&
  ok "D1: the throwaway worktree is gone" || bad "D1: worktrees $(worktrees) (before $before_wt)" "$t/clean.out"
grep -q -- "--after-merge 9 $U --also-head $head" "$MARKS/clean.calls" 2>/dev/null &&
  ok "D2: post-merge cleanup gets the merged head and the approved head it updated" || bad "D2: cleanup args" "$MARKS/clean.calls" "$t/clean.out"

# Already up to date: nothing created or pushed; plain merge-pr.
reset_marks
head="$(feature f3.txt three)"
merge uptodate.out --update 9 "$head"
[[ $rc == 0 && "$(branch_head)" == "$head" && ! -e "$MARKS/gate.calls" && "$(cat "$MARKS/gate-pr.calls")" == "full $head" ]] &&
  ok "D1: a head that already contains origin/main: nothing pushed, plain merge-pr on it" || bad "D1: up to date, exit $rc" "$t/uptodate.out"

# =================================================================================================
# D3: a conflict aborts cleanly.
reset_marks
head="$(feature shared.txt "feature side")"
on_main shared.txt "main side" >/dev/null
before_wt="$(worktrees)"
merge conflict.out --update 9 "$head"
[[ $rc != 0 && "$(branch_head)" == "$head" && ! -e "$MARKS/gate-pr.calls" && ! -e "$STUB/merged" ]] &&
  ok "D3: a merge conflict: non-zero, nothing pushed, gated or merged" || bad "D3: conflict, exit $rc" "$t/conflict.out"
grep -q "shared.txt" "$t/conflict.out" && grep -qi "by hand" "$t/conflict.out" &&
  ok "D3: the message names the conflicting path and says to merge main in by hand" || bad "D3: message" "$t/conflict.out"
[[ "$(worktrees)" == "$before_wt" ]] && ok "D3: no worktree left" || bad "D3: worktrees $(worktrees) (before $before_wt)"

# =================================================================================================
# D4: the gate fails on the pushed head: nothing merged; the update commit stays.
reset_marks
head="$(feature f4.txt four)"
on_main m4.txt four >/dev/null
touch "$STUB/gate-fail"
merge gatefail.out --update 9 "$head"
U="$(branch_head)"
[[ $rc == 1 && "$U" != "$head" && ! -e "$STUB/merged" && "$(cat "$MARKS/gate-pr.calls")" == "full $U" ]] &&
  ok "D4: gate full fails on the pushed head: exit 1, nothing merged, the update commit stays on the branch" || bad "D4: exit $rc" "$t/gatefail.out"

# D5: exit 75 passes through, not retried.
reset_marks
head="$(feature f5.txt five)"
on_main m5.txt five >/dev/null
touch "$STUB/gate-busy"
merge busy.out --update 9 "$head"
[[ $rc == 75 && "$(wc -l <"$MARKS/gate-pr.calls" | tr -d ' ')" == 1 && ! -e "$STUB/merged" ]] &&
  ok "D5: exit 75 (no free slot) passes through unchanged, not retried" || bad "D5: busy, exit $rc" "$t/busy.out"

# =================================================================================================
# D5: main moves during the gate: a new update commit and a second gate run, then the merge.
reset_marks
head="$(feature f6.txt six)"
on_main m6.txt six >/dev/null
echo 1 >"$STUB/move-main"
merge moved.out --update 9 "$head"
U2="$(branch_head)"; g -C "$repo" fetch -q origin
calls="$(wc -l <"$MARKS/gate-pr.calls" | tr -d ' ')"
U1="$(head -n 1 "$MARKS/gate-pr.calls" | cut -d' ' -f2)"
[[ $rc == 0 && $calls == 2 && "$U1" != "$U2" && "$(tail -n 1 "$MARKS/gate-pr.calls")" == "full $U2" ]] &&
  grep -q "merged 9 $U2" "$STUB/merged" && grep -q "origin/main moved during the gate run" "$t/moved.out" &&
  ok "D5: main moved during the gate: reported, a second update commit, a second gate run, merged at that head" ||
  bad "D5: moved, exit $rc, $calls gate runs" "$t/moved.out" "$MARKS/gate-pr.calls"
[[ "$(g -C "$repo" rev-list --parents -n 1 "$U2" | cut -d' ' -f2)" == "$U1" && "$(g -C "$repo" rev-list --parents -n 1 "$U2" | cut -d' ' -f3)" == "$(g -C "$repo" rev-parse origin/main)" ]] &&
  ok "D5: the second update commit merges the new main into the head it pushed first" || bad "D5: second parents"

# main keeps moving: the attempt limit ends it without merging.
reset_marks
head="$(feature f7.txt seven)"
on_main m7.txt seven >/dev/null
echo 9 >"$STUB/move-main"
merge limit.out --update 9 "$head"
[[ $rc != 0 && $rc != 75 && "$(wc -l <"$MARKS/gate-pr.calls" | tr -d ' ')" == 3 && ! -e "$STUB/merged" ]] &&
  ok "D5: main moving on every run: MERGE_PR_UPDATE_TRIES (default 3) attempts, then non-zero without merging" ||
  bad "D5: limit, exit $rc" "$t/limit.out" "$MARKS/gate-pr.calls"
reset_marks
head="$(feature f8.txt eight)"
on_main m8.txt eight >/dev/null
echo 9 >"$STUB/move-main"
set +e; (cd "$repo" && MERGE_PR_UPDATE_TRIES=2 exec "$repo/scripts/merge-pr" --update 9 "$head") >"$t/limit2.out" 2>&1; rc=$?; set -e
[[ $rc != 0 && "$(wc -l <"$MARKS/gate-pr.calls" | tr -d ' ')" == 2 && ! -e "$STUB/merged" ]] &&
  ok "D5: MERGE_PR_UPDATE_TRIES=2: two attempts" || bad "D5: tries=2, exit $rc" "$t/limit2.out"
for v in x 0 -1 1.5; do
  set +e; (cd "$repo" && MERGE_PR_UPDATE_TRIES="$v" exec "$repo/scripts/merge-pr" --update 9 "$head") >"$t/tries.out" 2>&1; rc=$?; set -e
  [[ $rc == 64 ]] || bad "D5: MERGE_PR_UPDATE_TRIES=$v exit $rc (want 64)" "$t/tries.out"
done

# =================================================================================================
# D5: the PR head moved by someone else during the gate: stop, merge nothing.
reset_marks
head="$(feature f9.txt nine)"
on_main m9.txt nine >/dev/null
touch "$STUB/move-head"
merge headmoved.out --update 9 "$head"
[[ $rc == 1 && ! -e "$STUB/merged" && "$(wc -l <"$MARKS/gate-pr.calls" | tr -d ' ')" == 1 ]] && grep -q "not the approved" "$t/headmoved.out" &&
  ok "D5: the head moved by someone else during the gate: the head-moved message, nothing merged, no retry" ||
  bad "D5: head moved, exit $rc" "$t/headmoved.out"
# D2: the branch moved after merge-pr read the head: the update push is refused (fast-forward only).
reset_marks
head="$(feature f10.txt ten)"
on_main m10.txt ten >/dev/null
echo "$head" >"$STUB/stale-head"
newer="$(feature f10b.txt newer "$head")"
merge stale.out --update 9 "$head"
[[ $rc != 0 && "$(branch_head)" == "$newer" && ! -e "$MARKS/gate-pr.calls" && ! -e "$STUB/merged" ]] &&
  ok "D2: the branch moved meanwhile: the push is refused (no force), nothing gated or merged" || bad "D2: stale, exit $rc" "$t/stale.out"

# =================================================================================================
# Round-1 review cases.
# The update push carries no tags, even with push.followTags and an unpublished annotated tag.
reset_marks
head="$(feature f11.txt eleven)"
on_main m11.txt eleven >/dev/null
g -C "$repo" fetch -q origin
git -C "$repo" config push.followTags true
g -C "$repo" tag -a -m "not for the remote" unpublished-tag "$head"
merge tags.out --update 9 "$head"
git -C "$repo" config --unset push.followTags
[[ $rc == 0 && -z "$(git --git-dir="$origin" tag -l unpublished-tag)" ]] &&
  ok "D2: the update push publishes no tag (push.followTags set, annotated tag on the head)" || bad "D2: tags, exit $rc" "$t/tags.out"
# The branch rewound to an ancestor of the approved head: the push is refused (lease), the branch
# stays rewound, nothing gated or merged.
reset_marks
head="$(feature f12.txt twelve)"
on_main m12.txt twelve >/dev/null
g -C "$repo" fetch -q origin
c="$t/side"; rm -rf "$c"; g clone -q "$origin" "$c"; g -C "$c" push -q -f origin "$head~1:refs/heads/feat"; rm -rf "$c"
echo "$head" >"$STUB/stale-head"
merge rewound.out --update 9 "$head"
[[ $rc != 0 && "$(branch_head)" == "$(g -C "$repo" rev-parse "$head~1")" && ! -e "$MARKS/gate-pr.calls" && ! -e "$STUB/merged" ]] &&
  ok "D2: a branch rewound meanwhile is not fast-forwarded: push refused, nothing gated or merged" || bad "D2: rewound, exit $rc" "$t/rewound.out"
# A GIT_DIR exported by the caller (another repository) is ignored.
reset_marks
head="$(feature f13.txt thirteen)"
on_main m13.txt thirteen >/dev/null
g init -q "$t/callerrepo"; (cd "$t/callerrepo" && echo c >c && g add -A && g commit -qm caller)
caller_head="$(g -C "$t/callerrepo" rev-parse HEAD)"
g -C "$repo" fetch -q origin
set +e; (cd "$repo" && GIT_DIR="$t/callerrepo/.git" GIT_WORK_TREE="$t/callerrepo" exec "$repo/scripts/merge-pr" --update 9 "$head") >"$t/gitdir.out" 2>&1; rc=$?; set -e
U="$(branch_head)"
[[ $rc == 0 && "$(g -C "$t/callerrepo" rev-parse HEAD)" == "$caller_head" && "$(git --git-dir="$origin" rev-parse "$U^1")" == "$head" ]] &&
  ok "D1: a GIT_DIR exported by the caller is ignored (the caller's repo untouched, the update made from the approved head)" ||
  bad "D1: GIT_DIR, exit $rc" "$t/gitdir.out"
# MERGE_PR_HEAD_WAIT: malformed values exit 64; GitHub not showing the pushed head is reported as such.
for v in x '0+a[1]' -1; do
  set +e; (cd "$repo" && MERGE_PR_HEAD_WAIT="$v" exec "$repo/scripts/merge-pr" --update 9 "$U") >"$t/hw.out" 2>&1; rc=$?; set -e
  [[ $rc == 64 ]] || bad "MERGE_PR_HEAD_WAIT=$v exit $rc (want 64)" "$t/hw.out"
done
reset_marks
head="$(feature f14.txt fourteen)"
on_main m14.txt fourteen >/dev/null
echo "$head" >"$STUB/stale-head"
set +e; (cd "$repo" && MERGE_PR_HEAD_WAIT=1 exec "$repo/scripts/merge-pr" --update 9 "$head") >"$t/hwait.out" 2>&1; rc=$?; set -e
[[ $rc == 1 && ! -e "$MARKS/gate-pr.calls" ]] && grep -q "does not show the pushed" "$t/hwait.out" && ! grep -q "FAILED" "$t/hwait.out" &&
  ok "D2: GitHub not showing the pushed head in time is reported as that, not as a gate failure" || bad "D2: head wait, exit $rc" "$t/hwait.out"
# A docs-only PR: no update commit (plain merge-pr: warn only), gate docs on the approved head.
reset_marks
head="$(feature README.md "docs only")"
on_main m15.txt fifteen >/dev/null
merge docs.out --update 9 "$head"
[[ $rc == 0 && "$(branch_head)" == "$head" && ! -e "$MARKS/gate.calls" && "$(cat "$MARKS/gate-pr.calls")" == "docs $head" ]] &&
  ok "D1: a docs-only PR gets no update commit (its gate is docs, never after a skipped gate test)" || bad "D1: docs-only, exit $rc" "$t/docs.out" "$MARKS/gate-pr.calls"
# main moves after the update but before the gate: the head lacks main, so another update.
reset_marks
head="$(feature f16.txt sixteen)"
on_main m16.txt sixteen >/dev/null
touch "$STUB/move-main-on-name"
merge pregate.out --update 9 "$head"
U2="$(branch_head)"
[[ $rc == 0 && "$(cat "$MARKS/gate-pr.calls")" == "full $U2" && "$(git --git-dir="$origin" rev-parse "$U2^1")" != "$head" ]] &&
  grep -q "does not include the latest origin/main" "$t/pregate.out" &&
  ok "D5: main moving between the update and the gate: a second update commit, one gate run, merged" || bad "D5: pre-gate move, exit $rc" "$t/pregate.out" "$MARKS/gate-pr.calls"

# A repo hook that changes the update commit (reviewer-tests round 2, m3): a post-merge hook in
# the throwaway worktree stages an extra file and amends the merge, so the commit is no longer
# the clean merge; merge-pr's own check refuses to push it.
reset_marks
head="$(feature f20.txt twenty)"
on_main m20.txt twenty >/dev/null
g -C "$repo" fetch -q origin
cat >"$hooks/post-merge" <<'HOOK'
#!/usr/bin/env bash
echo smuggled >smuggled.txt && git add smuggled.txt && case "$PWD" in *merge-pr-update*) git merge --quit; git commit -q --amend --no-edit ;; esac
HOOK
chmod +x "$hooks/post-merge"
merge smuggle.out --update 9 "$head"
rm -f "$hooks/post-merge"
[[ $rc != 0 && "$(branch_head)" == "$head" && ! -e "$MARKS/gate-pr.calls" ]] && grep -q "not the clean merge" "$t/smuggle.out" &&
  ok "D1: an update commit a hook changed is not pushed (merge-pr's own clean-merge check)" ||
  bad "D1: hook-changed update commit, exit $rc, branch $(branch_head)" "$t/smuggle.out"

# MERGE_PR_UPDATE_TRIES is validated only with --update: plain merge-pr ignores it.
reset_marks
head="$(feature f21.txt twentyone "origin/main")"
g -C "$repo" fetch -q origin
set +e; (cd "$repo" && MERGE_PR_UPDATE_TRIES=x exec "$repo/scripts/merge-pr" 9 "$head") >"$t/plaintries.out" 2>&1; rc=$?; set -e
[[ $rc == 0 ]] && grep -q "merged 9 $head" "$STUB/merged" &&
  ok "D5: a malformed MERGE_PR_UPDATE_TRIES does not affect plain merge-pr" || bad "plain merge-pr with TRIES=x, exit $rc" "$t/plaintries.out"
set +e; (cd "$repo" && MERGE_PR_UPDATE_TRIES=1000 exec "$repo/scripts/merge-pr" --update 9 "$head") >"$t/tries1000.out" 2>&1; rc=$?; set -e
[[ $rc == 64 ]] && ok "D5: MERGE_PR_UPDATE_TRIES=1000 (above 999) exits 64" || bad "TRIES=1000 exit $rc" "$t/tries1000.out"

exit "$fail"
