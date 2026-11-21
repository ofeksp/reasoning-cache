#!/usr/bin/env bash
# Tests for no-verify-hook.sh. Run: .claude/hooks/no-verify-hook.test.sh
set -euo pipefail

hook="$(cd "$(dirname "$0")" && pwd)/no-verify-hook.sh"
fail=0

check() { # expected-exit command
  local want="$1" cmd="$2" json got
  json="$(jq -n --arg c "$cmd" '{tool_name: "Bash", tool_input: {command: $c}}')"
  set +e
  printf '%s' "$json" | "$hook" 2>/dev/null
  got=$?
  set -e
  if [[ "$got" != "$want" ]]; then
    echo "FAIL (want exit $want, got $got): $cmd"
    fail=1
  else
    echo "ok   (exit $got): $cmd"
  fi
}

check_raw() { # expected-exit raw-stdin
  local want="$1" raw="$2" got
  set +e
  printf '%s' "$raw" | "$hook" 2>/dev/null
  got=$?
  set -e
  if [[ "$got" != "$want" ]]; then echo "FAIL (want exit $want, got $got): raw $raw"; fail=1
  else echo "ok   (exit $got): raw $raw"; fi
}

# Bypasses: refused (exit 2).
check 2 'git commit -m x --no-verify'
check 2 'git commit --no-verify -m x'
check 2 'git commit -n -m x'
check 2 'git commit -nm x'
check 2 'git commit -anm x'
check 2 'git push --no-verify'
check 2 'git push origin HEAD --no-verify'
check 2 'cd /tmp/wt && git commit -nm x'
check 2 'git add . && git commit -m ok --no-verify && git push'
check 2 'git -C /tmp/wt commit -n -m x'
check 2 'git -c core.hooksPath=/dev/null commit -m x'
check 2 'git -c core.hookspath=/dev/null push'
check 2 'SKIP=gate-test git push'
check 2 'PREK_SKIP=gate-test git push origin main'
check 2 'git commit -m "x" -n'
check 2 'git merge --no-verify origin/main'
check 2 'eval "git commit --no-verify -m x"'
check 2 $'git commit -m x \\\n  --no-verify'
check 2 'git -c alias.c="commit --no-verify" c -m x'
check 2 'git commit --no-verif -m x'
check 2 'git push --no-ver'
check 2 'git commit --no-veri"fy" -m x'
check 2 'git commit "-n" -m x'
check 2 'git commit -\n -m x'
check 2 '"git" commit --no-verify -m x'
check 2 'git -c alias.ci=commit ci -n -m x'
check 2 'git -c core.hooks"P"ath=/dev/null commit -m x'
check 2 'h=Path; git -c core.hooks$h=/dev/null commit -m x'
check 2 'export SKIP=gate-test; git push'
check 2 'GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.hooksPath GIT_CONFIG_VALUE_0=/x git push'
check 2 'git update-ref refs/heads/x $(git commit-tree HEAD^{tree} -p HEAD -m x)'
check 2 'rm .git/hooks/pre-push && git push'
check 2 'prek uninstall'
# Malformed JSON is inspected raw (fails closed).
check_raw 2 '{"tool_input": {"command": "git commit --no-verify" '
check_raw 0 '{"tool_input": {}}'
# False refusal on quoted text is accepted: better than a bypass.
check 2 'git commit -m "mention --no-verify in text"'

# Allowed (exit 0).
check 0 'git commit -m x'
check 0 'git commit -am "fix: thing"'
check 0 'git commit --amend --no-edit'
check 0 'git push origin HEAD'
check 0 'git push -n origin HEAD'
check 0 'git log -n 5 && git commit -m x'
check 0 'rg -n commit_id crates/ && git status'
check 0 'grep -n commit scripts/gate-pr; git diff'
check 0 'git log -n 3 --format=%H'
check 2 '/usr/bin/git commit -n -m x'
check 2 '(git commit -n -m x)'
check 2 'echo $(git commit -n -m x)'
check 2 'echo `git commit -n -m x`'
check 2 '$(which git) commit -n -m x'
check 2 '"$(command -v git)" commit -n -m x'
check 2 'GIT=git; $GIT commit -n -m x'
check 2 'g=git; $g commit -n -m x'
check 2 'git${IFS}commit -n -m x'
check 2 "git \$'commit' -n -m x"
check 2 'git $(echo commit) -n -m x'
check 2 'git.exe commit -n -m x'
check 2 '(git commit -m x -n)'
check 2 'git -C /tmp/wt -c user.name=x commit -anm x'
check 0 'git status'
check 0 'echo --no-verify'
check 0 'cargo test -- --nocapture'
check 0 'git commit -F /tmp/msg.txt'

if (( fail )); then echo "no-verify-hook tests FAILED"; exit 1; fi
echo "no-verify-hook tests passed"
