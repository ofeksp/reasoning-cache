#!/usr/bin/env bash
# Tests for scripts/context-budget (slice tooling/05): the PostToolUse hook mode (H1-H6), the CLI
# (C1-C3) and the .claude/settings.json entry (H7). Fixture transcripts, the Claude config dir and
# the state dir all live in a temp dir; the real ~/.claude and ~/.cache are never read or written
# (HOME, CLAUDE_CONFIG_DIR and XDG_CACHE_HOME point into the temp dir).
# CONTEXT_BUDGET_SCRIPT=<path> runs the tests against another copy (mutation checks).
# Run: scripts/tests/context-budget.test.sh
# gate-weight: 8
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../.." && pwd)"
script="${CONTEXT_BUDGET_SCRIPT:-$here/../context-budget}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export HOME="$tmp/home" CLAUDE_CONFIG_DIR="$tmp/claude" XDG_CACHE_HOME="$tmp/cache"
unset ARC_CTX_WARN ARC_CTX_HANDOFF ARC_CTX_STEP
mkdir -p "$HOME"
proj="$CLAUDE_CONFIG_DIR/projects/-fake-project"
SECRET='sk-ant-api03-NOTAREALKEYxxxxxxxxxxxxxxxxxxxx'
MARK='TRANSCRIPT_TEXT_MARKER'
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }

# fx <transcript> <cwd> <usage>...: writes a transcript (one user record carrying <cwd>, then
# one assistant turn per usage value, each written as two records sharing a message id, the way
# Claude Code splits one API turn) whose text holds $SECRET and $MARK. Append mode: an existing
# file grows (new turns get fresh ids).
fx() {
  python3 -I - "$@" <<'PY'
import json, os, sys
path, cwd, usages = sys.argv[1], sys.argv[2], [int(u) for u in sys.argv[3:]]
secret, mark = "sk-ant-api03-NOTAREALKEYxxxxxxxxxxxxxxxxxxxx", "TRANSCRIPT_TEXT_MARKER"
os.makedirs(os.path.dirname(path), exist_ok=True)
n = sum(1 for _ in open(path)) if os.path.exists(path) else 0
with open(path, "a") as f:
    if n == 0:
        f.write(json.dumps({"type": "user", "cwd": cwd, "message": {"role": "user", "content": mark + " " + secret}}) + "\n")
    for i, u in enumerate(usages):
        mid = "msg_%d_%d" % (n, i)
        usage = {"input_tokens": 7, "cache_read_input_tokens": u - 7 - 100, "cache_creation_input_tokens": 100, "output_tokens": 55}
        for part in (mark, secret):
            f.write(json.dumps({"type": "assistant", "cwd": cwd, "message": {"id": mid, "role": "assistant", "content": [{"type": "text", "text": part}], "usage": usage}}) + "\n")
        f.write(json.dumps({"type": "user", "cwd": cwd, "message": {"role": "user", "content": [{"type": "tool_result", "content": mark + secret}]}}) + "\n")
PY
}

# hook <agent-id> [agent-type] [extra env...]: runs hook mode for session S with that agent id
# (empty id = main session, no agent_id field); stdout to $tmp/out, exit code in $rc.
hook_json() {
  local id="$1" type="${2:-implementer}"
  if [[ -n "$id" ]]; then
    printf '{"session_id":"S","transcript_path":"%s/S.jsonl","cwd":"/x","hook_event_name":"PostToolUse","tool_name":"Bash","agent_id":"%s","agent_type":"%s"}' "$proj" "$id" "$type"
  else
    printf '{"session_id":"S","transcript_path":"%s/S.jsonl","cwd":"/x","hook_event_name":"PostToolUse","tool_name":"Bash"}' "$proj"
  fi
}
hook() { # input-string
  set +e; printf '%s' "$1" | "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
}
silent() { # name
  if [[ "$rc" == 0 && ! -s "$tmp/out" && ! -s "$tmp/err" ]]; then ok "$1"
  else bad "$1: exit $rc, stdout: $(head -c 300 "$tmp/out"), stderr: $(head -c 300 "$tmp/err")"; fi
}
# says <name> <kind warn|handoff> <number as printed, e.g. 251,000>: exactly one JSON line with
# hookSpecificOutput.additionalContext naming the number and the kind's action.
says() {
  local name="$1" kind="$2" num="$3" r
  r="$(python3 -I - "$tmp/out" "$kind" "$num" <<'PY'
import json, sys
out, kind, num = open(sys.argv[1]).read(), sys.argv[2], sys.argv[3]
lines = out.splitlines()
if len(lines) != 1: print("want one line, got %d" % len(lines)); sys.exit()
try: d = json.loads(lines[0])
except ValueError: print("not JSON"); sys.exit()
h = d.get("hookSpecificOutput") if isinstance(d, dict) else None
if not isinstance(h, dict) or set(d) != {"hookSpecificOutput"}: print("no hookSpecificOutput"); sys.exit()
if h.get("hookEventName") != "PostToolUse": print("wrong hookEventName"); sys.exit()
for k in ("decision", "continue", "permissionDecision"):
    if k in d or k in h: print("has a blocking key " + k); sys.exit()
c = h.get("additionalContext", "")
want = {"warn": "prepare to hand off", "handoff": "Hand off now"}[kind]
other = {"warn": "Hand off now", "handoff": "prepare to hand off"}[kind]
if num not in c: print("number %s missing: %s" % (num, c)); sys.exit()
if want not in c or other in c: print("wrong action: " + c); sys.exit()
if "docs/ORCHESTRATION.md" not in c or "Context budget" not in c: print("no pointer: " + c); sys.exit()
print("ok")
PY
)"
  if [[ "$rc" == 0 && "$r" == ok ]]; then ok "$name"; else bad "$name: exit $rc: $r"; fi
}
at() { printf '%s/S/subagents/agent-%s.jsonl' "$proj" "$1"; }

