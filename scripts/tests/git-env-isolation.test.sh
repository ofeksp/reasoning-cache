#!/usr/bin/env bash
# A14 (slice tooling/01): every script test that runs git clears git's repository environment
# first. Under a git hook (pre-push in a linked worktree) git exports GIT_DIR, and a test that then
# creates or changes a throwaway repo would act on the real repository. This runs each
# scripts/tests/*.test.sh and scripts/test-gate-linux with GIT_DIR/GIT_WORK_TREE pointing at a
# sentinel repo and checks that each test passes and leaves the sentinel's HEAD, refs, index,
# config and worktree untouched.
# Run: scripts/tests/git-env-isolation.test.sh   (takes a few minutes: it runs the other tests)
set -euo pipefail
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
s="$t/sentinel"

mk_sentinel() {
  rm -rf "$s"
  git init -q "$s"
  echo keep >"$s/file"
  git -C "$s" add -A
  git -C "$s" -c user.name=t -c user.email=t@t.invalid commit -qm sentinel
}
snap() {
  {
    git -C "$s" rev-parse HEAD
    git -C "$s" symbolic-ref -q HEAD || true
    git -C "$s" for-each-ref
    git -C "$s" status --porcelain --untracked-files=all --ignored
    git -C "$s" ls-files -s
    cat "$s/.git/config"
    (cd "$s" && find . -path ./.git -prune -o -print | LC_ALL=C sort)
  } 2>&1
}

fail=0
for f in "$here"/*.test.sh "$here/../test-gate-linux"; do
  [[ "$f" -ef "$0" ]] && continue
  name="$(basename "$f")"
  mk_sentinel
  before="$(snap)"
  set +e; GIT_DIR="$s/.git" GIT_WORK_TREE="$s" bash "$f" >"$t/$name.out" 2>&1; rc=$?; set -e
  after="$(snap)"
  if [[ "$after" != "$before" ]]; then
    echo "FAIL $name changed the sentinel repo named by GIT_DIR (exit $rc)"
    diff <(printf '%s\n' "$before") <(printf '%s\n' "$after") | sed 's/^/     /' || true
    fail=1
  elif [[ $rc != 0 ]]; then
    echo "FAIL $name exited $rc with GIT_DIR/GIT_WORK_TREE set"; grep -E '^FAIL' "$t/$name.out" | sed 's/^/     /' || true
    fail=1
  else
    echo "ok   $name passes and leaves a GIT_DIR sentinel untouched"
  fi
done
exit "$fail"
