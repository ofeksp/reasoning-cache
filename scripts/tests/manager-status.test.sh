#!/usr/bin/env bash
# gate-weight: 3
# Tests for scripts/manager-status against a fake gh (scripts/tests/stub-gh), a fake handoff and a
# fake next-decision. Run: scripts/tests/manager-status.test.sh
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../manager-status"
bin="$(mktemp -d)"; export STUB_DIR XDG_CACHE_HOME MANAGER_STATUS_HANDOFF MANAGER_STATUS_NEXT_DECISION MANAGER_STATUS_PROPOSALS
STUB_DIR="$(mktemp -d)"; XDG_CACHE_HOME="$(mktemp -d)"
MANAGER_STATUS_HANDOFF="$STUB_DIR/manager.md"; MANAGER_STATUS_NEXT_DECISION="$bin/next-decision"
MANAGER_STATUS_PROPOSALS="$STUB_DIR/proposals"; mkdir -p "$MANAGER_STATUS_PROPOSALS"
prop() { printf '# Proposal: x\n\n**Status:** %s\n' "$2" >"$MANAGER_STATUS_PROPOSALS/$1"; }
prop 2026-11-23-new-idea.md proposed
prop 2026-11-22-old.md "accepted (PLAN row M5/02)"
prop 2026-11-21-ask.md "needs-user: spends API money"
prop 2026-11-20-gone.md "declined: duplicate"
prop 2026-11-19-broken.md "maybe"
prop TEMPLATE.md proposed
sleeper=""
cleanup() { [[ -z "$sleeper" ]] || { kill "$sleeper" 2>/dev/null; wait "$sleeper" 2>/dev/null; } || true
  rm -rf "$bin" "$STUB_DIR" "$XDG_CACHE_HOME"; }
trap cleanup EXIT
cp "$here/stub-gh" "$bin/gh"
printf '#!/usr/bin/env bash\necho "next free: D60"\n' >"$bin/next-decision"; chmod +x "$bin/next-decision"
export PATH="$bin:$PATH"
unset CLAUDE_CODE_SESSION_ID CLAUDE_PID
fail=0
run() { set +e; out="$("$script" "$@" 2>&1)"; got=$?; set -e; }
has() { if [[ "$out" == *"$2"* ]]; then echo "ok   $1"; else echo "FAIL $1: missing '$2' in:"; sed 's/^/     /' <<<"$out"; fail=1; fi; }
hasnt() { if [[ "$out" != *"$2"* ]]; then echo "ok   $1"; else echo "FAIL $1: unexpected '$2' in:"; sed 's/^/     /' <<<"$out"; fail=1; fi; }
A=$(printf 'a%.0s' {1..40})

jq -n --arg h "$A" '[{number: 7, headRefName: "q/01", headRefOid: $h, title: "slice one"},
                     {number: 9, headRefName: "docs/x", headRefOid: $h, title: "someone else"},
                     {number: 5, headRefName: "quality/03", headRefOid: $h, title: "branch lead"}]' >"$STUB_DIR/prs.json"
cat >"$MANAGER_STATUS_HANDOFF" <<'EOF'
# Manager handoff
- Template: label=pr:<n> must not count.
- **Active lead assignments** for `scripts/watch-leads` (label=pr:<n>|branch:<b>@<start epoch>):
  - `q01=pr:7@1700000000`
  - `q02=pr:8@1700000000` and `q03=branch:quality/03@1700000001`

- outside=pr:99 after the blank line is not an assignment
EOF
run
[[ "$got" == 0 ]] && echo "ok   exit 0" || { echo "FAIL exit $got"; fail=1; }
has "lists open PRs" "#7 aaaaaaaaaa q/01: slice one"
has "assigned open PR is fine" "   q01=pr:7@1700000000"
has "assignment whose PR closed is flagged" "check: q02=pr:8@1700000000 <- PR not open"
has "branch assignment listed" "   q03=branch:quality/03@1700000001"
has "unassigned open PR flagged" "check: open PR #9 has no lead assignment"
hasnt "assigned PR not flagged" "open PR #7 has no lead"
hasnt "PR on an assigned branch not flagged" "open PR #5 has no lead"
hasnt "paragraph ends at the blank line" "outside=pr:99"
hasnt "template text ignored" "label=pr:<n>"
has "watch-leads args" "watch-leads args: q01=pr:7@1700000000 q02=pr:8@1700000000 q03=branch:quality/03@1700000001"
has "next decision" "next free: D60"
has "proposed one awaits triage" "check: proposal 2026-11-23-new-idea.md awaits triage"
has "needs-user shown" "2026-11-21-ask.md: needs-user: spends API money"
hasnt "accepted one hidden" "2026-11-22-old.md"
hasnt "declined one hidden" "2026-11-20-gone.md"
has "bad status flagged" "check: proposal 2026-11-19-broken.md has no valid"
hasnt "template ignored" "TEMPLATE.md"
has "no leases" "no manager leases"
has "slots free" "all free"
hasnt "no session check outside a session" "this session"

# A live gate slot holder is shown; a dead one isn't.
mkdir -p "$XDG_CACHE_HOME/reasoning-cache/gate-slots"
sleep 600 & sleeper=$!
echo "pid=$sleeper level=test worktree=/w1" >"$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1"
echo "pid=999999999 level=full worktree=/w2" >"$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-2"
# Inside a session that holds no lease: flagged.
export CLAUDE_CODE_SESSION_ID=S1 CLAUDE_PID="$sleeper"
run
has "live slot holder shown" "slot-1: busy: pid=$sleeper"
hasnt "dead slot holder hidden" "slot-2"
has "session without lease flagged" "check: track main: nobody holds the lease"
"$here/../manager-lease" acquire >/dev/null
run
has "session holding the lease" "this session holds track main"
has "lease listed" "track main: held by this session"
run --track quality
has "--track is checked" "check: track quality: nobody holds the lease"

printf '#!/usr/bin/env bash\necho "boom" >&2; exit 2\n' >"$bin/next-decision"
echo "no assignments here" >"$MANAGER_STATUS_HANDOFF"
rm -f "$MANAGER_STATUS_PROPOSALS"/*
echo '[]' >"$STUB_DIR/prs.json"
run
has "next-decision failure flagged" "check: next-decision failed: boom"
has "no open PRs" "   none"
has "no assignments" "none recorded"
has "no open proposals" "none open"
touch "$STUB_DIR/fail"
run
[[ "$got" == 1 ]] && echo "ok   gh failure -> exit 1" || { echo "FAIL gh failure exit $got"; fail=1; }
rm -f "$STUB_DIR/fail"
run --track Nope
[[ "$got" == 64 ]] && echo "ok   bad track -> usage" || { echo "FAIL bad track exit $got"; fail=1; }
exit "$fail"
