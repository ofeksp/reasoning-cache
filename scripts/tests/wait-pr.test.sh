#!/usr/bin/env bash
# gate-weight: 20
# Tests for scripts/wait-pr against a fake gh (scripts/tests/stub-gh). Run: scripts/tests/wait-pr.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../wait-pr"
bin="$(mktemp -d)"; export STUB_DIR; STUB_DIR="$(mktemp -d)"
trap 'rm -rf "$bin" "$STUB_DIR"' EXIT
cp "$here/stub-gh" "$bin/gh"
export PATH="$bin:$PATH"
A=$(printf 'a%.0s' {1..40}); B=$(printf 'b%.0s' {1..40})
fail=0

setup() { # state head comments-json
  rm -f "$STUB_DIR"/*
  jq -n --arg s "$1" --arg h "$2" '{state: $s, headRefOid: $h}' >"$STUB_DIR/pr.json"
  printf '%s' "$3" >"$STUB_DIR/comments.json"
}
check() { # name want-exit want-stdout args...
  local name="$1" want="$2" want_out="$3" out got; shift 3
  set +e; out="$("$script" "$@" --timeout 2 --interval 1 2>"$STUB_DIR/err")"; got=$?; set -e
  if [[ "$got" == "$want" && "$out" == "$want_out" ]]; then echo "ok   $name"
  else echo "FAIL $name: exit $got (want $want), stdout '$out' (want '$want_out')"; sed 's/^/     /' "$STUB_DIR/err"; fail=1; fi
}
c() { jq -n --args '[$ARGS.positional[] | {body: .}]' "$@"; }

setup OPEN "$B" '[]';                          check "head moved"            0 "$B" 7 --head-not "$A"
setup OPEN "$A" '[]';                          check "head not moved"        8 ""   7 --head-not "$A"
setup OPEN "$A" "$(c "ready $A r2")";          check "marker on head"        0 "$A" 7 --ready r2
setup OPEN "$A" "$(c "  ready $A r2  ")";      check "marker trimmed"        0 "$A" 7 --ready r2
setup OPEN "$A" "$(c "ready $A r1")";          check "other round's marker"  8 ""   7 --ready r2
setup OPEN "$A" "$(c "ready $B r2")";          check "marker for old head"   8 ""   7 --ready r2
grep -q "older head" "$STUB_DIR/err" && echo "ok   old-head marker warned" || { echo "FAIL no old-head warning"; fail=1; }
setup OPEN "$A" "$(c "ready $A r2")"; echo "$B" >"$STUB_DIR/move-head-on-comments"
                                               check "head moves during comments" 8 "" 7 --ready r2
setup OPEN "$A" '[]'; echo 4 >"$STUB_DIR/delay-repo"; start=$SECONDS
                                               check "slow repo lookup counts toward timeout" 8 "" 7 --head-not "$A"
((SECONDS - start < 6)) && echo "ok   deadline starts before the repo lookup" ||
  { echo "FAIL took $((SECONDS - start))s with --timeout 2 and a 4s lookup"; fail=1; }
setup OPEN "$A" "$(c "see:
ready $A r2")";                                check "marker inside comment" 8 ""   7 --ready r2
setup OPEN "$A" "$(c "ready $A r2x")";         check "token prefix only"     8 ""   7 --ready r2
setup OPEN "$A" "$(c "ready $A r2")";          check "both: head unchanged"  8 ""   7 --ready r2 --head-not "$A"
setup OPEN "$B" "$(c "ready $B r2")";          check "both hold"             0 "$B" 7 --ready r2 --head-not "$A"
setup MERGED "$A" '[]';                        check "merged"                3 ""   7 --head-not "$B"
setup OPEN "$A" '[]'; touch "$STUB_DIR/fail";  check "gh down"               4 ""   7 --head-not "$B"
setup OPEN "$A" '[]';                          check "no condition"          64 ""  7
# The shared token table (T1): the same file mark-ready.test.sh reads.
while IFS=$'\t' read -r verdict tok; do
  [[ "$verdict" == accept || "$verdict" == refuse ]] || continue
  [[ "$tok" == "(empty)" ]] && tok=""
  setup OPEN "$A" "$(c "ready $A $tok")"
  if [[ "$verdict" == accept ]]; then check "token '$tok' accepted" 0 "$A" 7 --ready "$tok"
  else
    check "token '$tok' refused" 64 "" 7 --ready "$tok"
    [[ ! -e "$STUB_DIR/calls" ]] && grep -qxF "wait-pr: token must match ^r[0-9]+[a-z]?\$ (r1, r2, r1a): '$tok'" "$STUB_DIR/err" &&
      echo "ok   token '$tok': no gh call, the refusal line names the pattern" ||
      { echo "FAIL token '$tok': gh called or pattern not named"; sed 's/^/     /' "$STUB_DIR/err"; fail=1; }
  fi
done <"$here/tokens.txt"
[[ "$(grep -c $'^refuse\t' "$here/tokens.txt")" -ge 8 ]] && echo "ok   token table read" || { echo "FAIL token table missing or short"; fail=1; }
exit "$fail"