# ---- H3: silent cases ----
fx "$(at a1)" /w/a1 1000 120000 249999
hook "$(hook_json a1)"; silent "H3 below 250k: silent"
hook "$(hook_json '')"; silent "H3 main session (no agent_id): silent"
fx "$proj/S.jsonl" /w 400000
hook "$(hook_json '' )"; silent "H3 main session with a 400k main transcript: silent"
hook '{"session_id":"S","agent_id":'; silent "H3 malformed JSON: silent"
hook ''; silent "H3 empty input: silent"
hook '[1,2]'; silent "H3 JSON that is not an object: silent"
hook "$(hook_json nosuch)"; silent "H3 missing transcript: silent"
mkdir -p "$(dirname "$(at nousage)")"
printf '%s\n' '{"type":"user","message":{"content":"x"}}' 'not json' '{"type":"assistant","message":{"id":"m","content":"y"}}' >"$(at nousage)"
hook "$(hook_json nousage)"; silent "H3 transcript with no usage record: silent"
fx "$(at trav)" /w 400000
hook "$(printf '{"session_id":"S","transcript_path":"%s/S.jsonl","agent_id":"../S/subagents/agent-trav"}' "$proj")"
silent "H3 agent id with path characters: silent"
fx "$(at unw)" /w 260000
XDG_CACHE_HOME="$tmp/cache-is-a-file"; : >"$XDG_CACHE_HOME"; export XDG_CACHE_HOME
hook "$(hook_json unw)"; silent "H3 unwritable state dir: silent, exit 0"
export XDG_CACHE_HOME="$tmp/cache"

# ---- H1: warn once ----
fx "$(at a2)" /w 100000 251000
hook "$(hook_json a2)"; says "H1 crossing 250k: one warn line naming the size" warn "251,000"
grep -q 'a2' "$tmp/out" && ok "H1 line names the agent id" || bad "H1 agent id missing"
grep -q 'implementer' "$tmp/out" && ok "H1 line names the agent type" || bad "H1 agent type missing"
hook "$(hook_json a2)"; silent "H1 same size again: silent"
fx "$(at a2)" /w 260000
hook "$(hook_json a2)"; silent "H1 next call at 260k: silent (once per agent)"
fx "$(at a2)" /w 299999
hook "$(hook_json a2)"; silent "H1 at 299,999: still silent"
fx "$(at a1)" /w 250000
hook "$(hook_json a1)"; says "H1 exactly 250,000 (after 249,999): warn" warn "250,000"

# ---- H2: hand off at 300k, again per further 50k ----
fx "$(at a2)" /w 300000
hook "$(hook_json a2)"; says "H2 300k: hand-off line" handoff "300,000"
fx "$(at a2)" /w 320000
hook "$(hook_json a2)"; silent "H2 320k: silent"
fx "$(at a2)" /w 349999
hook "$(hook_json a2)"; silent "H2 349,999: silent"
fx "$(at a2)" /w 350000
hook "$(hook_json a2)"; says "H2 350k: hand-off line again" handoff "350,000"
hook "$(hook_json a2)"; silent "H2 350k repeated: silent"
fx "$(at a2)" /w 330000
hook "$(hook_json a2)"; silent "H2 context shrank (compaction) below an announced level: silent"
# A jump past several levels gives one line, for the highest.
fx "$(at a3)" /w 10000 455000
hook "$(hook_json a3)"; says "H2 jump 10k -> 455k: one hand-off line" handoff "455,000"
fx "$(at a3)" /w 460000
hook "$(hook_json a3)"; silent "H2 after the jump, 460k: silent (levels below were covered)"
fx "$(at a3)" /w 500000
hook "$(hook_json a3)"; says "H2 500k after the jump: line" handoff "500,000"
# State is per agent id: another agent still gets its own warning.
fx "$(at a4)" /w 255000
hook "$(hook_json a4 reviewer-tests)"; says "H2 state is per agent: a4 warned after a2" warn "255,000"
grep -q 'reviewer-tests' "$tmp/out" && ok "H1 agent type passed through" || bad "H1 agent type reviewer-tests missing"
# State lives under XDG_CACHE_HOME, not in the repo.
[[ -n "$(find "$XDG_CACHE_HOME/reasoning-cache" -type f 2>/dev/null)" ]] && ok "H2 state kept under \$XDG_CACHE_HOME/reasoning-cache" || bad "H2 no state under XDG_CACHE_HOME"
# A hostile agent_type is not echoed raw.
fx "$(at a5)" /w 270000
hook "$(printf '{"session_id":"S","transcript_path":"%s/S.jsonl","agent_id":"a5","agent_type":"x %s"}' "$proj" "$SECRET")"
says "H4 odd agent_type: still one line" warn "270,000"
grep -q "$SECRET" "$tmp/out" && bad "H4 agent_type with spaces echoed raw" || ok "H4 agent_type sanitised"

# ---- H4: no transcript text ever ----
all="$tmp/all-hook-out"; : >"$all"
for id in a6 a7; do
  fx "$(at $id)" /w 310000
  hook "$(hook_json $id)"; cat "$tmp/out" "$tmp/err" >>"$all"
done
if grep -q -e "$SECRET" -e "$MARK" -e 'NOTAREALKEY' "$all"; then bad "H4 hook output contains transcript text"; else ok "H4 hook output has no transcript text"; fi

