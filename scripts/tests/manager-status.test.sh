#!/usr/bin/env bash
# gate-weight: 3
# Tests for scripts/manager-status against a fake gh (scripts/tests/stub-gh), a fake handoff and a
# fake next-decision; live subagent context (M5/09b B5) against fake transcripts in a throwaway
# repository. Run: scripts/tests/manager-status.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../manager-status"
bin="$(mktemp -d)"; export STUB_DIR XDG_CACHE_HOME MANAGER_STATUS_HANDOFF MANAGER_STATUS_NEXT_DECISION MANAGER_STATUS_PROPOSALS
STUB_DIR="$(mktemp -d)"; XDG_CACHE_HOME="$(mktemp -d)"
# No real Claude Code transcripts: an empty config dir until the B5 cases fill one.
export CLAUDE_CONFIG_DIR="$STUB_DIR/no-claude"
unset MANAGER_STATUS_SUBAGENT_MIN MANAGER_STATUS_SUBAGENT_MAX
repo=""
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
  rm -rf "$bin" "$STUB_DIR" "$XDG_CACHE_HOME" ${repo:+"$repo"}; }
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

# --- M5/09b B5: live subagent context ------------------------------------------------------------
# A throwaway repository with a linked worktree; fake transcripts under a fake CLAUDE_CONFIG_DIR,
# in the project dirs Claude Code names after each checkout path (non-alphanumerics -> '-').
g() { git -c user.name=t -c user.email=t@t.invalid -c init.defaultBranch=main "$@"; }
repo="$(cd "$(mktemp -d)" && pwd -P)"
g init -q "$repo/main"; g -C "$repo/main" commit -q --allow-empty -m base
g -C "$repo/main" worktree add -q -b side "$repo/wt"
g -C "$repo/main" worktree add -q -b uni "$repo/café"
# Fix round 1: a checkout named like another path's project dir (Codex r1 #3: `arc.dev` and
# `arc-dev` share one), a checkout path with a newline (Codex r1 #7), one above U+FFFF (m8).
g -C "$repo/main" worktree add -q -b dotted "$repo/arc.dev"
nlwt="$repo/new
line"
g -C "$repo/main" worktree add -q -b nl "$nlwt"
g -C "$repo/main" worktree add -q -b astral "$repo/e😀"
# One '-' per character (UTF-16 code unit: two for one above U+FFFF), as Claude Code names
# project dirs.
enc() { printf '%s' "$1" | python3 -c 'import re, sys
print(re.sub(r"[^A-Za-z0-9]", lambda m: "-" * (2 if ord(m.group()) > 0xFFFF else 1), sys.stdin.read()), end="")'; }
export CLAUDE_CONFIG_DIR="$repo/claude"
P="$CLAUDE_CONFIG_DIR/projects"
# usage_line <tokens>: an assistant record with a usage of <tokens> (input + cache read + creation).
usage_line() { printf '{"type":"assistant","message":{"id":"m%s","usage":{"input_tokens":%s,"cache_read_input_tokens":%s,"cache_creation_input_tokens":0},"content":"SECRET-TRANSCRIPT-TEXT"}}\n' "$1" "$(($1 / 2))" "$(($1 - $1 / 2))"; }
# transcript <checkout> <session> <id> [type] [worktree]: an empty transcript in <checkout>'s
# project dir, and its meta: the type when given, worktreePath <worktree> (default <checkout>;
# "-": no meta file).
transcript() {
  local d="$P/$(enc "$1")/$2/subagents" w="${5:-$1}"; mkdir -p "$d"; : >"$d/agent-$3.jsonl"
  [[ "$w" == - ]] || jq -cn --arg t "${4:-}" --arg w "$w" 'if $t == "" then {} else {agentType: $t} end + {worktreePath: $w}' >"$d/agent-$3.meta.json"
  printf '%s\n' "$d/agent-$3.jsonl"
}
# cwd_line <path>: a first record naming its cwd, as Claude Code writes one.
cwd_line() { jq -cn --arg c "$1" '{type: "user", cwd: $c, message: {content: "SECRET-TRANSCRIPT-TEXT"}}'; }
filler() { perl -e 'my $l = "{\"type\":\"user\",\"message\":{\"content\":\"" . ("x" x 1000) . "\"}}\n"; print $l x $ARGV[0]' "$1"; }
old() { touch -t "$(date -v-2H '+%Y%m%d%H%M.%S' 2>/dev/null || date -d '-2 hours' '+%Y%m%d%H%M.%S')" "$1"; }
ago() { touch -t "$(date -v-"$2"M '+%Y%m%d%H%M.%S' 2>/dev/null || date -d "-$2 minutes" '+%Y%m%d%H%M.%S')" "$1"; }
runin() { set +e; out="$(cd "$1" && shift && "$script" "$@" 2>&1)"; got=$?; set -e; }

# None: no projects directory at all, then one without transcripts.
runin "$repo/main"
sub() { awk '/^-- subagents/ { f = 1; next } /^-- / { f = 0 } f' <<<"$out"; }
[[ "$(sub)" == "   none" ]] && echo "ok   B5: no projects dir: 'none'" || { echo "FAIL B5: no projects dir:"; sub; fail=1; }
mkdir -p "$P/$(enc "$repo/main")"
runin "$repo/main"
[[ "$(sub)" == "   none" ]] && echo "ok   B5: no transcripts: 'none'" || { echo "FAIL B5: no transcripts:"; sub; fail=1; }

# Active (main checkout's project and the worktree's), stale, another repository's, unreadable,
# malformed, usage only before the byte bound, big with its last usage inside it.
a1="$(transcript "$repo/main" S1 aaa111 implementer)"; { usage_line 120000; usage_line 310000; usage_line 250000; } >"$a1"
a2="$(transcript "$repo/wt" S2 bbb222 reviewer-tests)"; usage_line 50000 >"$a2"
st="$(transcript "$repo/main" S1 ccc333 lead)"; usage_line 99000 >"$st"; old "$st"
ot="$(transcript "$repo/other" S3 ddd444 lead)"; usage_line 77000 >"$ot"
ur="$(transcript "$repo/main" S1 eee555 lead)"; usage_line 66000 >"$ur"; chmod 000 "$ur"
mf="$(transcript "$repo/main" S1 fff666)"; printf '{"type":"assistant","message":{"usage":\nnot json at all\n' >"$mf"
early="$(transcript "$repo/main" S1 ggg777 lead)"; { usage_line 88000; filler 2200; } >"$early"
big="$(transcript "$repo/main" S1 hhh888 lead)"; { usage_line 400000; filler 2200; usage_line 260000; } >"$big"
for f in "$a1" "$a2" "$st" "$ot" "$ur" "$mf" "$early" "$big"; do [[ "$f" == "$st" ]] || ago "$f" 5; done; old "$st"
# Codex r1 (09b): a non-ASCII checkout name, a FIFO named like a transcript, an oversized meta.
uc="$(transcript "$repo/café" S4 iii999 lead)"; usage_line 42000 >"$uc"
fifo="$P/$(enc "$repo/main")/S1/subagents/agent-jjj000.jsonl"; mkfifo "$fifo"
om="$(transcript "$repo/main" S1 kkk111)"; { cwd_line "$repo/main"; usage_line 43000; } >"$om"
perl -e 'print "{\"agentType\":\"lead\",\"pad\":\"" . ("x" x 70000) . "\"}"' >"${om%.jsonl}.meta.json"
for f in "$uc" "$om"; do ago "$f" 5; done
# Fix round 1. Codex r1 #6: a valid usage record, then a complete malformed one (skipped); a
# record still being written after a valid one (that one counts).
mv="$(transcript "$repo/main" S1 mmm333 lead)"; { usage_line 70000; printf '{"type":"assistant","message":{"id":"x","usage":\n'; } >"$mv"
pt="$(transcript "$repo/main" S1 mmm444 lead)"; { usage_line 71000; printf '{"type":"assistant","message":{"usage":'; } >"$pt"
# Codex r1 #3: transcripts in the project dir of checkout arc.dev, which arc-dev shares: one whose
# meta names arc-dev, one with no meta whose first cwd is arc-dev, one with neither (cannot
# tell), and one with no meta whose first cwd is inside arc.dev (this repository's).
fx1="$(transcript "$repo/arc.dev" S5 nnn444 lead "$repo/arc-dev")"; usage_line 72000 >"$fx1"
fx2="$(transcript "$repo/arc.dev" S5 ooo555 "" -)"; { cwd_line "$repo/arc-dev"; usage_line 73000; } >"$fx2"
fx3="$(transcript "$repo/arc.dev" S5 qqq777 "" -)"; usage_line 73500 >"$fx3"
own="$(transcript "$repo/arc.dev" S5 ppp666 "" -)"; { cwd_line "$repo/arc.dev/sub"; usage_line 74000; } >"$own"
# Codex r1 #7: a checkout path with a newline; reviewer-tests m8: one above U+FFFF.
nlt="$(transcript "$nlwt" S6 rrr888 lead)"; usage_line 75000 >"$nlt"
ast="$(transcript "$repo/e😀" S7 sss999 lead)"; usage_line 76000 >"$ast"
# reviewer-rust r1 m2: a FIFO meta file never blocks (its transcript names its cwd itself).
fm="$(transcript "$repo/main" S1 ttt000 lead)"; { cwd_line "$repo/main"; usage_line 77700; } >"$fm"
rm "${fm%.jsonl}.meta.json"; mkfifo "${fm%.jsonl}.meta.json"
for f in "$mv" "$pt" "$fx1" "$fx2" "$fx3" "$own" "$nlt" "$ast" "$fm"; do ago "$f" 5; done
# Codex r2 (10 minutes old, so with MAX=20 later the one left out is one of these). #3: no meta,
# a 300 KiB first record naming its cwd, the whole file within 2 MiB. #6: a meta with only
# inheritedWorktreePath, no cwd in the transcript. #4: a meta worktree spelled in another case
# (on a case-insensitive volume; elsewhere the same spelling, so the count stays the same).
hc="$(transcript "$repo/main" S1 uuu111 "" -)"
{ jq -cn --arg c "$repo/main" '{type: "user", cwd: $c, message: {content: ("x" * 300000)}}'; usage_line 78000; } >"$hc"
inh="$(transcript "$repo/main" S1 www333 "" -)"; usage_line 79000 >"$inh"
jq -cn --arg w "$repo/wt" '{agentType: "reviewer-tests", inheritedWorktreePath: $w}' >"${inh%.jsonl}.meta.json"
if [[ -d "$repo/MAIN" ]]; then ci_wt="$repo/MAIN"; else ci_wt="$repo/main"; fi
ci="$(transcript "$repo/main" S1 vvv222 lead "$ci_wt")"; usage_line 79500 >"$ci"
for f in "$hc" "$inh" "$ci"; do ago "$f" 10; done
# Codex r1 #5 / reviewer-tests m7: files named like transcripts whose id is malformed, newest of all.
for n in '!' 'a;b' 'x y'; do usage_line 1 >"$P/$(enc "$repo/main")/S1/subagents/agent-$n.jsonl"; done
ago "$a1" 1
# Under a 20 s alarm: a FIFO opened the blocking way would hang here (then this fails, exit 142).
set +e; out="$(cd "$repo/wt" && perl -e 'alarm shift; exec @ARGV' 20 "$script" 2>&1)"; got=$?; set -e
rm -f "${fm%.jsonl}.meta.json"
has "B5: a FIFO meta file is not read and never blocks (type ?)" "agent=ttt000 type=? current=77700"
hasnt "B5: a complete malformed record after a valid one: the transcript is skipped" "mmm333"
has "B5: a record still being written after a valid one: the valid one counts" "agent=mmm444 type=lead current=71000"
hasnt "B5: a colliding project dir: a transcript whose meta names the other checkout is not listed" "nnn444"
hasnt "B5: a colliding project dir: a transcript whose first cwd is the other checkout is not listed" "ooo555"
hasnt "B5: a transcript that names no checkout at all is not listed" "qqq777"
has "B5: a transcript with no meta, first cwd inside a checkout, is listed" "agent=ppp666 type=? current=74000"
has "B5: a checkout path with a newline (NUL-delimited worktree list)" "agent=rrr888 type=lead current=75000"
has "B5: a checkout path above U+FFFF (two '-' for that character)" "agent=sss999 type=lead current=76000"
hasnt "B5: a malformed id is never listed (!)" "agent=!"
hasnt "B5: a malformed id is never listed (;)" "a;b"
has "B5: a transcript read whole with a 300 KiB first record: cwd found in those bytes" "agent=uuu111 type=? current=78000 peak=78000"
has "B5: a meta with only inheritedWorktreePath names its checkout" "agent=www333 type=reviewer-tests current=79000"
has "B5: a meta worktree spelled in another case on a case-insensitive volume ($ci_wt)" "agent=vvv222 type=lead current=79500"
has "B5: age in whole minutes" "agent=aaa111 type=implementer current=250000 peak=310000 age=1m"
has "B5: age of a 5-minute-old transcript" "agent=bbb222 type=reviewer-tests current=50000 peak=50000 age=5m"
has "B5: a non-ASCII checkout's transcript (one '-' per character)" "agent=iii999 type=lead current=42000"
hasnt "B5: a FIFO named like a transcript is skipped, never blocks" "jjj000"
has "B5: an oversized meta file is not read (type ?)" "agent=kkk111 type=? current=43000"
[[ "$got" == 0 ]] && echo "ok   B5: exit 0 with unreadable and malformed transcripts" || { echo "FAIL B5: exit $got"; fail=1; }
has "B5: an active transcript of the main checkout: id, type, current, peak" "agent=aaa111 type=implementer current=250000 peak=310000"
has "B5: an active transcript of a linked worktree" "agent=bbb222 type=reviewer-tests current=50000 peak=50000"
hasnt "B5: a stale transcript (2 h) is not listed" "ccc333"
hasnt "B5: another repository's transcript is not listed" "ddd444"
if cat "$ur" >/dev/null 2>&1; then echo "ok   B5: unreadable case skipped (mode 000 is readable here, e.g. as root)"
else hasnt "B5: an unreadable transcript is skipped" "eee555"; fi
hasnt "B5: a malformed transcript is skipped" "fff666"
hasnt "B5: a usage record only before the last 2 MiB is not read (bounded tail read)" "ggg777"
has "B5: a transcript over 2 MiB: current from its tail, no peak (not read within the bound)" "agent=hhh888 type=lead current=260000 age="
hasnt "B5: no peak for a transcript not read whole" "agent=hhh888 type=lead current=260000 peak"
hasnt "B5: never transcript text" "SECRET-TRANSCRIPT-TEXT"
[[ "$(sub | head -n 1)" == *"agent=aaa111 "* ]] && echo "ok   B5: newest first" || { echo "FAIL B5: order:"; sub; fail=1; }

# The window and the count are bounds: MANAGER_STATUS_SUBAGENT_MIN=3 drops the 5-minute-old ones,
# MANAGER_STATUS_SUBAGENT_MAX=1 reads only the newest and says how many more there are.
MANAGER_STATUS_SUBAGENT_MIN=3 runin "$repo/main"
has "B5: window 3 min keeps the 1-minute-old one" "agent=aaa111"
hasnt "B5: window 3 min drops a 5-minute-old one" "agent=bbb222"
: >"$repo/trace"
ARC_CTX_RECENT_TRACE="$repo/trace" MANAGER_STATUS_SUBAGENT_MAX=1 runin "$repo/main"
[[ "$(sub | grep -c 'agent=')" == 1 ]] && has "B5: at most MAX transcripts read, newest first" "agent=aaa111" &&
  has "B5: the rest are counted, not read" "more active transcript(s) not read" || { echo "FAIL B5: max 1:"; sub; fail=1; }
# (The newer files with a malformed id take no slot: Codex r1 #5.)
[[ "$(cat "$repo/trace")" == "agent-aaa111.jsonl" ]] && echo "ok   B5: with MAX=1 only the newest transcript is opened" ||
  { echo "FAIL B5: transcripts read with MAX=1: $(tr '\n' ' ' <"$repo/trace")"; fail=1; }
# A bad bound value falls back to the default.
MANAGER_STATUS_SUBAGENT_MAX=x runin "$repo/main"
has "B5: a malformed bound falls back to its default" "agent=bbb222"
chmod 600 "$ur"
# The help states the window, the count bound and the byte bound.
runin "$repo/main" --help
has "B5: help: window" "default 30" ; has "B5: help: count bound" "default 20"; has "B5: help: byte bound" "2 MiB"
# reviewer-tests r1 m3-m5: meta type validation, exact "more" count, MIN and MAX=0 fallbacks.
ev="$(transcript "$repo/main" S1 lll222)"; usage_line 1000 >"$ev"
jq -cn --arg w "$repo/main" '{agentType: "evil type\u001b[2J", worktreePath: $w}' >"${ev%.jsonl}.meta.json"; ago "$ev" 5
runin "$repo/main"
has "B5: a meta type outside the allowed set prints as ?" "agent=lll222 type=? current=1000"
hasnt "B5: the raw meta type never reaches the output" "evil"
MANAGER_STATUS_SUBAGENT_MAX=1 runin "$repo/main"
has "B5: more= counts exactly the recent regular transcripts with a valid id not read" "   20 more active transcript(s) not read"
MANAGER_STATUS_SUBAGENT_MIN=x runin "$repo/main"
has "B5: a malformed MIN falls back to 30" "agent=bbb222"
MANAGER_STATUS_SUBAGENT_MAX=0 runin "$repo/main"
has "B5: MAX=0 falls back to 20" "agent=bbb222"
# reviewer-rust r1 m3: a context-budget failure is a check: line, never "none".
mkdir -p "$repo/nopy"; printf '#!/bin/sh\necho "boom-py" >&2; exit 1\n' >"$repo/nopy/python3"; chmod +x "$repo/nopy/python3"
PATH="$repo/nopy:$PATH" runin "$repo/main"
has "B5: a context-budget failure is reported as a check: line" "check: context-budget --recent failed: boom-py"
[[ "$(sub)" != *"   none"* && "$got" == 0 ]] && echo "ok   B5: a context-budget failure is not shown as none, and exit stays 0" ||
  { echo "FAIL B5: failure shown as none or exit $got:"; sub; fail=1; }
# reviewer-tests r2: a meta worktree that only shares a name prefix with a checkout is not it.
pf="$(transcript "$repo/main" S1 pfx111 lead "$repo/main2")"; usage_line 80000 >"$pf"; ago "$pf" 5
# reviewer-tests r2: a transcript over 2 MiB with no meta: its first cwd is in the head read.
bh="$(transcript "$repo/main" S1 bhd222 "" -)"; cwd_line "$repo/main" >"$bh"; filler 2200 >>"$bh"; usage_line 81000 >>"$bh"; ago "$bh" 5
# reviewer-tests r2: a complete malformed "assistant" line (no "usage" in it) after a valid record.
ma="$(transcript "$repo/main" S1 mal333 lead)"; usage_line 82000 >"$ma"; printf '{"type":"assistant","message":{"content":"x"\n' >>"$ma"; ago "$ma" 5
# M5/09b r3 (Codex r2 #2): no meta and a first cwd of 500,000 components under a missing dir
# (about 1 MB, the transcript read whole): refused before it is resolved, so it neither stalls
# the report nor is listed, and the others still are. MAX=100: every transcript above is read.
# The 20 s limit KILLs the report's whole process group (exit 142), context-budget included
# (Codex r3 #3: an alarm on the shell alone would leave a stalled lookup running).
lc="$(transcript "$repo/main" S1 lcw444 "" -)"
{ jq -cn '{type: "user", cwd: ("/nonexistent-r3" + ("/a" * 500000)), message: {content: "x"}}'; usage_line 83000; } >"$lc"; ago "$lc" 5
set +e; out="$(cd "$repo/main" && MANAGER_STATUS_SUBAGENT_MAX=100 perl -e '
  my $t = shift; my $p = fork; defined $p or exit 70;
  if (!$p) { setpgrp(0, 0); exec @ARGV or exit 127 }
  $SIG{ALRM} = sub { kill "KILL", -$p; waitpid($p, 0); exit 142 }; alarm $t;
  waitpid($p, 0); exit($? & 127 ? 128 + ($? & 127) : $? >> 8)' 20 "$script" 2>&1)"; got=$?; set -e
[[ "$got" == 0 ]] && echo "ok   B5: a cwd with 500,000 components does not stall the report" || { echo "FAIL B5: long cwd: exit $got"; fail=1; }
hasnt "B5: a transcript whose cwd is longer than the path limit is not listed" "lcw444"
has "B5: with a too-long cwd present, the other transcripts are still listed" "agent=aaa111 type=implementer"
hasnt "reviewer: a meta worktree with only a name prefix in common is not this repository's" "pfx111"
has "reviewer: a transcript over 2 MiB without meta: first cwd from the head read" "agent=bhd222 type=? current=81000 age="
hasnt "reviewer: a complete malformed assistant line after a valid record: skipped" "mal333"
# M5/09b r3 (Codex r2 #4): the help states every read: the tail, the conditional head read
# (tested just above) and the meta cap.
runin "$repo/main" --help
has "B5: help: the conditional head read" "first 256 KiB"
has "B5: help: the meta read bound" "64 KiB plus one byte"
exit "$fail"
