#!/usr/bin/env bash
# Tests for scripts/review-copy's expected-SHA check against a fake gh (scripts/tests/stub-gh).
# Only the refusals are tested: they happen before any git call. Run: scripts/tests/review-copy.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
# A git hook (pre-push) exports GIT_DIR and friends; unset them so the throwaway repos below
# never act on the real repository (its config, index or remote).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../review-copy"
bin="$(mktemp -d)"; export STUB_DIR TMPDIR; STUB_DIR="$(mktemp -d)"; TMPDIR="$(mktemp -d)"
trap 'rm -rf "$bin" "$STUB_DIR" "$TMPDIR"' EXIT
cp "$here/stub-gh" "$bin/gh"
# A refusal must come before any git call (and so before any fetch): git is a recording fake.
printf '#!/usr/bin/env bash\necho "$*" >>"$STUB_DIR/git-calls"; exit 1\n' >"$bin/git"; chmod +x "$bin/git"
export PATH="$bin:$PATH"
A=$(printf 'a%.0s' {1..40}); B=$(printf 'b%.0s' {1..40})
jq -n --arg h "$A" '{state: "OPEN", headRefOid: $h}' >"$STUB_DIR/pr.json"
fail=0
check() { # name want-exit args...
  local name="$1" want="$2" got; shift 2
  set +e; "$script" "$@" >/dev/null 2>"$STUB_DIR/err"; got=$?; set -e
  if [[ "$got" == "$want" && ! -e "$TMPDIR/review-x-7" && ! -e "$STUB_DIR/git-calls" ]]; then echo "ok   $name"
  else echo "FAIL $name: exit $got (want $want)"; sed 's/^/     /' "$STUB_DIR/err"; fail=1; fi
}
check "head is not the expected sha -> refused, no copy" 1 7 x "$B"
grep -q "$B" "$STUB_DIR/err" && echo "ok   refusal names the expected sha" || { echo "FAIL refusal message"; fail=1; }
check "malformed expected sha -> usage" 64 7 x abc
exit "$fail"