# ---- H5: bounded tail ----
TAIL=2097152 # the script's stated bound (2 MiB)
"$script" --help 2>&1 | grep -q '2 MiB' && ok "H5 --help states the 2 MiB tail bound" || bad "H5 --help does not state the bound"
# A > 50 MB transcript: the head holds huge usage values, the tail the real one.
python3 -I - "$(at big)" <<'PY'
import json, os, sys
p = sys.argv[1]; os.makedirs(os.path.dirname(p), exist_ok=True)
pad = "x" * 4000
with open(p, "w") as f:
    rec = json.dumps({"type": "assistant", "message": {"id": "old", "content": pad, "usage": {"input_tokens": 990000, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}}}) + "\n"
    filler = json.dumps({"type": "user", "message": {"content": pad}}) + "\n"
    while f.tell() < 51 * 1024 * 1024:
        f.write(rec); f.write(filler * 20)
    f.write(json.dumps({"type": "assistant", "message": {"id": "new", "content": "t", "usage": {"input_tokens": 1, "cache_read_input_tokens": 262143, "cache_creation_input_tokens": 1}}}) + "\n")
PY
[[ $(wc -c <"$(at big)") -gt 52428800 ]] && ok "H5 fixture is over 50 MB" || bad "H5 fixture too small"
t0=$(python3 -I -c 'import time; print(time.time())')
hook "$(hook_json big)"
t1=$(python3 -I -c 'import time; print(time.time())')
says "H5 50 MB transcript: value from the tail" warn "262,145"
python3 -I -c "import sys; sys.exit(0 if $t1 - $t0 < 2.5 else 1)" && ok "H5 50 MB transcript: done in under 2.5 s (timeout 5 s)" || bad "H5 too slow: $(python3 -I -c "print($t1 - $t0)") s"
# Usage only in the head, none in the last 2 MiB: silent.
python3 -I - "$(at headonly)" "$TAIL" <<'PY'
import json, os, sys
p, tail = sys.argv[1], int(sys.argv[2]); os.makedirs(os.path.dirname(p), exist_ok=True)
with open(p, "w") as f:
    f.write(json.dumps({"type": "assistant", "message": {"id": "m", "usage": {"input_tokens": 400000}}}) + "\n")
    filler = json.dumps({"type": "user", "message": {"content": "y" * 1000}}) + "\n"
    while f.tell() < 3 * tail: f.write(filler)
PY
hook "$(hook_json headonly)"; silent "H5 no usage record inside the tail: silent"
# The tail starts mid-record: the cut record (the last one with usage) is dropped, not parsed
# and not re-read past the bound.
python3 -I - "$(at cut)" "$TAIL" no <<'PY'
import json, os, sys
p, tail, more = sys.argv[1], int(sys.argv[2]), sys.argv[3]
os.makedirs(os.path.dirname(p), exist_ok=True)
a = json.dumps({"type": "assistant", "message": {"id": "cut", "content": "z" * 100000, "usage": {"input_tokens": 400000}}}) + "\n"
filler = json.dumps({"type": "user", "message": {"content": "y" * 999}}) + "\n"
end = []
if more == "yes":
    end.append(json.dumps({"type": "assistant", "message": {"id": "late", "usage": {"input_tokens": 258000}}}) + "\n")
endlen = sum(len(e) for e in end)
with open(p, "w") as f:
    f.write(filler * 50)
    f.write(a)
    n = (tail - 50000 - endlen) // len(filler)   # the cut lands ~50 kB before the end of a
    f.write(filler * n)
    for e in end: f.write(e)
