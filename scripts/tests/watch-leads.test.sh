#!/usr/bin/env bash
# gate-weight: 10
# Tests for scripts/watch-leads against a fake gh (scripts/tests/stub-gh). Run: scripts/tests/watch-leads.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../watch-leads"
bin="$(mktemp -d)"; export STUB_DIR XDG_CACHE_HOME; STUB_DIR="$(mktemp -d)"; XDG_CACHE_HOME="$(mktemp -d)"
trap 'rm -rf "$bin" "$STUB_DIR" "$XDG_CACHE_HOME"' EXIT
cp "$here/stub-gh" "$bin/gh"
export PATH="$bin:$PATH"
A=$(printf 'a%.0s' {1..40}); B=$(printf 'b%.0s' {1..40})
state="$XDG_CACHE_HOME/reasoning-cache/watch-leads.state"
fail=0
pr() { jq -n --arg s "$1" --arg h "$2" --argjson c "$3" '{state: $s, headRefOid: $h, comments: [range($c)], reviews: []}' >"$STUB_DIR/pr-$4.json"; }
run() { set +e; out="$("$script" --idle 60 --interval 1 "$@" 2>"$STUB_DIR/err")"; got=$?; set -e; }
expect() { # name want-exit [stdout-substring]
  if [[ "$got" == "$2" && ( -z "${3:-}" || "$out" == *"$3"* ) ]]; then echo "ok   $1"
  else echo "FAIL $1: exit $got (want $2), out: $out"; sed 's/^/     /' "$STUB_DIR/err"; fail=1; fi
}
now=$(date +%s)

pr OPEN "$A" 0 7
run lead7=pr:7@$((now - 120));          expect "silent since start -> overdue" 10 "lead7 (pr:7)"
grep -q "^lead7 pr:7 $A 0 " "$state" && echo "ok   observation saved" || { echo "FAIL state not saved"; fail=1; }
run lead7=pr:7@$now;                    expect "restart keeps saved observation" 10 "lead7"

pr OPEN "$B" 0 7
( sleep 1.5; pr MERGED "$B" 0 7 ) &
run lead7=pr:7@$((now - 120));          expect "new push is activity, then finished" 0 "finished"
wait
grep -q "^lead7 " "$state" && { echo "FAIL finished lead kept in state"; fail=1; } || echo "ok   finished lead dropped"

pr OPEN "$A" 0 8; pr OPEN "$A" 0 9
run a=pr:8@$((now - 120)) b=pr:9@$((now - 120))
expect "all overdue reported at once" 10 "a (pr:8)"; [[ "$out" == *"b (pr:9)"* ]] && echo "ok   second lead in same report" || { echo "FAIL second lead missing"; fail=1; }

pr OPEN "$A" 3 10
run --reset c=pr:10@$((now - 120))
pr OPEN "$A" 4 10
( sleep 1.5; cp "$state" "$STUB_DIR/snapshot"; pr MERGED "$A" 4 10 ) &
run c=pr:10@$((now - 120));             expect "new comment resets the clock" 0 "finished"
wait
grep -q "^c pr:10 $A 4 " "$STUB_DIR/snapshot" && echo "ok   comment count updated" || { echo "FAIL comment count"; fail=1; }

run d=branch:m4/x@$((now - 120));       expect "missing branch counts as silence" 10 "d (branch:m4/x)"

pr OPEN "$A" 0 13
run g=pr:13@$((now - 120));             expect "overdue before ack" 10 "g (pr:13)"
( sleep 1.5; pr MERGED "$A" 0 13 ) &
run --ack g g=pr:13;                    expect "acked lead: watcher keeps running" 0 "finished"
wait
pr OPEN "$A" 0 14; pr OPEN "$A" 0 15
run h=pr:14@$((now - 120));             expect "overdue before ack (2)" 10 "h (pr:14)"
run --ack h h=pr:14 i=pr:15@$((now - 120)); expect "another lead still alerts after an ack" 10 "i (pr:15)"
[[ "$out" != *"h (pr:14)"* ]] && echo "ok   acked lead not re-reported" || { echo "FAIL acked lead re-reported"; fail=1; }
run --ack nobody h=pr:14;               expect "ack of an unknown label -> usage" 64

pr OPEN "$A" 0 11; touch "$STUB_DIR/fail"
run e=pr:11@$now;                       expect "gh down at start -> monitoring failure" 11
rm -f "$STUB_DIR/fail"; touch "$STUB_DIR/fail-pr"
run e=pr:11@$((now - 120));             expect "3 failed checks -> monitoring failure, not overdue" 11
[[ "$out" != *overdue* ]] && echo "ok   no overdue claimed while blind" || { echo "FAIL overdue while blind"; fail=1; }
rm -f "$STUB_DIR/fail-pr"
run "bad spec";                         expect "usage" 64
exit "$fail"
