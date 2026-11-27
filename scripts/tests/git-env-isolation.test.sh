#!/usr/bin/env bash
# A14 (slice tooling/01): every script test that runs git clears git's repository environment
# first. Under a git hook (pre-push in a linked worktree) git exports GIT_DIR, and a test that then
# creates or changes a throwaway repo would act on the real repository. This runs each
# scripts/tests/*.test.sh and scripts/test-gate-linux with GIT_DIR/GIT_WORK_TREE pointing at a
# sentinel repo and checks that each test passes and leaves the sentinel untouched: HEAD, refs,
# index, status, worktree files, linked worktrees, and every file of its git dir except objects,
# reflogs and the index (config, hooks, FETCH_HEAD, ...). The same runs also set the caller's cargo
# target variables (CARGO_TARGET_DIR, CARGO_BUILD_TARGET_DIR, CARGO_BUILD_BUILD_DIR) to a sentinel
# dir, which must stay empty: no test writes a stamp or build into the caller's target. Likewise
# GATE_SCRIPT_FAILED_DIR, which gate-pr exports (tooling/03 r4): no test's inner gate keeps its
# failures in the caller's dir. The rest is hostile too: a variable of each family that
# scripts/lib/env-reset.sh clears (quality/06), which the controls also check directly.
# Two built-in leaky fake tests (a hook written, a worktree added) must be caught, so the snapshot
# is known to see those writes.
# Run: scripts/tests/git-env-isolation.test.sh   (a few minutes: it runs every other test in turn)
#   --controls       only the two control cases
#   --case <test>    only the check of <test>; prints the test's own output, then the verdict
#   --gate-jobs      list the cases as scripts/gate runs them (slice tooling/03, B6), each its own
#                    job in the gate's script-test pool (scripts/lib/script-pool.sh): the
#                    controls, then "<test><TAB>--case<TAB><test>" for each test checked here
# `gate-jobs: covers` (M5/09b B1): in the gate, a test's case here is its only run. The pool does
# not run a test checked here a second time without the hostile environment, so every script test
# still runs under it, at half the phase's former work. A test the gate's pool finds that is not
# listed here (.claude/hooks/*.test.sh) runs on its own as before. So that this one hostile run
# stands for a normal run too, each case first checks that the test's first command (after its
# `set -...` line and comments) is the env reset, `. "$(dirname "$0")/<..>/lib/env-reset.sh" &&
# gate_env_reset || exit 1`: it clears every variable the hostile environment sets (the controls
# below check that), so the test then runs in the environment a normal run gives it. A test
# without it fails its case. Each test runs by its path (so its execute bit and shebang count, as
# in a normal run) under scripts/lib/run-in-group, which judges leftover processes at the test's
# own exit, before this case's post-test snapshot (M5/09b fix round 1: R1, Codex 2).
# gate-jobs: split
# gate-jobs: covers
# gate-weight: 5
set -euo pipefail
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
reset_line='. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1'
# resets_first <file>: its first line that is not the shebang, a comment, blank or `set -...` is
# the env reset (from scripts/tests/ or scripts/).
resets_first() {
  local first
  first="$(grep -vE '^[[:space:]]*(#|$)|^set -[a-z]+( pipefail)?[[:space:]]*$' "$1" | head -n 1)"
  [[ "$first" == "$reset_line" || "$first" == '. "$(dirname "$0")/lib/env-reset.sh" && gate_env_reset || exit 1' ]]
}
# The tests this checks: every other scripts/tests/*.test.sh, and scripts/test-gate-linux.
cases() {
  local f
  for f in "$here"/*.test.sh "$(cd "$here/.." && pwd)/test-gate-linux"; do
    [[ "$f" -ef "$0" ]] || printf '%s\n' "$f"
  done
}
mode="${1:-all}"
case "$mode" in
  --gate-jobs)
    printf '%s\t--controls\n' "$here/$(basename "$0")"
    cases | while IFS= read -r f; do printf '%s\t--case\t%s\n' "$f" "$f"; done
    exit 0 ;;
  --controls | all) ;;
  --case) [[ -n "${2:-}" ]] || { echo "usage: $0 [--controls | --case <test> | --gate-jobs]" >&2; exit 64; } ;;
  *) echo "usage: $0 [--controls | --case <test> | --gate-jobs]" >&2; exit 64 ;;
esac
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
s="$t/sentinel" ct="$t/caller-target" cf="$t/caller-failed"

mk_sentinel() {
  rm -rf "$s" "$ct" "$cf" "$t/leak-wt"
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
chmod +x "$t/leak-hook.test.sh" "$t/leak-worktree.test.sh"

# What else an enclosing gate, gate-pr, merge-pr or hook may export (tooling/03 r4; tooling/04 A3:
# the whole set of #113 comment 7103998762 and more, each with a value that changes what a test
# sees when it does not clear it: a disk floor no machine meets, the gate-pr target and the
# caller's target, a ref prek would hand the pre-push hook).
hostile=(MERGE_PR_UPDATE_AUTH=/nonexistent/auth MERGE_PR_UPDATE_TRIES=0 MERGE_PR_HEAD_WAIT=0 GATE_SLOT_WAIT=1
  GATE_LINUX_ADOPT=1 GATE_LINUX_LOCK_WAIT=0 GATE_NO_STAMP=1 GATE_MIN_FREE_GB=99999 GATE_PR_TARGET_DIR="$ct"
  GATE_SCRIPT_JOBS=1 PRE_PUSH_LS_REMOTE_TIMEOUT=0
  PRE_COMMIT_TO_REF=1111111111111111111111111111111111111111 PRE_COMMIT_FROM_REF=0000000000000000000000000000000000000000
  PRE_COMMIT_REMOTE_BRANCH=refs/heads/q06-hostile PRE_COMMIT_LOCAL_BRANCH=refs/heads/q06-hostile
  PRE_COMMIT_REMOTE_NAME=q06-hostile CARGO_INCREMENTAL=1)

fail=0
# check <file>: 0 when the test passed and left the sentinels untouched; prints why otherwise.
check() {
  local f="$1" name before after rc
  name="$(basename "$f")"
  mk_sentinel
  before="$(snap)"
  set +e
  # By path, supervised: run-in-group execs the file itself (mode 644 or a bad shebang fails here
  # as in a normal run) and fails it for any process left in its group at its own exit. Its grace
  # (1 s) is shorter than the pool's (scripts/lib/script-pool.sh, 2 s), so on a cancelled gate
  # this supervisor sends KILL to a TERM-resistant test before the pool's supervisor kills it.
  GIT_DIR="$s/.git" GIT_WORK_TREE="$s" CARGO_TARGET_DIR="$ct" CARGO_BUILD_TARGET_DIR="$ct" \
    CARGO_BUILD_BUILD_DIR="$ct" GATE_SCRIPT_FAILED_DIR="$cf" env "${hostile[@]}" \
    perl "$here/../lib/run-in-group" "$$" 1 "$f" >"$t/$name.out" 2>&1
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
  elif [[ -e "$cf" ]]; then
    echo "$name wrote into the caller's GATE_SCRIPT_FAILED_DIR (gate-pr's kept failures): $(find "$cf" | head -3 | tr '\n' ' ')"
    return 1
  elif [[ $rc != 0 ]]; then
    echo "$name exited $rc with GIT_DIR/GIT_WORK_TREE, the cargo target variables and a hostile gate environment set"
    grep -E '^FAIL' "$t/$name.out" | sed 's/^/     /' || true
    return 1
  fi
}

if [[ "$mode" != --case ]]; then
  for f in "$t/leak-hook.test.sh" "$t/leak-worktree.test.sh"; do
    # Caught means the sentinel change was seen: a launch failure is a harness failure (Codex r2).
    if check "$f" >"$t/why" 2>&1; then
      echo "FAIL control: $(basename "$f") was not caught"; fail=1
    elif ! grep -q "^$(basename "$f") changed the sentinel repo" "$t/why"; then
      echo "FAIL control: $(basename "$f") failed without changing the sentinel: $(head -1 "$t/why")"; fail=1
    else
      echo "ok   control: $(basename "$f") is caught ($(head -1 "$t/why"))"
    fi
  done
fi
# The shared reset itself: each family, cargo and git variable goes; the job cap and the rest stay.
if [[ "$mode" != --case ]]; then
  left="$(env -i PATH="$PATH" GIT_DIR="$s/.git" GIT_WORK_TREE="$s" GATE_Q06=1 MERGE_PR_Q06=1 \
    PRE_COMMIT_Q06=1 PRE_PUSH_Q06=1 CARGO_INCREMENTAL=1 CARGO_TARGET_DIR=x CARGO_BUILD_TARGET_DIR=x \
    CARGO_BUILD_BUILD_DIR=x CARGO_BUILD_JOBS=3 NEXTEST_TEST_THREADS=3 RUST_TEST_THREADS=3 Q06_OTHER=1 \
    bash -c '. "$1" && gate_env_reset && env' x "$here/../lib/env-reset.sh" 2>&1 |
    grep -vE '^(PATH|PWD|SHLVL|_)=' | LC_ALL=C sort | tr '\n' ' ')"
  want="CARGO_BUILD_JOBS=3 NEXTEST_TEST_THREADS=3 Q06_OTHER=1 RUST_TEST_THREADS=3 "
  [[ "$left" == "$want" ]] && echo "ok   env-reset.sh clears git's, each gate family's and the cargo variables; keeps the rest" ||
    { echo "FAIL env-reset.sh left: $left(want: $want)"; fail=1; }
  # A test whose env-reset.sh loads but cannot reset stops at once (test-gate-linux: no set -e).
  # Skipped in a copy of this test without test-gate-linux (gate-script-pool's throwaway repo).
  nh="$t/nohelper"
  if mkdir -p "$nh" && cp -R "$here/../test-gate-linux" "$here/../gate-linux" "$here/../lib" "$nh/" 2>/dev/null; then
    : >"$nh/lib/env-reset.sh"; check "$nh/test-gate-linux" >"$t/why" 2>&1 || true
    grep -q "^test-gate-linux exited" "$t/why" && echo "ok   with an empty env-reset.sh a test stops, sentinel untouched" ||
      { echo "FAIL with an empty env-reset.sh: $(head -1 "$t/why")"; fail=1; }
  fi
fi
# Every variable of the hostile array is one gate_env_reset clears (reviewer-tests r1 m1), so a
# test that resets first sees what a normal run gives it.
if [[ "$mode" != --case ]]; then
  left="$( (export "${hostile[@]}"; . "$here/../lib/env-reset.sh" && gate_env_reset
    for v in "${hostile[@]}"; do n="${v%%=*}"; [[ -z "${!n+x}" ]] || printf '%s ' "$n"; done) 2>&1)"
  [[ -z "$left" ]] && echo "ok   the reset clears every variable of the hostile array" ||
    { echo "FAIL the hostile run sets variables the reset keeps: $left"; fail=1; }
fi
[[ "$mode" == --controls ]] && exit "$fail"
if [[ "$mode" == --case ]]; then list="$2"; else list="$(cases)"; fi
while IFS= read -r f; do
  rc=0
  if ! resets_first "$f"; then
    rc=1
    echo "$(basename "$f") does not reset the environment first: its first command after \`set -...\` must be: $reset_line" >"$t/why"
  else
    check "$f" >"$t/why" 2>&1 || rc=$?
  fi
  if [[ "$mode" == --case ]]; then
    # The gate's only run of this test (gate-jobs: covers): its job output holds the test's own.
    echo "--- output of $(basename "$f") (run with the hostile environment):"
    cat "$t/$(basename "$f").out" 2>/dev/null || true
    echo "--- end of output"
  fi
  if ((rc == 0)); then
    echo "ok   $(basename "$f") passes and leaves the GIT_DIR sentinel and the caller's target untouched"
  else
    echo "FAIL $(sed 's/^ *//' "$t/why" | head -1)"; sed -n '2,$p' "$t/why"; fail=1
  fi
done <<<"$list"
exit "$fail"