size = os.path.getsize(p)
start = size - tail
astart = 50 * len(filler)
assert astart < start < astart + len(a) - 1, (astart, start)
PY
hook "$(hook_json cut)"; silent "H5 tail starts mid-record, no complete usage record after it: silent"
# Same layout with a complete usage record at the end.
python3 -I - "$(at cut2)" "$TAIL" <<'PY'
import json, os, sys
p, tail = sys.argv[1], int(sys.argv[2])
os.makedirs(os.path.dirname(p), exist_ok=True)
a = json.dumps({"type": "assistant", "message": {"id": "cut", "content": "z" * 100000, "usage": {"input_tokens": 400000}}}) + "\n"
filler = json.dumps({"type": "user", "message": {"content": "y" * 999}}) + "\n"
late = json.dumps({"type": "assistant", "message": {"id": "late", "usage": {"input_tokens": 258000}}}) + "\n"
with open(p, "w") as f:
    f.write(filler * 50); f.write(a)
    f.write(filler * ((tail - 50000 - len(late)) // len(filler))); f.write(late)
PY
hook "$(hook_json cut2)"; says "H5 tail starts mid-record: the later complete record is used" warn "258,000"
# tailfx <kind> <path>: exact-boundary fixtures (round 2, F5/F12). The tail is the last $TAIL bytes.
tailfx() {
  python3 -I - "$1" "$2" "$TAIL" <<'PY'
import json, os, sys
kind, p, T = sys.argv[1], sys.argv[2], int(sys.argv[3])
NL = "\n"
os.makedirs(os.path.dirname(p), exist_ok=True)
def user(c): return json.dumps({"type": "user", "message": {"content": c}}) + NL
def asst(i, n): return json.dumps({"type": "assistant", "message": {"id": i, "usage": {"input_tokens": n}}}) + NL
filler, empty = user("y" * 999), len(user(""))
def pad_to(n):  # user records of exactly n bytes in total
    k = n // len(filler); body = filler * k; extra = n - len(body)
    if extra:
        if extra < empty: body = filler * (k - 1); extra += len(filler)
        body += user("y" * (extra - empty))
    assert len(body) == n
    return body
if kind == "aligned":      # the tail starts exactly at the only usage record's first byte
    rec = asst("r", 260000); data = "H" * 10 + NL + rec + pad_to(T - len(rec))
    assert len(data) - T == 11
elif kind == "junkhead":   # the cut leaves "JUNK" before a record that would parse on its own
    rec = asst("i", 400000); data = "JUNK" + rec + pad_to(T - len(rec))
    assert len(data) - T == 4
elif kind == "justout":    # the only usage record ends 1 byte before the tail
    rec = asst("o", 400000); data = rec + pad_to(T + 1)
open(p, "w").write(data)
PY
}
tailfx aligned "$(at aligned)"
hook "$(hook_json aligned)"; says "H5 tail starting exactly at a line start keeps that complete record" warn "260,000"
tailfx junkhead "$(at junkhead)"
hook "$(hook_json junkhead)"; silent "H5 a cut first line is dropped even when its rest would parse"
tailfx justout "$(at justout)"
hook "$(hook_json justout)"; silent "H5 a record ending 1 byte before the tail is not read (exact bound)"
# Bytes read: a 64 GiB sparse transcript (no disk used) with the real record in its last bytes.
# Reading more than the stated tail (whole file, or any large look-behind) cannot finish in time.
python3 -I - "$(at sparse)" <<'PY'
import json, os, sys
p = sys.argv[1]; os.makedirs(os.path.dirname(p), exist_ok=True)
with open(p, "wb") as f:
    f.seek(64 << 30)
    f.write(b"\n" + json.dumps({"type": "assistant", "message": {"id": "s", "usage": {"input_tokens": 251234}}}).encode() + b"\n")
PY
t0=$(python3 -I -c 'import time; print(time.time())')
hook "$(hook_json sparse)"
t1=$(python3 -I -c 'import time; print(time.time())')
says "H5 64 GiB sparse transcript: value from the tail" warn "251,234"
python3 -I -c "import sys; sys.exit(0 if $t1 - $t0 < 2.5 else 1)" && ok "H5 64 GiB sparse transcript: done in under 2.5 s (reads only the tail)" || bad "H5 sparse too slow: $(python3 -I -c "print($t1 - $t0)") s"
rm -f "$(at sparse)"  # the C2 search below gets its own sparse candidate, at one place

# ---- H3/H1: large hook input (round 2, F4) ----
# bigin <agent-id> <bytes> <routing first|last>: a valid PostToolUse JSON whose tool_response is
# <bytes> long, with the routing fields before or after it.
bigin() {
  python3 -I - "$proj" "$@" <<'PY'
import json, sys
proj, aid, size, where = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
route = {"session_id": "S", "transcript_path": proj + "/S.jsonl", "agent_id": aid, "agent_type": "implementer"}
bulk = {"hook_event_name": "PostToolUse", "tool_name": "Read", "tool_input": {"agent_id": "zz", "file_path": "/x"},
        "tool_response": "r" * size}
d = dict(route, **bulk) if where == "first" else dict(bulk, **route)
sys.stdout.write(json.dumps(d))
PY
}
# hookp: hook mode on the input in $tmp/in (big inputs skip the shell variable).
hookp() { set +e; "$script" --hook <"$tmp/in" >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e; }
fx "$(at big1)" /w 260000
bigin big1 $((1100 * 1024)) first >"$tmp/in"; hookp; says "H1 hook input over 1 MiB (routing first): warn line" warn "260,000"
fx "$(at big2)" /w 260000
bigin big2 $((1100 * 1024)) last >"$tmp/in"; hookp; says "H1 hook input over 1 MiB (routing after the bulk): warn line" warn "260,000"
fx "$(at big3)" /w 310000
bigin big3 $((40 * 1024 * 1024)) last >"$tmp/in"; hookp; says "H2 40 MiB hook input (routing after the bulk): hand-off line" handoff "310,000"
fx "$(at big4)" /w 260000
bigin big4 $((2 * 1024 * 1024)) first | tr -d '}' >"$tmp/in"; hookp; silent "H3 2 MiB hook input never closed (malformed): silent"
fx "$(at big5)" /w 260000
bigin big5 $((70 * 1024 * 1024)) first >"$tmp/in"
t0=$(python3 -I -c 'import time; print(time.time())')
hookp
t1=$(python3 -I -c 'import time; print(time.time())')
silent "H3 hook input over the 64 MiB input bound: silent, exit 0"
python3 -I -c "import sys; sys.exit(0 if $t1 - $t0 < 2.5 else 1)" && ok "H3 70 MiB hook input: done in under 2.5 s" || bad "H3 70 MiB input too slow: $(python3 -I -c "print($t1 - $t0)") s"
rm -f "$tmp/in"
# An over-cap input on a pipe must be drained, so the writer never sees a closed pipe (round 2, n1).
set +e; python3 -I -c 'import sys; sys.stdout.write("x" * (70 * 1024 * 1024))' | "$script" --hook >/dev/null 2>&1; st=("${PIPESTATUS[@]}"); set -e
[[ "${st[0]}" == 0 ]] && ok "H3 70 MiB piped input fully drained (writer not broken)" || bad "H3 writer got a closed pipe: ${st[*]}"

# ---- H3: a held state lock (round 2, F7) ----
fx "$(at held)" /w 260000
mkdir -p "$XDG_CACHE_HOME/reasoning-cache/context-budget"
python3 -I -c '
import fcntl, sys, time
f = open(sys.argv[1], "a+"); fcntl.flock(f, fcntl.LOCK_EX); print("locked", flush=True); time.sleep(8)
' "$XDG_CACHE_HOME/reasoning-cache/context-budget/held" >"$tmp/lockready" &
lockpid=$!
for _ in $(seq 100); do grep -q locked "$tmp/lockready" 2>/dev/null && break; python3 -I -c 'import time; time.sleep(0.05)'; done
t0=$(python3 -I -c 'import time; print(time.time())')
hook "$(hook_json held)"
t1=$(python3 -I -c 'import time; print(time.time())')
silent "H3 state lock held by another process: silent, exit 0"
python3 -I -c "import sys; sys.exit(0 if $t1 - $t0 < 2 else 1)" && ok "H3 held lock: done in under 2 s" || bad "H3 held lock: waited $(python3 -I -c "print($t1 - $t0)") s"
kill "$lockpid" 2>/dev/null || true; wait "$lockpid" 2>/dev/null || true
hook "$(hook_json held)"; says "H1 after the lock is released, the warning still comes once" warn "260,000"

# ---- H6: environment overrides ----
"$script" --help >"$tmp/help" 2>&1 || true
for v in ARC_CTX_WARN ARC_CTX_HANDOFF ARC_CTX_STEP; do
  grep -q "$v" "$tmp/help" && ok "H6 --help documents $v" || bad "H6 --help lacks $v"
done
fx "$(at e1)" /w 1500
set +e; hook_json e1 | ARC_CTX_WARN=1000 ARC_CTX_HANDOFF=2000 ARC_CTX_STEP=500 "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
says "H6 ARC_CTX_WARN=1000: warn at 1,500" warn "1,500"
fx "$(at e1)" /w 2600
set +e; hook_json e1 | ARC_CTX_WARN=1000 ARC_CTX_HANDOFF=2000 ARC_CTX_STEP=500 "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
says "H6 ARC_CTX_HANDOFF=2000: hand-off at 2,600" handoff "2,600"
fx "$(at e1)" /w 2900
set +e; hook_json e1 | ARC_CTX_WARN=1000 ARC_CTX_HANDOFF=2000 ARC_CTX_STEP=500 "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
silent "H6 ARC_CTX_STEP=500: 2,900 is in the same step as 2,600: silent"
fx "$(at e1)" /w 3000
set +e; hook_json e1 | ARC_CTX_WARN=1000 ARC_CTX_HANDOFF=2000 ARC_CTX_STEP=500 "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
says "H6 ARC_CTX_STEP=500: again at 3,000" handoff "3,000"
for bogus in abc -5 0 '' 1e5 ' 12'; do
  id="e2-$RANDOM"
  fx "$(at "$id")" /w 1500
  set +e; hook_json "$id" | ARC_CTX_WARN="$bogus" ARC_CTX_HANDOFF="$bogus" ARC_CTX_STEP="$bogus" "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
  silent "H6 malformed override '$bogus' falls back to defaults (1,500 is below 250k)"
done
fx "$(at e3)" /w 251000
set +e; hook_json e3 | ARC_CTX_WARN=junk "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
says "H6 malformed ARC_CTX_WARN: default 250k applies" warn "251,000"
# A malformed step must fall back to 50000 where the step is used (round 2, F12).
for bogus in 0 abc; do
  id="e4-$bogus"
  fx "$(at "$id")" /w 310000
  set +e; hook_json "$id" | ARC_CTX_STEP="$bogus" "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
  says "H6 ARC_CTX_STEP=$bogus at 310k: default step, hand-off line" handoff "310,000"
done
# Small valid overrides make large levels; the state must read back what it wrote (round 2, F8).
fx "$(at e5)" /w 1000000
for call in first second; do
  set +e; hook_json e5 | ARC_CTX_WARN=1 ARC_CTX_HANDOFF=2 ARC_CTX_STEP=1 "$script" --hook >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
  if [[ "$call" == first ]]; then says "H2 WARN=1 HANDOFF=2 STEP=1 at 1,000,000: hand-off line" handoff "1,000,000"
  else silent "H2 same overrides, same size, second call: silent (state level 1000000 read back)"; fi
done
# A resolvable agent id with path characters must not be followed (round 2, F12).
mkdir -p "$proj/S/subagents/agent-x" "$XDG_CACHE_HOME/reasoning-cache/other" "$XDG_CACHE_HOME/reasoning-cache/context-budget/x"
fx "$proj/S/other/agent-y.jsonl" /w 400000
hook "$(printf '{"session_id":"S","transcript_path":"%s/S.jsonl","agent_id":"x/../../other/agent-y"}' "$proj")"
silent "H3 resolvable agent id with path characters: silent"
mkdir -p "$proj/T"
fx "$proj/T/subagents/agent-z.jsonl" /w 400000
hook "$(printf '{"session_id":"T/../T","transcript_path":"%s/S.jsonl","agent_id":"z"}' "$proj")"
silent "H3 resolvable session id with path characters: silent"

# ---- C1-C3: the CLI ----
# cli <name> <want-exit> args...: output in $tmp/cout/$tmp/cerr.
cli() {
  local name="$1" want="$2" got; shift 2
  set +e; "$script" "$@" >"$tmp/cout" 2>"$tmp/cerr"; got=$?; set -e
  if [[ "$want" == 0 && "$got" == 0 ]] || [[ "$want" != 0 && "$got" != 0 && -s "$tmp/cerr" && ! -s "$tmp/cout" ]]; then ok "$name"
  else bad "$name: exit $got (want $want), out: $(head -c 300 "$tmp/cout"), err: $(head -c 300 "$tmp/cerr")"; fi
}
has() { # name pattern: in $tmp/cout
  grep -q -- "$2" "$tmp/cout" && ok "$1" || bad "$1: '$2' not in $(cat "$tmp/cout")"
}
c1="$proj/sess1/subagents/agent-c1.jsonl"
fx "$c1" /w/c1 50000 180000 120000
printf '{"agentType":"lead","worktreePath":"/w/c1"}' >"${c1%.jsonl}.meta.json"
cli "C1 by agent id" 0 c1
has "C1 current = last turn" 'current=120000'
has "C1 peak = largest turn" 'peak=180000'
has "C1 turns = distinct message ids (6 assistant records, 3 turns)" 'turns=3'
has "C1 names the agent type" 'type=lead'
# Turns are distinct assistant message ids, counted apart from usage (round 2, F6): message A
# with usage, messages B and C without usage, and a usage record with no id give 3 turns.
c1b="$proj/sess1/subagents/agent-c1b.jsonl"
printf '%s\n' '{"type":"user","message":{"content":"q"}}' \
  '{"type":"assistant","message":{"id":"A","usage":{"input_tokens":5000}}}' \
  '{"type":"assistant","message":{"id":"A","usage":{"input_tokens":5000}}}' \
  '{"type":"assistant","message":{"id":"B","content":[{"type":"text","text":"no usage here"}]}}' \
  '{"type":"assistant","message":{"id":"C","content":[{"type":"tool_use","name":"Bash"}]}}' \
  '{"type":"assistant","message":{"usage":{"input_tokens":7000}}}' >"$c1b"
cli "C1 mixed records" 0 c1b
has "C1 turns = distinct assistant ids, with or without usage, id-less not counted" 'turns=3'
has "C1 current/peak still from the usage records" 'current=7000 peak=7000'
cli "C1 unknown agent id: error" 1 nosuchagent
cli "C1 agent id with path characters: error" 1 '../x'
# C3
cli "C3 by transcript path" 0 --transcript "$c1"
has "C3 same numbers" 'current=120000 peak=180000 turns=3'
cli "C3 missing transcript: error" 1 --transcript "$tmp/nope.jsonl"
cli "C3 transcript without usage: error" 1 --transcript "$(at nousage)"
cli "C3 --transcript without a path: error" 1 --transcript
cli "unknown option: error" 1 --bogus
"$script" c1 >"$tmp/c-all" 2>&1 || true
"$script" --transcript "$c1" >>"$tmp/c-all" 2>&1 || true
"$script" --transcript "$(at nousage)" >>"$tmp/c-all" 2>&1 || true
grep -q -e "$SECRET" -e "$MARK" "$tmp/c-all" && bad "C3 CLI output contains transcript text" || ok "C3 CLI output has no transcript text"
# C2: run from a worktree, no id.
wt="$tmp/wt/lead-x"; mkdir -p "$wt/sub" "$tmp/wt/other"
wtr="$(cd "$wt" && pwd -P)"
c2a="$proj/sess2/subagents/agent-c2a.jsonl"; fx "$c2a" "$wtr" 280000 290000
printf '{"agentType":"lead","worktreePath":"%s"}' "$wtr" >"${c2a%.jsonl}.meta.json"
c2b="$proj/sess2/subagents/agent-c2b.jsonl"; fx "$c2b" "/elsewhere" 10000  # meta says otherwise:
printf '{"agentType":"implementer","worktreePath":"%s"}' "$(cd "$tmp/wt/other" && pwd -P)" >"${c2b%.jsonl}.meta.json"
c2c="$proj/sess3/subagents/agent-c2c.jsonl"; fx "$c2c" "$wtr" 77000          # no meta: first record's cwd
# An agent whose worktree encloses every other one (like the main checkout) is the newest, but
# the closest enclosing worktree wins.
c2d="$proj/sess3/subagents/agent-c2d.jsonl"; fx "$c2d" "$(cd "$tmp" && pwd -P)" 5000
touch -t 202601010000 "$c2a" "$c2b"; touch -t 202601020000 "$c2c"; touch -t 202601090000 "$c2d"
(cd "$wt" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c2c' "$tmp/cout" && ok "C2 newest transcript for this worktree (meta or first cwd)" || bad "C2 newest: $(cat "$tmp/cout" "$tmp/cerr")"
touch -t 202601030000 "$c2a"
(cd "$wt/sub" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c2a' "$tmp/cout" && grep -q 'peak=290000' "$tmp/cout" && ok "C2 from a subdirectory; newest is c2a now (meta worktreePath)" || bad "C2 subdir: $(cat "$tmp/cout" "$tmp/cerr")"
(cd "$tmp/wt/other" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c2b' "$tmp/cout" && ok "C2 meta worktreePath wins over the first record's cwd" || bad "C2 meta: $(cat "$tmp/cout" "$tmp/cerr")"
mkdir -p "$tmp/nomatch-dir"
(cd "$tmp/nomatch-dir" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c2d' "$tmp/cout" && ok "C2 a directory inside only the enclosing worktree resolves to its agent" || bad "C2 enclosing: $(cat "$tmp/cout" "$tmp/cerr")"
python3 -I - "$proj/sess6/subagents/agent-sparse2.jsonl" <<'PY'
import os, sys
p = sys.argv[1]; os.makedirs(os.path.dirname(p), exist_ok=True)
with open(p, "wb") as f:
    f.seek(64 << 30); f.write(b"x")
PY
t0=$(python3 -I -c 'import time; print(time.time())')
# (run with a 20 s kill, so a search that stalls fails this check instead of hanging the test)
(cd / && set +e && python3 -I -c '
import subprocess, sys
try: sys.exit(subprocess.run(sys.argv[1:], timeout=20).returncode)
except subprocess.TimeoutExpired: sys.exit(124)
' "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
t1=$(python3 -I -c 'import time; print(time.time())')
# Every transcript is a candidate here, the 64 GiB sparse one (no newline in its head) included.
python3 -I -c "import sys; sys.exit(0 if $t1 - $t0 < 5 else 1)" && ok "C2 a candidate transcript without newlines does not stall the search" || bad "C2 search took $(python3 -I -c "print($t1 - $t0)") s"
rm -f "$proj/sess6/subagents/agent-sparse2.jsonl"
[[ "$(cat "$tmp/rc")" != 0 && -s "$tmp/cerr" && ! -s "$tmp/cout" ]] && ok "C2 no match: error, exit != 0" || bad "C2 no match from /: rc $(cat "$tmp/rc") $(cat "$tmp/cout" "$tmp/cerr")"
touch -t 202601030000 "$c2c" "$c2a"
(cd "$wt" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
if [[ "$(cat "$tmp/rc")" != 0 && -s "$tmp/cerr" && ! -s "$tmp/cout" ]] && grep -qi 'tie' "$tmp/cerr"; then ok "C2 tie for newest: error naming the tie"; else bad "C2 tie: rc $(cat "$tmp/rc") $(cat "$tmp/cout" "$tmp/cerr")"; fi
# Round 2 (F11, F12). A reviewer runs in the lead's worktree: its meta has inheritedWorktreePath
# and its first cwd is that worktree. It is newer than the lead, but it is not the worktree's agent.
w3="$tmp/wt/lead-y"; mkdir -p "$w3"; w3r="$(cd "$w3" && pwd -P)"
c3l="$proj/sess4/subagents/agent-c3lead.jsonl"; fx "$c3l" "$w3r" 210000
printf '{"agentType":"lead","worktreePath":"%s"}' "$w3r" >"${c3l%.jsonl}.meta.json"
c3r="$proj/sess4/subagents/agent-c3rev.jsonl"; fx "$c3r" "$w3r" 90000
printf '{"agentType":"reviewer-tests","inheritedWorktreePath":"%s"}' "$w3r" >"${c3r%.jsonl}.meta.json"
touch -t 202601040000 "$c3l"; touch -t 202601050000 "$c3r"
(cd "$w3" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c3lead' "$tmp/cout" && ok "C2 an agent with inheritedWorktreePath does not own the worktree" || bad "C2 inherited: $(cat "$tmp/cout" "$tmp/cerr")"
# M5/09b fix round 1 (Codex r1 #4): --recent's 64 KiB meta cap is its own; here a reviewer meta
# padded past it still says inheritedWorktreePath, so the lead stays the worktree's agent.
perl -e 'printf "{\"agentType\":\"reviewer-tests\",\"inheritedWorktreePath\":\"%s\",\"pad\":\"%s\"}", $ARGV[0], "x" x 70000' "$w3r" >"${c3r%.jsonl}.meta.json"
(cd "$w3" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c3lead' "$tmp/cout" && ok "C2 a padded (> 64 KiB) inherited meta still does not own the worktree" || bad "C2 padded inherited: $(cat "$tmp/cout" "$tmp/cerr")"
printf '{"agentType":"reviewer-tests","inheritedWorktreePath":"%s"}' "$w3r" >"${c3r%.jsonl}.meta.json"
# Codex r2 #2: an unrelated agent's 64 GiB sparse meta is read only up to its 16 MiB cap (that
# candidate is skipped), so the lookup still finds the lead.
# M5/09b r3 (Codex r2 #5): its first cwd is this worktree and it is the newest, so treating the
# oversized meta as an empty one (the cwd fallback) would pick it over the lead. No wall-clock
# assertion (tests r2: it could flake under load); a 60 s kill (exit 124) stands for "read whole".
fx "$proj/sess7/subagents/agent-hugemeta.jsonl" "$w3r" 5
touch -t 202601060000 "$proj/sess7/subagents/agent-hugemeta.jsonl"
python3 -I -c 'import sys
with open(sys.argv[1], "wb") as f: f.seek(64 << 30); f.write(b"}")' "$proj/sess7/subagents/agent-hugemeta.meta.json"
(cd "$w3" && set +e && python3 -I -c '
import subprocess, sys
try: sys.exit(subprocess.run(sys.argv[1:], timeout=60).returncode)
except subprocess.TimeoutExpired: sys.exit(124)
' "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c3lead' "$tmp/cout" &&
  ok "C2 a 64 GiB sparse meta of another agent is not read whole; the lookup still works" || bad "C2 huge meta: rc $(cat "$tmp/rc") $(cat "$tmp/cout" "$tmp/cerr")"
rm -f "$proj/sess7/subagents/agent-hugemeta.meta.json" "$proj/sess7/subagents/agent-hugemeta.jsonl"
# reviewer-tests r2: the CLI's own meta cap is 16 MiB, not --recent's 64 KiB: a lead whose meta is
# padded past 64 KiB is still the worktree's agent. (M5/09b r3, Codex r3 #4: for this case the
# lead's first cwd is elsewhere, so only its padded meta's worktreePath can make it the agent.)
mv "$c3l" "$tmp/c3l.keep"; fx "$c3l" "$tmp/elsewhere" 210000; touch -t 202601040000 "$c3l"
perl -e 'printf "{\"agentType\":\"lead\",\"worktreePath\":\"%s\",\"pad\":\"%s\"}", $ARGV[0], "x" x 70000' "$w3r" >"${c3l%.jsonl}.meta.json"
(cd "$w3" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c3lead' "$tmp/cout" && ok "reviewer: a lead meta over 64 KiB still owns its worktree (CLI)" || bad "reviewer: padded lead meta: rc $(cat "$tmp/rc") $(cat "$tmp/cout" "$tmp/cerr")"
mv "$tmp/c3l.keep" "$c3l"
printf '{"agentType":"lead","worktreePath":"%s"}' "$w3r" >"${c3l%.jsonl}.meta.json"
# reviewer-tests r2: a meta over 16 MiB makes its transcript no candidate, even when its first cwd
# is this worktree and it is the newest.
fx "$proj/sess8/subagents/agent-hugecwd.jsonl" "$w3r" 5
python3 -I -c 'import sys
with open(sys.argv[1], "wb") as f: f.seek(17 << 20); f.write(b"}")' "$proj/sess8/subagents/agent-hugecwd.meta.json"
touch -t 202601060000 "$proj/sess8/subagents/agent-hugecwd.jsonl"
(cd "$w3" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
[[ "$(cat "$tmp/rc")" == 0 ]] && grep -q 'agent=c3lead' "$tmp/cout" && ok "reviewer: a meta over 16 MiB is no candidate, not an empty meta" || bad "reviewer: huge meta with cwd: rc $(cat "$tmp/rc") $(cat "$tmp/cout" "$tmp/cerr")"
rm -rf "$proj/sess8"
# reviewer-tests r1 m9: --recent's usage errors exit 64.
for a in "x 20" "30 0" "30" ""; do
  # shellcheck disable=SC2086 # split on purpose
  (set +e; "$script" --recent $a >/dev/null 2>"$tmp/cerr"; echo $? >"$tmp/rc")
  [[ "$(cat "$tmp/rc")" == 64 ]] && grep -q "usage: --recent" "$tmp/cerr" && ok "--recent '$a' is a usage error (64)" || bad "--recent '$a': rc $(cat "$tmp/rc")"
done
# A sibling worktree whose name extends this one's is not an enclosing worktree.
w4="$tmp/wt/lead-y2"; mkdir -p "$w4"
(cd "$w4" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
grep -q 'agent=c3lead' "$tmp/cout" && bad "C2 lead-y2 matched lead-y's transcript" || ok "C2 worktree lead-y2 does not match lead-y"
# Sub-second mtimes in the same second are a tie.
w5="$tmp/wt/tie2"; mkdir -p "$w5"; w5r="$(cd "$w5" && pwd -P)"
for i in t1 t2; do
  f="$proj/sess5/subagents/agent-$i.jsonl"; fx "$f" "$w5r" 1000
  printf '{"agentType":"lead","worktreePath":"%s"}' "$w5r" >"${f%.jsonl}.meta.json"
done
python3 -I -c 'import os, sys; os.utime(sys.argv[1], (1700000000.2, 1700000000.2)); os.utime(sys.argv[2], (1700000000.7, 1700000000.7))' \
  "$proj/sess5/subagents/agent-t1.jsonl" "$proj/sess5/subagents/agent-t2.jsonl"
(cd "$w5" && set +e && "$script" >"$tmp/cout" 2>"$tmp/cerr"; echo $? >"$tmp/rc")
if [[ "$(cat "$tmp/rc")" != 0 ]] && grep -qi 'tie' "$tmp/cerr"; then ok "C2 mtimes .2 and .7 in one second: tie"; else bad "C2 sub-second tie: rc $(cat "$tmp/rc") $(cat "$tmp/cout" "$tmp/cerr")"; fi

# ---- H7: the configured command, run from a checkout path with a space (round 2, F2) ----
co="$tmp/CPU ARC"; mkdir -p "$co/scripts"
cp "$script" "$co/scripts/context-budget"
cmd="$(python3 -I -c 'import json, sys; print(json.load(open(sys.argv[1]))["hooks"]["PostToolUse"][0]["hooks"][0]["command"])' "$repo/.claude/settings.json")"
fx "$(at spaced)" /w 250000
set +e; hook_json spaced | CLAUDE_PROJECT_DIR="$co" bash -c "$cmd" >"$tmp/out" 2>"$tmp/err"; rc=$?; set -e
says "H7 settings command from a checkout path with a space: warn line" warn "250,000"

# ---- H7: settings ----
python3 -I - "$repo/.claude/settings.json" <<'PY' && ok "H7 settings.json: valid, pre-existing entries unchanged, one PostToolUse entry" || bad "H7 settings.json"
import json, sys
s = json.load(open(sys.argv[1]))
allow = ["Bash(scripts/gate:*)", "Bash(cargo:*)", "Bash(git status:*)", "Bash(git diff:*)", "Bash(git log:*)", "Bash(git add:*)", "Bash(git commit:*)", "Bash(git switch:*)", "Bash(git worktree:*)", "Bash(gh pr:*)", "Bash(scripts/live-lite:*)"]
deny = ["Read(./.env)", "Read(./.env.*)", "Bash(git commit --no-verify:*)", "Bash(git push --no-verify:*)", "Bash(git push --force:*)", "Bash(ARC_LIVE=1:*)", "Bash(scripts/gate live:*)", "Bash(env ARC_LIVE=1:*)", "Bash(export ARC_LIVE=1:*)", "Bash(cat .env:*)", "Bash(gh pr merge:*)"]
pre = [{"matcher": "Bash", "hooks": [{"type": "command", "command": "${CLAUDE_PROJECT_DIR}/.claude/hooks/no-verify-hook.sh", "timeout": 10}]}]
stop = [{"matcher": "^implementer$", "hooks": [{"type": "command", "command": "${CLAUDE_PROJECT_DIR}/.claude/hooks/gate-hook.sh test", "timeout": 60}]}]
errs = []
p = s.get("permissions", {})
if p.get("allow") != allow: errs.append("allow changed")
if p.get("deny") != deny: errs.append("deny changed")
if set(p) != {"allow", "deny"}: errs.append("permissions keys changed")
h = s.get("hooks", {})
if h.get("PreToolUse") != pre: errs.append("PreToolUse changed")
if h.get("SubagentStop") != stop: errs.append("SubagentStop changed")
if set(h) != {"PreToolUse", "SubagentStop", "PostToolUse"}: errs.append("hook events: %s" % sorted(h))
post = h.get("PostToolUse", [])
if len(post) != 1 or len(post[0].get("hooks", [])) != 1: errs.append("want exactly one PostToolUse hook")
else:
    e = post[0]["hooks"][0]
    if post[0].get("matcher") not in ("*", "", None): errs.append("PostToolUse must match every tool")
    if e.get("command") != '"${CLAUDE_PROJECT_DIR}"/scripts/context-budget --hook': errs.append("command: %r" % e.get("command"))
    if not (isinstance(e.get("timeout"), int) and 0 < e["timeout"] <= 5): errs.append("timeout must be <= 5 s")
    if "ARC_CTX" in json.dumps(post): errs.append("the entry sets thresholds")
if set(s) != {"permissions", "hooks"}: errs.append("top-level keys: %s" % sorted(s))
for e in errs: print("  " + e)
sys.exit(1 if errs else 0)
PY
[[ -x "$repo/scripts/context-budget" ]] && ok "H7 the hook script is executable" || bad "H7 scripts/context-budget not executable"

exit "$fail"
