#!/usr/bin/env bash
# A14 (slice tooling/01): every script test that runs git clears git's repository environment
# first. Under a git hook (pre-push in a linked worktree) git exports GIT_DIR, and a test that then
# creates or changes a throwaway repo would act on the real repository. This runs each
# scripts/tests/*.test.sh and scripts/test-gate-linux with GIT_DIR/GIT_WORK_TREE pointing at a
# sentinel repo and checks that each test passes and leaves the sentinel untouched: HEAD, refs,
# index, status, worktree files, linked worktrees, and every file of its git dir except objects,
# reflogs and the index (config, hooks, FETCH_HEAD, ...). The same runs also set the caller's cargo
# target variables (CARGO_TARGET_DIR, CARGO_BUILD_TARGET_DIR, CARGO_BUILD_BUILD_DIR) to a sentinel
# dir, which must stay empty: no test writes a stamp or build into the caller's target.
# Two built-in leaky fake tests (a hook written, a worktree added) must be caught, so the snapshot
# is known to see those writes.
# Run: scripts/tests/git-env-isolation.test.sh   (takes a minute or two: it runs the other tests)
set -euo pipefail
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
s="$t/sentinel" ct="$t/caller-target"

mk_sentinel() {
  rm -rf "$s" "$ct" "$t/leak-wt"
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
    git -C "$s" worktree list --porcelain
    (cd "$s" && find . -path ./.git -prune -o -print | LC_ALL=C sort)
    (cd "$s/.git" && find . -type f ! -path './objects/*' ! -path './logs/*' ! -name index |
      LC_ALL=C sort | while IFS= read -r f; do printf '%s %s\n' "$(cksum <"$f")" "$f"; done)
  } 2>&1
}

# Leaky fakes (no env reset): the check must catch them.
cat >"$t/leak-hook.test.sh" <<'EOF'
#!/usr/bin/env bash
printf '#!/bin/sh\n' >"$(git rev-parse --git-path hooks)/pre-push"
EOF
cat >"$t/leak-worktree.test.sh" <<EOF
#!/usr/bin/env bash
git worktree add -q --detach "$t/leak-wt" HEAD
EOF

fail=0
# check <file>: 0 when the test passed and left the sentinels untouched; prints why otherwise.
check() {
  local f="$1" name before after rc
  name="$(basename "$f")"
  mk_sentinel
  before="$(snap)"
  set +e
  GIT_DIR="$s/.git" GIT_WORK_TREE="$s" CARGO_TARGET_DIR="$ct" CARGO_BUILD_TARGET_DIR="$ct" \
    CARGO_BUILD_BUILD_DIR="$ct" bash "$f" >"$t/$name.out" 2>&1
  rc=$?
  set -e
  after="$(snap)"
  if [[ "$after" != "$before" ]]; then
    echo "$name changed the sentinel repo named by GIT_DIR (exit $rc)"
    diff <(printf '%s\n' "$before") <(printf '%s\n' "$after") | sed 's/^/     /' || true
    return 1
  elif [[ -e "$ct" ]]; then
    echo "$name wrote into the caller's cargo target: $(find "$ct" | head -3 | tr '\n' ' ')"
    return 1
  elif [[ $rc != 0 ]]; then
    echo "$name exited $rc with GIT_DIR/GIT_WORK_TREE and the cargo target variables set"
    grep -E '^FAIL' "$t/$name.out" | sed 's/^/     /' || true
    return 1
  fi
}

for f in "$t/leak-hook.test.sh" "$t/leak-worktree.test.sh"; do
  if check "$f" >"$t/why" 2>&1; then
    echo "FAIL control: $(basename "$f") was not caught"; fail=1
  else
    echo "ok   control: $(basename "$f") is caught ($(head -1 "$t/why"))"
  fi
done
for f in "$here"/*.test.sh "$here/../test-gate-linux"; do
  [[ "$f" -ef "$0" ]] && continue
  if check "$f" >"$t/why" 2>&1; then
    echo "ok   $(basename "$f") passes and leaves the GIT_DIR sentinel and the caller's target untouched"
  else
    echo "FAIL $(sed 's/^ *//' "$t/why" | head -1)"; sed -n '2,$p' "$t/why"; fail=1
  fi
done
exit "$fail"
