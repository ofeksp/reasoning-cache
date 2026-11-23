#!/usr/bin/env bash
# gate-weight: 10
# Outcome test for the cleanup after `scripts/merge-pr --update` (slice tooling/03, D2 with
# tooling/02 B1; from reviewer-tests round 1, M1): the real merge-pr and clean-targets, a stub gh
# that reports the PR merged at its branch head, and a lead worktree at the approved head with an
# old target/. After --update that target is freed too, as after a plain merge-pr.
# Run: scripts/tests/merge-pr-update-cleanup.test.sh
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
cat >"$t/bin/gh" <<'EOS'
#!/usr/bin/env bash
n="$3"; b=feat
head() { git --git-dir="$ORIGIN" rev-parse "refs/heads/$b"; }
case "$1 $2" in
  "pr view")
    git --git-dir="$ORIGIN" update-ref "refs/pull/$n/head" "refs/heads/$b"
    if [[ "$*" == *state* ]]; then printf 'MERGED\t%s\t%s\tfalse\n' "$b" "$(head)"
    elif [[ "$*" == *headRefName* ]]; then printf '%s\tfalse\n' "$b"
    else head; fi ;;
  "pr merge") echo merged >>"$STUB/merged" ;;
  *) exit 0 ;;
esac
EOS
chmod +x "$t/bin/gh"; export PATH="$t/bin:$PATH"
repo="$t/repo"; g init -q "$repo"
git -C "$repo" config user.name "Repo Owner"; git -C "$repo" config user.email "owner@example.invalid"
mkdir -p "$repo/scripts"; cp "$scripts/merge-pr" "$scripts/pre-push-gate" "$scripts/clean-targets" "$repo/scripts/"
cp -R "$scripts/lib" "$repo/scripts/lib"
printf '#!/usr/bin/env bash\nexit 0\n' >"$repo/scripts/gate-pr"; printf '#!/usr/bin/env bash\nexit 0\n' >"$repo/scripts/gate"
chmod +x "$repo/scripts"/*; printf 'target/\n' >"$repo/.gitignore"
(cd "$repo" && g add -A && g commit -qm base)
g init -q --bare "$origin"; g -C "$repo" remote add origin "$origin"; g -C "$repo" push -q origin main
side() { local c="$t/side"; rm -rf "$c"; g clone -q "$origin" "$c"; g -C "$c" checkout -q ${3:+-b feat}; printf x >"$c/$1"; (cd "$c" && g add -A && g commit -qm "$1" && g push -q -f origin "HEAD:$2"); g -C "$c" rev-parse HEAD; rm -rf "$c"; }
# lead <sha>: a lead's linked worktree at <sha>, with an old target/ (as gate test leaves it).
lead() { rm -rf "$t/lead"; git -C "$repo" worktree prune; g -C "$repo" worktree add -q --detach "$t/lead" "$1"
  mkdir -p "$t/lead/target/debug"; head -c 100000 /dev/zero >"$t/lead/target/debug/big"; touch -t 202601010000 "$t/lead/target/debug/big" "$t/lead/target/debug" "$t/lead/target"; }

# Control: plain merge-pr of a head that contains main: the lead's target is freed.
head="$(side f1 feat 1)"; g -C "$repo" fetch -q origin; lead "$head"
set +e; (cd "$repo" && exec scripts/merge-pr 9 "$head") >"$t/plain.out" 2>&1; rc=$?; set -e
[[ $rc == 0 && ! -d "$t/lead/target" ]] && ok "control: plain merge-pr frees the lead worktree's target/" || bad "control: exit $rc, target left" "$t/plain.out"

# --update: main moved; the lead's worktree is at the approved head (what it pushed).
head="$(side f2 feat)"; side m2 main >/dev/null; g -C "$repo" fetch -q origin; lead "$head"
set +e; (cd "$repo" && exec scripts/merge-pr --update 9 "$head") >"$t/upd.out" 2>&1; rc=$?; set -e
[[ $rc == 0 ]] || bad "--update failed: exit $rc" "$t/upd.out"
[[ ! -d "$t/lead/target" ]] && ok "D2: after --update, the lead worktree's target/ (at the approved head) is freed too" ||
  bad "D2/tooling-02 B1: after merge-pr --update the lead worktree's target/ at the approved head $head is left behind" "$t/upd.out"

# clean-targets --also-head: a head the merged head does not contain keeps its worktree's target.
merged="$(git --git-dir="$origin" rev-parse refs/heads/feat)"
other="$(side f3 elsewhere)"; g -C "$repo" fetch -q origin; lead "$other"
set +e; (cd "$repo" && exec scripts/clean-targets --after-merge 9 "$merged" --also-head "$other") >"$t/also.out" 2>&1; set -e
[[ -d "$t/lead/target" ]] && grep -q "not contained" "$t/also.out" &&
  ok "clean-targets --also-head: a head not contained in the merged head is refused, its target kept" || bad "--also-head unrelated" "$t/also.out"
exit "$fail"
