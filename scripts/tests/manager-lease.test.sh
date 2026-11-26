#!/usr/bin/env bash
# gate-weight: 3
# Tests for scripts/manager-lease. Fake sessions are background `sleep`s standing in for
# CLAUDE_PID. Run: scripts/tests/manager-lease.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../manager-lease"
export XDG_CACHE_HOME; XDG_CACHE_HOME="$(mktemp -d)"
pids=()
cleanup() {
  for p in ${pids[@]+"${pids[@]}"}; do kill "$p" 2>/dev/null || true; wait "$p" 2>/dev/null || true; done
  rm -rf "$XDG_CACHE_HOME"
}
trap cleanup EXIT
lease="$XDG_CACHE_HOME/reasoning-cache/manager-leases/main.lease"
unset CLAUDE_CODE_HOST_SESSION_ID
fail=0

session() { sleep 600 & pids+=("$!"); last_pid=$!; } # starts a fake session process
as() { # as <session-id> <pid> <args...>
  local s="$1" p="$2"; shift 2
  set +e; out="$(env CLAUDE_CODE_SESSION_ID="$s" CLAUDE_PID="$p" "$script" "$@" 2>&1)"; got=$?; set -e
}
expect() { # name want-exit [output-substring]
  if [[ "$got" == "$2" && ( -z "${3:-}" || "$out" == *"$3"* ) ]]; then echo "ok   $1"
  else echo "FAIL $1: exit $got (want $2), out: $out"; fail=1; fi
}

session; a=$last_pid
session; b=$last_pid

as A "$a" check;                    expect "check before acquire -> nobody holds" 5 "nobody holds"
export CLAUDE_CODE_HOST_SESSION_ID=local_appA
TZ=America/New_York LC_ALL=C as A "$a" acquire; expect "first acquire" 0 "acquired"
unset CLAUDE_CODE_HOST_SESSION_ID
grep -q "^app_session=local_appA$" "$lease" && echo "ok   lease records the app session id" ||
  { echo "FAIL app session id"; fail=1; }
as B "$b" check;                    expect "holder shown with its app session" 4 "session A (app session local_appA)"
grep -q "^session=A$" "$lease" && grep -q "^pid=$a$" "$lease" && echo "ok   lease records the holder" ||
  { echo "FAIL lease record"; cat "$lease"; fail=1; }
as A "$a" acquire;                  expect "same session re-acquires" 0 "already held"
as A "$a" check;                    expect "holder checks" 0 "held by this session"
as B "$b" acquire;                  expect "second live session refused" 3 "session A"
# Another locale and time zone must not make the live holder look stale.
TZ=Asia/Tokyo LC_ALL=fr_FR.UTF-8 LC_TIME=fr_FR.UTF-8 as B "$b" acquire
expect "other locale/TZ still sees the holder live" 3 "session A"
grep -q "^session=A$" "$lease" && echo "ok   refused acquire leaves the lease" || { echo "FAIL lease changed"; fail=1; }
as B "$b" check;                    expect "other session's check fails" 4 "held by another session"
as B "$b" release;                  expect "other session can't release" 3 "not released"
as B "$b" acquire --track quality;  expect "another track is independent" 0 "acquired"
as A "$a" status;                   expect "status lists main as mine" 0 "track main: held by this session"
[[ "$out" == *"track quality: held: session B"* ]] && echo "ok   status lists the other track" ||
  { echo "FAIL status: $out"; fail=1; }

as B "$b" acquire --take-over;      expect "take-over on say-so" 0 "taken over"
as A "$a" check;                    expect "old holder's check fails after take-over" 4 "session B"

session; a2=$last_pid
as A "$a2" acquire;                 expect "B still live: A refused" 3
kill "$b"; wait "$b" 2>/dev/null || true
as A "$a2" status;                  expect "dead holder shows stale" 0 "stale"
as A "$a2" check;                   expect "check on a stale lease -> nobody holds" 5 "nobody holds"
as A "$a2" acquire;                 expect "stale lease replaced" 0 "replacing a stale lease"
as A "$a2" check;                   expect "new holder checks" 0
# Same pid, different start time: a reused pid is not the old holder.
sed -i.bak "s/^started=.*/started=Thu Jan  1 00:00:00 1970/" "$lease"
as C "$a2" acquire;                 expect "reused pid counts as stale" 0 "replacing a stale lease"
# A resumed session (same id, new process) keeps its lease and records the new pid.
session; c2=$last_pid
as C "$c2" acquire;                 expect "resumed session refreshes" 0 "already held"
grep -q "^pid=$c2$" "$lease" && echo "ok   new pid recorded" || { echo "FAIL pid not refreshed"; fail=1; }
as C "$c2" release;                 expect "holder releases" 0 "released"
[[ ! -e "$lease" ]] && echo "ok   lease file removed" || { echo "FAIL lease left"; fail=1; }
as C "$c2" release;                 expect "release without lease" 0 "no lease"
rm -f "${lease%/*}/quality.lease"
as C "$c2" status;                  expect "status without leases" 0 "no manager leases"
: >"$lease"
as C "$c2" status;                  expect "empty lease file counts as none" 0 "no manager leases"
session; d=$last_pid
as D "$d" acquire >/dev/null; kill "$d"; wait "$d" 2>/dev/null || true
as C "$c2" release;                 expect "another session may release a stale lease" 0 "released"

as "" "$a2" acquire;                expect "no session id -> error" 1 "CLAUDE_CODE_SESSION_ID"
as A 999999999 acquire;             expect "dead CLAUDE_PID -> error" 1 "not a running process"
as A "$a2" acquire --track Bad;     expect "bad track -> usage" 64
as A "$a2" check --take-over;       expect "--take-over only with acquire" 64
as A "$a2" frobnicate;              expect "unknown command -> usage" 64

# Two sessions racing for a free lease: exactly one wins.
rm -f "$lease"
session; r1=$last_pid
session; r2=$last_pid
(env CLAUDE_CODE_SESSION_ID=R1 CLAUDE_PID="$r1" "$script" acquire >/dev/null 2>&1 && echo 0 >"$XDG_CACHE_HOME/r1" || echo $? >"$XDG_CACHE_HOME/r1") &
w1=$!
(env CLAUDE_CODE_SESSION_ID=R2 CLAUDE_PID="$r2" "$script" acquire >/dev/null 2>&1 && echo 0 >"$XDG_CACHE_HOME/r2" || echo $? >"$XDG_CACHE_HOME/r2") &
w2=$!
wait "$w1" "$w2"
codes="$(sort <(cat "$XDG_CACHE_HOME/r1") <(cat "$XDG_CACHE_HOME/r2") | tr '\n' ' ')"
[[ "$codes" == "0 3 " ]] && echo "ok   race: one acquires, one is refused" || { echo "FAIL race codes: $codes"; fail=1; }
exit "$fail"
