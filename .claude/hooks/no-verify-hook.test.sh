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
# False refusal on quoted text is accepted: better than a bypass.
check 2 'git commit -m "mention --no-verify in text"'

# Allowed (exit 0).
check 0 'git commit -m x'
check 0 'git commit -am "fix: thing"'
check 0 'git commit --amend --no-edit'
check 0 'git push origin HEAD'
check 0 'git push -n origin HEAD'
check 0 'git log -n 5 && git commit -m x'
check 0 'git status'
check 0 'echo --no-verify'
check 0 'cargo test -- --nocapture'
check 0 'git commit -F /tmp/msg.txt'

if (( fail )); then echo "no-verify-hook tests FAILED"; exit 1; fi
echo "no-verify-hook tests passed"
