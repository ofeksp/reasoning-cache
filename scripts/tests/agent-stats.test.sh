#!/usr/bin/env bash
# gate-weight: 4
# Tests for scripts/agent-stats (slice tooling/07) over fixture transcripts (ARC_STATS_PROJECTS or
# a temporary CLAUDE_CONFIG_DIR) and a fake gh (scripts/tests/stub-gh). Nothing reaches the network.
# Run: scripts/tests/agent-stats.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
unset $(git rev-parse --local-env-vars 2>/dev/null) ARC_STATS_PROJECTS CLAUDE_CONFIG_DIR
here="$(cd "$(dirname "$0")" && pwd)"
script="$here/../agent-stats"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
export STUB_DIR="$t/stub" HOME="$t/home"
mkdir -p "$STUB_DIR" "$HOME" "$t/bin" "$t/cwd"
cp "$here/stub-gh" "$t/bin/gh"; chmod +x "$t/bin/gh"
export PATH="$t/bin:$PATH"
fail=0
# A9 canaries: written into briefs, descriptions, commands, tool results and PR comments.
CANARY="CANARY-7f3e19"; FAKEKEY="sk-ant-""api03-Zq8XwV2bN4mK7pL1sD9fG3hJ6tY0uR5eW8qA2zXc"
export CANARY FAKEKEY

# ---------------------------------------------------------------- fixtures
gen() { # gen <dir> <spec.py>: runs a fixture generator with helpers T (transcript) and META
  python3 -I - "$@" <<'PY'
import json, os, sys
root = sys.argv[1]
C, K = os.environ["CANARY"], os.environ["FAKEKEY"]
def user(ts, text=None):
    r = {"type": "user", "message": {"role": "user", "content": text or ("brief %s %s" % (C, K))}}
    if ts is not None: r["timestamp"] = ts
    return r
def asst(ts, mid, usage, *cmds):
    content = [{"type": "text", "text": "thinking about %s" % C}]
    for c in cmds:
        content.append({"type": "tool_use", "id": "toolu_x", "name": "Bash",
                        "input": {"command": c, "description": "run %s" % C}})
    r = {"type": "assistant", "message": {"id": mid, "role": "assistant", "content": content}}
    if usage is not None:
        r["message"]["usage"] = dict(zip(("input_tokens", "cache_read_input_tokens",
                                          "cache_creation_input_tokens"), usage), output_tokens=7)
    if ts is not None: r["timestamp"] = ts
    return r
def blob(): return {"type": "api-request-blob", "blob": "payload %s %s" % (C, K)}
def T(session, aid, records, meta=None, raw_tail=None, raw_lines=None):
    d = os.path.join(root, session, "subagents"); os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, "agent-%s.jsonl" % aid), "w") as f:
        for r in records:
            f.write((r if isinstance(r, str) else json.dumps(r)) + "\n")
        if raw_tail is not None: f.write(raw_tail)
    if meta is not None:
        m = {"agentType": meta, "description": "Brief %s %s" % (C, K)} if isinstance(meta, str) else meta
        with open(os.path.join(d, "agent-%s.meta.json" % aid), "w") as f: json.dump(m, f)
exec(open(sys.argv[2]).read())
PY
}

P="$t/projects/main"
cat >"$t/main.py" <<'PY'
T("s1", "aimpl1", [
    user("2026-11-21T10:00:00.000Z"),
    asst("2026-11-21T10:01:00.000Z", "m1", (10, 1000, 200), "gh pr view 301 --json body # " + C),
    asst("2026-11-21T10:01:01.000Z", "m1", (10, 1000, 200), "scripts/wait-pr 302 --ready r1"),
    blob(),
    asst("2026-11-21T10:30:00.000Z", "m2", (5, 50000, 1000), "cd /w && scripts/mark-ready 301 r1"),
    user("2026-11-21T10:31:00.000Z", "tool result " + C + " " + K),
    asst("2026-11-21T11:00:00.000Z", "m3", (1, 40000, 0), "scripts/mark-ready 301 r1a"),
    asst("2026-11-21T11:10:00.000Z", "m4", (1, 30000, 500), "scripts/mark-ready 301 " + C,
         "scripts/codex-review pr 301 --head abc --comment"),
], meta="implementer")
T("s1", "aimpl2", [
    user("2026-11-22T00:00:00Z"),
    asst("2026-11-22T00:10:00Z", "n1", (300, 0, 0), "gh pr view 305", "gh pr create --title x"),
    asst("2026-11-22T00:30:00Z", "n2", (200, 0, 0), "scripts/mark-ready 304 r2"),
], meta="implementer")
T("s2", "arev1", [
    user("2026-11-21T12:00:00Z"),
    asst("2026-11-21T12:05:00Z", "r1", (1000, 0, 0), "scripts/review-copy 301 arev1 abc"),
], meta="reviewer-rust")
T("s2", "anometa", [
    user("2026-11-25T08:00:00Z"),
    asst("2026-11-25T08:00:30Z", "q1", (500, 0, 0)),
])
T("s3", "aold", [user("2026-11-19T23:59:59Z"), asst("2026-11-20T00:10:00Z", "o1", (9, 0, 0))], meta="implementer")
T("s3", "anew", [user("2026-11-28T00:00:00Z"), asst("2026-11-28T00:10:00Z", "w1", (9, 0, 0))], meta="implementer")
PY
gen "$P" "$t/main.py"

A=$(printf 'a%.0s' {1..40}); B=$(printf 'b%.0s' {1..40}); H=$(printf 'c%.0s' {1..40}); OLD=$(printf 'd%.0s' {1..40})
TRIAGE="## Lead triage, round 1 (reviewed head \`$A\`)

| # | Source | Finding | Disposition |
|---|---|---|---|
| A1 | rust m1 (ran), security m1 (ran) | thing $CANARY | **fix**: x |
| A2 | Codex B4, Codex (pre-ready) #2 | y $FAKEKEY | _dismissed_ because |
| A3 | rust m1, rust m2 | z | deferred to M6 |
| A4 | gemini x | w | rejected |
| A5 | spec m1 | broken row |
| A6 | tests m1 (ran, by hand, twice) | v | Fixed in abc |
| A7 | spec m2 | u | open question |
A8 | security m2 | x | defer
| A9 | spec m3 | y | fix |

more text $CANARY"
GATE_OLD_FAIL="**gate-pr:** \`scripts/gate full\` **FAILED** on head \`$OLD\`

[gate:full] phase times, slowest first (total 50.0s):"
GATE_OLD_PASS="**gate-pr:** \`scripts/gate full\` **PASSED** on head \`$OLD\`

[gate:full] phase times, slowest first (total 999.0s):"
GATE_HEAD_FAIL="**gate-pr:** \`scripts/gate full\` **FAILED** on head \`$H\`

[gate:full] phase times, slowest first (total 5.0s):"
GATE_NO_PHASES="**gate-pr:** \`scripts/gate full\` **PASSED** on head \`$A\`

Phase times:

\`\`\`
(none recorded)
\`\`\`

<details><summary>Last 25 lines of the log</summary>
step total 9s of something
</details>"
GATE_PASS="**gate-pr:** \`scripts/gate full\` **PASSED** on head \`$H\`

- Duration: about 12 min

\`\`\`
[gate:full] phase times, slowest first (total 701.7s):
  276.8s  tests (excluding e2e)
\`\`\`"
cm() { jq -n --arg t "$1" --arg b "$2" '{createdAt: $t, body: $b}'; }
{
  cm 2026-11-23T07:00:00Z "## Codex review (gpt-6.2-astra, pr): pr-301 at \`$A\`"
  cm 2026-11-23T08:00:00Z "ready $A r1"
  cm 2026-11-23T08:05:00Z "## reviewer-rust · PR #301 round 1 · head \`$A\`"
  cm 2026-11-23T08:10:00Z "## Spec review of $A (reviewer-spec)"
  cm 2026-11-23T08:12:00Z "**Spec review, round 1, PR #301 x**"
  cm 2026-11-23T08:20:00Z "## Codex review (gpt-6.2-astra, pr): pr-301 at \`$A\`"
  cm 2026-11-23T08:30:00Z "$TRIAGE"
  cm 2026-11-23T08:40:00Z "## Round-1 Rust review"
  cm 2026-11-23T09:00:00Z "ready $B r2"
  cm 2026-11-23T09:03:00Z "## Security review, PR #301 (x), round 2"
  cm 2026-11-23T09:06:00Z "## Rust review (reviewer-rust), PR #301"
  cm 2026-11-23T09:09:00Z "## tests-reviewer round 2"
  cm 2026-11-23T09:12:00Z "Thanks, unrelated chat $CANARY $FAKEKEY"
  cm 2026-11-23T09:15:00Z "$GATE_OLD_FAIL"
  cm 2026-11-23T09:30:00Z "## reviewer-tests, PR #301, round 1"
  cm 2026-11-23T10:00:00Z "ready $H r3"
  cm 2026-11-23T10:20:00Z "## Round-3 Rust review"
  cm 2026-11-23T10:30:00Z "## Test review round 3"
  cm 2026-11-23T11:30:00Z "$GATE_PASS"
  cm 2026-11-23T11:40:00Z "$GATE_OLD_PASS"
  cm 2026-11-23T11:45:00Z "$GATE_HEAD_FAIL"
} | jq -s --arg h "$H" '{number: 301, state: "MERGED", mergedAt: "2026-11-23T12:00:00Z", headRefOid: $h, comments: .}' >"$t/pr-301.json"
{
  cm 2026-11-27T20:00:00Z "ready $A r1"
  cm 2026-11-27T20:00:00Z "## reviewer-rust, PR #302, posted the same second"
  cm 2026-11-27T20:10:00Z "### codex review again"
  cm 2026-11-27T22:00:00Z "$GATE_NO_PHASES"
} | jq -s --arg h "$A" '{number: 302, state: "MERGED", mergedAt: "2026-11-27T23:00:00Z", headRefOid: $h, comments: .}' >"$t/pr-302.json"
for n in 300 303; do jq -n --argjson n $n '{number: $n, state: "MERGED", mergedAt: "2026-11-19T23:59:00Z", headRefOid: "", comments: []}' >"$t/pr-$n.json"; done
jq -n '{number: 999, state: "OPEN", mergedAt: null, headRefOid: "'"$A"'", comments: []}' >"$t/pr-999.json"
jq -n '[{number: 300, mergedAt: "2026-11-19T23:59:00Z"}, {number: 301, mergedAt: "2026-11-23T12:00:00Z"},
        {number: 302, mergedAt: "2026-11-27T23:00:00Z"}, {number: 303, mergedAt: "2026-11-28T00:00:00Z"}]' >"$t/prs.json"
stub() { rm -rf "${STUB_DIR:?}"/*; cp "$t"/pr-*.json "$t/prs.json" "$STUB_DIR/"; }

# ---------------------------------------------------------------- helpers
run() { # run <args>...: out, err, got
  set +e; out="$(cd "$t/cwd" && "$script" "$@" 2>"$t/err")"; got=$?; set -e; err="$(cat "$t/err")"
  printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
}
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; printf '%s\n' "$out" "$err" | sed 's/^/     /' | head -60; fail=1; fi; }
has() { grep -qxF -- "$1" <<<"$out"; }
no_table() { ! grep -q '^== ' <<<"$out"; }

# ---------------------------------------------------------------- range mode
stub; export ARC_STATS_PROJECTS="$P"
before="$(cd "$t" && find projects -type f -exec shasum {} + | sort)"
run --since 2026-11-20 --until 2026-11-27
ok "range: exit 0, four sections" '[[ $got == 0 ]] && [[ "$(grep -c "^== " <<<"$out")" == 4 ]] && has "== per agent ==" && has "== per PR ==" && has "== per finding source ==" && has "== totals per role =="'
ok "A4: implementer 1 (peak, final, turns, wall, role, PR, mark-ready contexts incl. r1a and ?)" \
  'has "agent=aimpl1 role=implementer pr=301 peak=51005 final=30501 turns=4 wall_min=70.0 mark_ready=r1@51005,r1a@40001,?@30501"'
ok "A4: PR tie goes to the lowest number; gh pr create counts for nothing" \
  'has "agent=aimpl2 role=implementer pr=304 peak=300 final=200 turns=2 wall_min=30.0 mark_ready=r2@200"'
ok "A4: reviewer row" 'has "agent=arev1 role=reviewer-rust pr=301 peak=1000 final=1000 turns=1 wall_min=5.0 mark_ready=-"'
ok "A4: no meta -> unknown, no PR -> -" 'has "agent=anometa role=unknown pr=- peak=500 final=500 turns=1 wall_min=0.5 mark_ready=-"'
ok "dates: agents just outside --since/--until left out" '! grep -q "aold\|anew" <<<"$out"'
ok "A5: PR summary (markers, last marker to merge, gate on the merged head)" \
  'has "pr=301 markers=3 last_marker_to_merge_min=120.0 gate_s=701.7 triage_rows_skipped=1 code=yes"'
ok "A5: marker 1 (later reports, reports after the next marker not counted)" \
  'has "pr=301 marker=1 token=r1 codex=20.0 triage=30.0 gate=- spec=10.0 tests=- rust=5.0 security=-"'
ok "A5: marker 2 (<type>-reviewer, security review, failed gate on old head is still a gate report)" \
  'has "pr=301 marker=2 token=r2 codex=- triage=- gate=15.0 spec=- tests=9.0 rust=6.0 security=3.0"'
ok "A5: marker 3 (round-<n> and test review forms)" 'has "pr=301 marker=3 token=r3 codex=- triage=- gate=90.0 spec=- tests=30.0 rust=20.0 security=-"'
ok "A5: second PR (same-second report counts as 0.0; gate total only from the phase-times header)" 'has "pr=302 markers=1 last_marker_to_merge_min=180.0 gate_s=- triage_rows_skipped=0 code=yes" && has "pr=302 marker=1 token=r1 codex=10.0 triage=- gate=120.0 spec=- tests=- rust=0.0 security=-"'
ok "dates: PRs merged just outside the range left out" '! grep -q "pr=300\|pr=303" <<<"$out"'
ok "A6: rust (de-duplicated, only-source, fix and defer)" 'has "source=rust raised=2 only=1 fix=1 dismiss=0 defer=1 other=0"'
ok "A6: security (a row without outer pipes still counts)" 'has "source=security raised=2 only=1 fix=1 dismiss=0 defer=1 other=0"'
ok "A6: codex and codex-pre-ready split from one cell" \
  'has "source=codex raised=1 only=0 fix=0 dismiss=1 defer=0 other=0" && has "source=codex-pre-ready raised=1 only=0 fix=0 dismiss=1 defer=0 other=0"'
ok "A6: unknown source -> other; rejected -> dismiss" 'has "source=other raised=1 only=1 fix=0 dismiss=1 defer=0 other=0"'
ok "A6: commas inside parentheses do not split; Fixed -> fix" 'has "source=tests raised=1 only=1 fix=1 dismiss=0 defer=0 other=0"'
ok "A6: malformed row skipped (spec counts only the good row; unknown disposition -> other)" \
  'has "source=spec raised=2 only=2 fix=1 dismiss=0 defer=0 other=1" && has "skipped_rows pr=301 count=1"'
ok "A8: skipped triage rows reported on stderr" 'grep -qx "agent-stats: PR #301: 1 triage table row(s) skipped (wrong number of cells)" <<<"$err"'
ok "A7: implementer totals (median, p75, max)" \
  'has "role=implementer agents=2 peak_median=25652.5 peak_p75=38328.8 peak_max=51005 turns_median=3 wall_min_median=50.0"'
ok "A7: all-roles totals" 'has "role=all agents=4 peak_median=750 peak_p75=13501.2 peak_max=51005 turns_median=1.5 wall_min_median=17.5"'
ok "A7: PR totals" 'has "prs=2 other_prs=0 markers_median=2 last_marker_to_merge_min_median=150.0 last_marker_to_merge_min_p75=165.0 gate_s_median=701.7"'
ok "A7: marker-to-report medians per source" \
  'has "marker_to_report_min_median codex=15.0 triage=30.0 gate=90.0 spec=10.0 tests=19.5 rust=5.5 security=3.0"'
ok "A10: gh called only for reads (pr list, pr view)" '! grep -qv "^pr list \|^pr view " "$STUB_DIR/calls"'
ok "A12: gh pr list has an explicit limit of at least 1000" 'grep -q "^pr list .*--limit 1000" "$STUB_DIR/calls"'
ok "A10: fixture directory unchanged" '[[ "$(cd "$t" && find projects -type f -exec shasum {} + | sort)" == "$before" ]]'

# --until defaults to today (UTC): anew (2026-11-28) shows up only once today is that late; aold
# never does. Every PR the list returns has a fixture, so this holds on any date.
stub; run --since 2026-11-20
today="$(date -u +%Y-%m-%d)"
ok "--until defaults to today: exit 0, aold out, anew in only from 2026-11-28" \
  '[[ $got == 0 ]] && ! grep -q aold <<<"$out" && has "== totals per role ==" && if [[ "$today" > 2026-11-27 ]]; then grep -q "^agent=anew " <<<"$out"; else ! grep -q anew <<<"$out"; fi'

# ---------------------------------------------------------------- --pr mode
stub; run --pr 301 --pr 999
ok "A2: --pr: the PRs' agents only, unmerged PR included" \
  '[[ $got == 0 ]] && grep -q "^agent=aimpl1 " <<<"$out" && grep -q "^agent=arev1 " <<<"$out" && ! grep -q "aimpl2\|anometa" <<<"$out" && has "pr=999 markers=0 last_marker_to_merge_min=- gate_s=- triage_rows_skipped=0 code=no"'
ok "A2: --pr makes no gh pr list call" '! grep -q "^pr list" "$STUB_DIR/calls"'

# ---------------------------------------------------------------- empty range
stub; run --since 2030-01-01 --until 2030-01-02
ok "A7: no data prints -, never 0" \
  '[[ $got == 0 ]] && has "role=all agents=0 peak_median=- peak_p75=- peak_max=- turns_median=- wall_min_median=-" && has "prs=0 other_prs=0 markers_median=- last_marker_to_merge_min_median=- last_marker_to_merge_min_p75=- gate_s_median=-"'

# ---------------------------------------------------------------- --compare
stub; run --compare 2026-11-20..2026-11-22 2026-11-23..2026-11-27
ok "A3: compare: exit 0, side by side with difference" \
  '[[ $got == 0 ]] && has "role.implementer.agents a=2 b=0 diff=-2" && has "role.all.peak_max a=51005 b=500 diff=-50505" && has "pr.markers_median a=- b=2 diff=-" && has "pr.other_prs a=0 b=0 diff=0" && has "role.unknown.agents a=0 b=1 diff=1"'

# ---------------------------------------------------------------- shell text, roles, record order
cat >"$t/quote.py" <<'PY'
T("s", "aquote", [
    user("2026-11-26T00:00:00Z"),
    asst("2026-11-26T00:01:00Z", "x1", (7, 0, 0), "gh pr view 301 --json body",
         "echo 'scripts/mark-ready 217 r1' # scripts/mark-ready 219 r1",
         "cat <<'EOF' >.scratch/b.md\nscripts/mark-ready 218 r1\ngh pr view 218\nEOF\ngh pr view 301",
         "cd /w && scripts/mark-ready 301 'r1'"),
], meta="implementer")
T("s", "akeyrole", [user("2026-11-26T00:00:00Z"), asst("2026-11-26T00:01:00Z", "y1", (1, 0, 0))], meta=K)
T("s", "aorder", [user("2026-11-23T00:01:00Z"), asst("2026-11-22T23:59:00Z", "z1", (1, 0, 0)),
                  asst("2026-11-23T00:11:00Z", "z2", (1, 0, 0))], meta="lead")
PY
gen "$t/quote" "$t/quote.py"
stub; ARC_STATS_PROJECTS="$t/quote" run --since 2026-11-20 --until 2026-11-27
ok "A4: quoted text, comments and heredoc bodies are not calls; a quoted token is" \
  'has "agent=aquote role=implementer pr=301 peak=7 final=7 turns=1 wall_min=1.0 mark_ready=r1@7"'
ok "A9: an agent type that is not a known role prints as other" 'grep -q "^agent=akeyrole role=other " <<<"$out" && ! grep -qF "$FAKEKEY" <<<"$out"'
stub; ARC_STATS_PROJECTS="$t/quote" run --since 2026-11-23 --until 2026-11-23
ok "dates: an agent belongs to its first record's day; wall time to its last record" \
  'has "agent=aorder role=lead pr=- peak=1 final=1 turns=2 wall_min=10.0 mark_ready=-"'
stub; run --pr "$CANARY"
ok "A9: a bad argument is not echoed" '[[ $got == 64 ]] && ! grep -qF "$CANARY" <<<"$err"'

# ---------------------------------------------------------------- command substitutions (A4)
# Each form decides the result alone: PR 301 ties PR 302's two votes (lowest wins) only with both
# substitutions counted, and each excluded text would add a mark-ready call.
cat >"$t/subst.py" <<'PY'
T("s", "asubst", [
    user("2026-11-26T00:00:00Z"),
    asst("2026-11-26T00:01:00Z", "x1", (3, 0, 0),
         'head="$(scripts/wait-pr 301 --ready r1)"',
         'n="`scripts/mark-ready 301 r9`"; echo "$n"',
         "gh pr view 302; gh pr view 302 --json body",
         "echo '$(scripts/mark-ready 217 r1)' # $(scripts/mark-ready 219 r1)",
         "echo \"$(cat <<'EOF'\nscripts/mark-ready 218 r1 (see $(scripts/mark-ready 218 r2))\nEOF\n)\""),
], meta="implementer")
T("s2", "asubst2", [user("2026-11-26T00:00:00Z"),
                    asst("2026-11-26T00:01:00Z", "y1", (5, 0, 0), "scripts/mark-ready 301 $(cat .scratch/token)")])
T("s2", "asubst3", [user("2026-11-26T00:00:00Z"),
                    asst("2026-11-26T00:01:00Z", "z1", (6, 0, 0),
                         "head=$(cat <<'EOF' >.scratch/x\nscripts/mark-ready 218 r1\nEOF\nscripts/wait-pr 301 --ready r1\n)")])
T("s3", "asubst4", [user("2026-11-26T00:00:00Z"),
                    asst("2026-11-26T00:01:00Z", "w1", (7, 0, 0),
                         'out="$(echo ")" && scripts/mark-ready 501 r3)"',
                         'y="$( (cd /w && scripts/wait-pr 501) ; scripts/mark-ready 501 r4 )"')])
PY
gen "$t/subst" "$t/subst.py"
stub; ARC_STATS_PROJECTS="$t/subst" run --since 2026-11-20 --until 2026-11-27
ok "A4: invocations inside \$(...), backticks and assignments count; single quotes, comments and heredocs do not" \
  'has "agent=asubst role=implementer pr=301 peak=3 final=3 turns=1 wall_min=1.0 mark_ready=r9@3"'
ok "A4: an unresolved substitution as the token keeps the call: its PR counts, the token prints ?" \
  'has "agent=asubst2 role=unknown pr=301 peak=5 final=5 turns=1 wall_min=1.0 mark_ready=?@5"'
ok "A4: a heredoc inside a substitution is stripped once: the command after its delimiter counts" \
  'has "agent=asubst3 role=unknown pr=301 peak=6 final=6 turns=1 wall_min=1.0 mark_ready=-"'

ok "A4: a ) inside double quotes, and a ( ) group, inside \$(...) do not end it (R9)" \
  'has "agent=asubst4 role=unknown pr=501 peak=7 final=7 turns=1 wall_min=1.0 mark_ready=r3@7,r4@7"'

# ---------------------------------------------------------------- tokens, records, timestamps
# The mark-ready token rule reads the same table as mark-ready.test.sh and wait-pr.test.sh.
python3 -I - "$here/tokens.txt" >"$t/tok.py" <<'PY'
import sys
calls, want = [], []
for line in open(sys.argv[1]):
    v, _, tok = line.rstrip("\n").partition("\t")
    if v not in ("accept", "refuse") or tok == "(empty)":
        continue
    calls.append("scripts/mark-ready 401 %s" % tok)
    want.append(tok if v == "accept" else "?")
print("T('s', 'atok', [user('2026-11-21T00:00:00Z'), asst('2026-11-21T00:01:00Z', 'm', (5, 0, 0), *%r)])" % (calls,))
print("WANT = %r" % ",".join(w + "@5" for w in want))
PY
want_tok="$(python3 -I -c 'import sys; exec(open(sys.argv[1]).read().split("\n")[1]); print(WANT)' "$t/tok.py")"
cat >>"$t/tok.py" <<'PY'
T("s", "afirst", [{"type": "system", "timestamp": "2026-11-19T00:00:00Z"}, user("2026-11-21T00:30:00Z"),
                  asst("2026-11-21T00:40:00Z", "m", (1, 0, 0)), {"type": "system", "timestamp": "2026-11-21T09:00:00Z"}])
T("s", "aoffset", [user("2026-11-21T01:00:00+02:00"), asst("2026-11-21T01:05:00+02:00", "m", (1, 0, 0))])
T("s", "anlast", [user("2026-11-21T02:00:00Z"), asst("2026-11-21T02:03:00Z", "m", (2, 0, 0))], raw_tail="{broken\n")
PY
gen "$t/tok" "$t/tok.py"
stub; ARC_STATS_PROJECTS="$t/tok" run --since 2026-11-21 --until 2026-11-21
ok "A4: every token of tokens.txt: accepted ones print, refused ones (r1ab, r1A, ...) print ?" \
  '[[ -n "$want_tok" ]] && grep -q "?@5" <<<"$want_tok" && has "agent=atok role=unknown pr=401 peak=5 final=5 turns=1 wall_min=1.0 mark_ready=$want_tok"'
ok "A8: first record and wall time use user/assistant records only (system records ignored)" \
  'has "agent=afirst role=unknown pr=- peak=1 final=1 turns=1 wall_min=10.0 mark_ready=-"'
ok "dates: an offset timestamp is converted to UTC for the range" '! grep -q "agent=aoffset" <<<"$out"'
ok "A8: a non-JSON last line ending in a newline only warns" \
  '[[ $got == 0 ]] && has "agent=anlast role=unknown pr=- peak=2 final=2 turns=1 wall_min=3.0 mark_ready=-" && grep -q "warning: incomplete last line skipped in .*agent-anlast.jsonl" <<<"$err"'
stub; ARC_STATS_PROJECTS="$t/tok" run --since 2026-11-20 --until 2026-11-20
ok "dates: the offset agent belongs to its UTC day" 'grep -q "^agent=aoffset .* wall_min=5.0 " <<<"$out"'

# ---------------------------------------------------------------- markers, sources, triage, gate, code PRs
GATE() { printf '**gate-pr:** `scripts/gate %s` **%s** on head `%s`\n\n```\n[gate:%s] phase times, slowest first (total %s):\n```%s' "$1" "$2" "$3" "$1" "$4" "${5:-}"; }
HDR='| # | Source | Finding | Disposition |
|---|---|---|---|'
TRIAGE401="## Lead triage, round 1
\`\`\`cargo test\`\`\`
$HDR
| A1 | rust m1 | five | cells $CANARY | fix |
| A2 | security m1 | ok | defer |

later prose
| x | spec m9 | not the table | fix |
| # | Source | Finding | Disposition | Ref |
|---|---|---|---|---|
| B1 | codex b1 | other header | fix | x |
|#|Source|Finding|Disposition|
|---|---|---|---|
| B2 | codex b2 | spaced header | fix |

Example (literal):
\`\`\`markdown
$HDR
| E1 | rust m7 | example | fix |
\`\`\`
~~~
$HDR
| E2 | spec m8 | example | fix |
~~~"
{
  cm 2026-11-23T08:00:00Z "ready $A r1"
  cm 2026-11-23T08:01:00Z "ready $A draft"
  cm 2026-11-23T08:01:00Z "ready $A $FAKEKEY"
  cm 2026-11-23T08:01:00Z "ready $A r1 please"
  cm 2026-11-23T08:01:00Z "ready abc r2"
  cm 2026-11-23T08:01:00Z "ready ${A}a r2"
  cm 2026-11-23T08:01:00Z "ready $A r1ab"
  cm 2026-11-23T08:02:00Z "Some notes first
## reviewer-rust, PR #401"
  cm 2026-11-23T08:02:00Z "Re: the codex review above"
  cm 2026-11-23T08:02:00Z "I will post the lead triage later"
  cm 2026-11-23T08:02:00Z "Notes on the rust review"
  cm 2026-11-23T08:02:00Z "See gate-pr: below"
  cm 2026-11-23T08:02:00Z "## The spec review is late"
  cm 2026-11-23T08:02:00Z "## Rust very long quality review"
  cm 2026-11-23T08:02:00Z "Rust needs reviewers"
  cm 2026-11-23T08:07:00Z "**Spec review, round 1, PR #401 x**"
  cm 2026-11-23T09:00:00Z "ready $B r2"
  cm 2026-11-23T09:04:00Z "## Rust quality review: PR #401"
  cm 2026-11-23T09:05:00Z "## Spec review of $B (reviewer-spec)"
  cm 2026-11-23T10:00:00Z "ready $B r3"
  cm 2026-11-23T10:03:00Z "## Round-1 Rust review"
  cm 2026-11-23T10:06:00Z "Spec review"
  cm 2026-11-23T11:00:00Z "ready $B r4"
  cm 2026-11-23T11:02:00Z "## Rust review (reviewer-rust), PR #401"
  cm 2026-11-23T11:08:00Z "## Security review, PR #401"
  cm 2026-11-23T11:09:00Z "## tests-reviewer round 2"
  cm 2026-11-23T12:00:00Z "ready $B r5"
  cm 2026-11-23T12:01:00Z "## reviewer-rust · PR #401"
  cm 2026-11-23T12:03:00Z "## Test review round 3"
  cm 2026-11-23T12:03:30Z "## reviewer-tests, PR #401
$HDR
| T1 | tests m1 | in a reviewer report | fix |"
  cm 2026-11-23T12:04:00Z "## Codex review (gpt-6.2-astra, pr): pr-401"
  cm 2026-11-23T12:05:00Z "$TRIAGE401"
  cm 2026-11-23T12:06:00Z "$(GATE full FAILED "$B" 50.0s '
  tests PASSED before the failure')"
} | jq -s --arg h "$B" '{number: 401, state: "MERGED", mergedAt: "2026-11-23T13:00:00Z", headRefOid: $h, comments: .}' >"$t/pr-401.json"
cm 2026-11-24T10:00:00Z "$(GATE full PASSED "$A" 77.0s)" | jq -s --arg h "$A" '{number: 402, state: "OPEN", mergedAt: null, headRefOid: $h, comments: .}' >"$t/pr-402.json"
cm 2026-11-24T10:00:00Z "$(GATE docs PASSED "$A" 1.0s)" | jq -s --arg h "$A" '{number: 403, state: "MERGED", mergedAt: "2026-11-24T10:01:00Z", headRefOid: $h, comments: .}' >"$t/pr-403.json"
{ cm 2026-11-24T09:00:00Z "ready $A r1"; cm 2026-11-24T10:00:00Z "$(GATE docs PASSED "$A" 2.0s)"; } |
  jq -s --arg h "$A" '{number: 404, state: "MERGED", mergedAt: "2026-11-24T10:01:00Z", headRefOid: $h, comments: .}' >"$t/pr-404.json"
cm 2026-11-24T10:00:00Z "$(GATE full PASSED "$A" 600.0s)" | jq -s --arg h "$A" '{number: 405, state: "MERGED", mergedAt: "2026-11-24T10:30:00Z", headRefOid: $h, comments: .}' >"$t/pr-405.json"
stub; ARC_STATS_PROJECTS="$t/subst" run --pr 401 --pr 402 --pr 403 --pr 404 --pr 405
ok "A5: markers: whole body, exactly 40 hex, a token matching the pattern; a key-shaped token is no marker" \
  '[[ $got == 0 ]] && has "pr=401 markers=5 last_marker_to_merge_min=60.0 gate_s=- triage_rows_skipped=1 code=yes"'
ok "A5: first line only, starts-with rules; the bold **Spec review, ...** form alone in its window" \
  'has "pr=401 marker=1 token=r1 codex=- triage=- gate=- spec=7.0 tests=- rust=- security=-"'
ok "A5: <type> <word> review (Rust quality review) and <sha> (reviewer-spec) forms alone" \
  'has "pr=401 marker=2 token=r2 codex=- triage=- gate=- spec=5.0 tests=- rust=4.0 security=-"'
ok "A5: round-<n> form and a plain Spec review line alone" \
  'has "pr=401 marker=3 token=r3 codex=- triage=- gate=- spec=6.0 tests=- rust=3.0 security=-"'
ok "A5: (reviewer-rust), Security review and <type>-reviewer forms alone" \
  'has "pr=401 marker=4 token=r4 codex=- triage=- gate=- spec=- tests=9.0 rust=2.0 security=8.0"'
ok "A5: reviewer-<type>, Test review, codex, triage and gate forms" \
  'has "pr=401 marker=5 token=r5 codex=4.0 triage=5.0 gate=6.0 spec=- tests=3.0 rust=1.0 security=-"'
ok "A6: Lead-triage comments only, exact header, the table ends at a non-row, 5 cells skipped, fenced tables ignored" \
  'has "source=security raised=1 only=1 fix=0 dismiss=0 defer=1 other=0" && ! grep -q "^source=\(tests\|spec\|codex\|rust\|other\) " <<<"$out" && has "skipped_rows pr=401 count=1"'
ok "A5: gate_s only for a merged PR, and only from a first line that says PASSED" \
  'has "pr=402 markers=0 last_marker_to_merge_min=- gate_s=- triage_rows_skipped=0 code=no"'
ok "A7: a PR is a code PR by its [gate:full] merge gate, else by its markers" \
  'has "pr=403 markers=0 last_marker_to_merge_min=- gate_s=1.0 triage_rows_skipped=0 code=no" && has "pr=404 markers=1 last_marker_to_merge_min=61.0 gate_s=2.0 triage_rows_skipped=0 code=no" && has "pr=405 markers=0 last_marker_to_merge_min=- gate_s=600.0 triage_rows_skipped=0 code=yes"'
{ printf '**gate-pr:** `scripts/gate full` **PASSED** on head `%s`\n\nPhase times: (none recorded)' "$A" | jq -Rs --arg t 2026-11-24T10:00:00Z '{createdAt: $t, body: .}'; } |
  jq -s --arg h "$A" '{number: 406, state: "MERGED", mergedAt: "2026-11-24T10:30:00Z", headRefOid: $h, comments: .}' >"$t/pr-406.json"
stub; ARC_STATS_PROJECTS="$t/subst" run --pr 406
ok "A7: a PASSED full gate without a phase-times line still makes a code PR (level from its first line)" \
  'has "pr=406 markers=0 last_marker_to_merge_min=- gate_s=- triage_rows_skipped=0 code=yes"'
# R6: the merge gate is the last same-head PASSED comment posted at or before mergedAt (one at
# exactly mergedAt counts); an earlier pass and one posted after the merge do not.
{ cm 2026-11-24T09:00:00Z "$(GATE docs PASSED "$A" 500.0s)"; cm 2026-11-24T10:30:00Z "$(GATE full PASSED "$A" 600.0s)"
  cm 2026-11-24T11:00:00Z "$(GATE docs PASSED "$A" 1.0s)"; } |
  jq -s --arg h "$A" '{number: 407, state: "MERGED", mergedAt: "2026-11-24T10:30:00Z", headRefOid: $h, comments: .}' >"$t/pr-407.json"
# R10: no level in the first line: the level comes from the [gate:<level>] line.
{ printf '**gate-pr:** **PASSED** on head `%s`\n\n```\n[gate:full] phase times, slowest first (total 600.0s):\n```' "$A" | jq -Rs --arg t 2026-11-24T10:00:00Z '{createdAt: $t, body: .}'; } |
  jq -s --arg h "$A" '{number: 408, state: "MERGED", mergedAt: "2026-11-24T10:30:00Z", headRefOid: $h, comments: .}' >"$t/pr-408.json"
# The same with [gate:docs] and a marker: the level is read, not assumed full, and wins over the marker.
{ cm 2026-11-24T09:00:00Z "ready $A r1"
  printf '**gate-pr:** **PASSED** on head `%s`\n\n```\n[gate:docs] phase times, slowest first (total 1.0s):\n```' "$A" | jq -Rs --arg t 2026-11-24T10:00:00Z '{createdAt: $t, body: .}'; } |
  jq -s --arg h "$A" '{number: 410, state: "MERGED", mergedAt: "2026-11-24T10:30:00Z", headRefOid: $h, comments: .}' >"$t/pr-410.json"
# R8: fences close only on the same character, a run at least as long, with no info string; a
# fence ends a table; a longer run closes (the E3 fence closes with four). Each example table
# inside a fence would add a spec or codex row, and a fence left open would hide A2.
F3='```'; F4='````'; T3='~~~'
TRIAGE409="## Lead triage, round 1
$HDR
| A1 | security m1 | real row | fix |

A tilde fence holding a backtick line:
$T3
$F3
$HDR
| E1 | spec e1 | inside a tilde fence | fix |
$T3

$F4
$F3
$HDR
| E2 | spec e2 | inside a four-backtick fence | fix |
$F4

$F3
${F3}bash
$HDR
| E3 | spec e3 | an info string does not close | fix |
$F4

$HDR
| A2 | security m2 | before a fence | defer |
$F3
x
$F3
| A3 | codex c1 | after the fence, no header | fix |"
cm 2026-11-24T10:00:00Z "$TRIAGE409" | jq -s --arg h "$A" '{number: 409, state: "MERGED", mergedAt: "2026-11-24T10:30:00Z", headRefOid: $h, comments: .}' >"$t/pr-409.json"
stub; ARC_STATS_PROJECTS="$t/subst" run --pr 407 --pr 408 --pr 410
ok "A7: the merge gate is the last PASSED one posted at or before mergedAt (R6)" \
  'has "pr=407 markers=0 last_marker_to_merge_min=- gate_s=600.0 triage_rows_skipped=0 code=yes"'
ok "A7: level from the [gate:full] line when the first line names none (R10)" \
  'has "pr=408 markers=0 last_marker_to_merge_min=- gate_s=600.0 triage_rows_skipped=0 code=yes" && has "pr=410 markers=1 last_marker_to_merge_min=90.0 gate_s=1.0 triage_rows_skipped=0 code=no"'
stub; ARC_STATS_PROJECTS="$t/subst" run --pr 409
ok "A6: fences close only on the same character, at least as long, no info string; a fence ends a table (R8)" \
  '[[ $got == 0 ]] && has "source=security raised=2 only=2 fix=1 dismiss=0 defer=1 other=0" && ! grep -q "^source=\(spec\|codex\) " <<<"$out"'
stub; ARC_STATS_PROJECTS="$t/subst" run --pr 401 --pr 402 --pr 403 --pr 404 --pr 405
ok "A7: PR totals over the code PRs only, the others counted" \
  'has "prs=2 other_prs=3 markers_median=2.5 last_marker_to_merge_min_median=60.0 last_marker_to_merge_min_p75=60.0 gate_s_median=600.0"'

# ---------------------------------------------------------------- closed stdout (| head)
python3 -I - "$t/many" <<'PY'
import json, os, sys
d = os.path.join(sys.argv[1], "s", "subagents"); os.makedirs(d)
for i in range(3000):
    with open(os.path.join(d, "agent-a%04d.jsonl" % i), "w") as f:
        f.write(json.dumps({"type": "user", "timestamp": "2026-11-21T00:00:00Z"}) + "\n")
PY
stub; echo '[]' >"$STUB_DIR/prs.json"
set +e; first="$(cd "$t/cwd" && ARC_STATS_PROJECTS="$t/many" "$script" --since 2026-11-21 --until 2026-11-21 2>"$t/err" | head -1)"; set -e
out="$first"; err="$(cat "$t/err")"; printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
ok "a closed stdout (| head) ends quietly" '[[ "$first" == "== per agent ==" && -z "$err" ]]'
rm -rf "$t/many"

# ---------------------------------------------------------------- A12
stub; jq -n '[range(1000) | {number: (.+1), mergedAt: "2026-11-21T00:00:00Z"}]' >"$STUB_DIR/prs.json"
run --since 2026-11-20 --until 2026-11-27
ok "A12: a list that reaches the limit fails clearly, no table" '[[ $got != 0 ]] && no_table && grep -q "too large" <<<"$err"'

# ---------------------------------------------------------------- gh failures
stub; touch "$STUB_DIR/fail-pr"; run --pr 301
ok "A8: gh pr view failure names the PR, no table" '[[ $got != 0 ]] && no_table && grep -q "PR #301" <<<"$err"'
stub; printf 'HTTP 404: no comment "%s %s"\n' "$CANARY" "$FAKEKEY" >"$STUB_DIR/fail-pr"; run --pr 301
ok "A9: gh's own stderr is never printed; the error names the PR, gh's exit status and GH_REPO" \
  '[[ $got == 1 ]] && no_table && grep -q "PR #301" <<<"$err" && grep -q "exit 1" <<<"$err" && grep -q GH_REPO <<<"$err" && ! grep -qF "$CANARY" <<<"$err" && ! grep -q "HTTP 404" <<<"$err"'
stub; touch "$STUB_DIR/fail"; run --since 2026-11-20 --until 2026-11-27
ok "A8: gh pr list failure exits non-zero, no table" '[[ $got != 0 ]] && no_table'

# ---------------------------------------------------------------- A8 format drift
bad() { # bad <name> <records-python>: a projects dir with that one transcript
  rm -rf "$t/bad"; printf '%s\n' "$2" >"$t/bad.py"; gen "$t/bad" "$t/bad.py"; export ARC_STATS_PROJECTS="$t/bad"
}
stub
bad usage 'T("s", "ab1", [user("2026-11-21T00:00:00Z"), {"type": "assistant", "timestamp": "2026-11-21T00:01:00Z", "message": {"id": "x", "usage": {"input_tokens": 1, "cache_creation_input_tokens": 2}}}], meta="implementer")'
run --since 2026-11-20 --until 2026-11-27
ok "A8: usage missing cache_read_input_tokens: file, line, field; no table" \
  '[[ $got != 0 ]] && no_table && grep -qF "$t/bad/s/subagents/agent-ab1.jsonl" <<<"$err" && grep -q "line 2" <<<"$err" && grep -q cache_read_input_tokens <<<"$err"'
bad nocc 'T("s", "ab1c", [user("2026-11-21T00:00:00Z"), {"type": "assistant", "timestamp": "2026-11-21T00:01:00Z", "message": {"id": "x", "usage": {"input_tokens": 1, "cache_read_input_tokens": 2}}}])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: usage missing cache_creation_input_tokens names that field (no traceback)" \
  '[[ $got == 1 ]] && no_table && grep -q "agent-ab1c.jsonl: line 2: usage lacks field cache_creation_input_tokens" <<<"$err" && ! grep -q Traceback <<<"$err"'
bad nullusage 'T("s", "ab1n", [user("2026-11-21T00:00:00Z"), {"type": "assistant", "timestamp": "2026-11-21T00:01:00Z", "message": {"id": "x", "usage": None}}])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: usage: null is not an object" '[[ $got == 1 ]] && no_table && grep -q "agent-ab1n.jsonl: line 2: field usage is not an object" <<<"$err"'
bad nonjson 'T("s", "ab2", [user("2026-11-21T00:00:00Z"), "{not json " + C, asst("2026-11-21T00:01:00Z", "x", (1, 2, 3))])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: non-JSON middle line: file and line; no table" \
  '[[ $got != 0 ]] && no_table && grep -qF "agent-ab2.jsonl" <<<"$err" && grep -q "line 2" <<<"$err"'
bad nots 'T("s", "ab3", [user("2026-11-21T00:00:00Z"), asst(None, "x", (1, 2, 3))])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: assistant record without timestamp: file, line, field" \
  '[[ $got != 0 ]] && no_table && grep -qF "agent-ab3.jsonl" <<<"$err" && grep -q "line 2" <<<"$err" && grep -q timestamp <<<"$err"'
bad badts 'T("s", "ab4", [user("yesterday-ish")])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: unparseable timestamp fails" '[[ $got != 0 ]] && no_table && grep -q "line 1" <<<"$err" && grep -q timestamp <<<"$err"'
bad trunc 'T("s", "ab5", [blob(), user("2026-11-21T00:00:00Z"), asst("2026-11-21T00:01:00Z", "x", (1, 2, 3))], meta="implementer", raw_tail="{\"type\": \"assistant\", \"mess")'
run --since 2026-11-20 --until 2026-11-27
ok "A8: truncated last line only warns; timestamp-less blob does not fail" \
  '[[ $got == 0 ]] && has "agent=ab5 role=implementer pr=- peak=6 final=6 turns=1 wall_min=1.0 mark_ready=-" && grep -q "warning" <<<"$err" && grep -qF "agent-ab5.jsonl" <<<"$err"'
bad long 'T("s", "ab6", [user("2026-11-21T00:00:00Z"), {"type": "user", "timestamp": "2026-11-21T00:00:01Z", "pad": "x" * (16 * 1024 * 1024 + 10)}, asst("2026-11-21T00:01:00Z", "x", (1, 2, 3))])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: a line over 16 MiB is an error, not read further" '[[ $got != 0 ]] && no_table && grep -q "line 2" <<<"$err" && grep -q "16 MiB" <<<"$err"'
bad emptyusage 'T("s", "ab7", [user("2026-11-21T00:00:00Z"), {"type": "assistant", "timestamp": "2026-11-21T00:01:00Z", "message": {"id": "x", "usage": []}}])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: usage that is not an object fails" '[[ $got != 0 ]] && no_table && grep -q "line 2" <<<"$err" && grep -q usage <<<"$err"'
bad blank 'T("s", "ab8", [user("2026-11-21T00:00:00Z"), "   ", asst("2026-11-21T00:01:00Z", "x", (1, 2, 3))])'
run --since 2026-11-20 --until 2026-11-27
ok "A8: a blank middle line is not JSON" '[[ $got != 0 ]] && no_table && grep -q "line 2" <<<"$err"'
bad fifo 'T("s", "ab9", [user("2026-11-21T00:00:00Z")])'
mkfifo "$t/bad/s/subagents/agent-afifo.jsonl" "$t/bad/s/subagents/agent-ab9.meta.json"
(cd "$t/cwd" && exec "$script" --since 2026-11-20 --until 2026-11-27 >"$t/fifo.out" 2>"$t/fifo.err") & fpid=$!
for ((i = 0; i < 100; i++)); do kill -0 "$fpid" 2>/dev/null || break; sleep 0.1; done
if kill -0 "$fpid" 2>/dev/null; then kill -KILL "$fpid" 2>/dev/null; wait "$fpid" 2>/dev/null || true; out=""; err="hung"; got=999
else set +e; wait "$fpid"; got=$?; set -e; out="$(cat "$t/fifo.out")"; err="$(cat "$t/fifo.err")"; fi
ok "A8: a FIFO transcript or meta never hangs; the FIFO transcript is named" '[[ $got == 1 ]] && no_table && grep -qF "agent-afifo.jsonl" <<<"$err" && grep -q "regular file" <<<"$err"'
rm -rf "$t/bad"

# ---------------------------------------------------------------- transcript location by key
repo="$t/my.repo"
git -c init.defaultBranch=main init -q "$repo"
key="$(printf '%s' "$repo" | sed 's/[^A-Za-z0-9]/-/g')"
cfg="$t/config"
cat >"$t/loc.py" <<'PY'
T("s", "akey", [user("2026-11-21T00:00:00Z"), asst("2026-11-21T00:01:00Z", "x", (1, 0, 0))])
PY
gen "$cfg/projects/$key" "$t/loc.py"
sed -i.bak 's/akey/awt1/' "$t/loc.py"; gen "$cfg/projects/$key--claude-worktrees-agent-x" "$t/loc.py"
sed -i.bak 's/awt1/aother/' "$t/loc.py"; gen "$cfg/projects/$key-other" "$t/loc.py"
sed -i.bak 's/aother/aelse/' "$t/loc.py"; gen "$cfg/projects/-elsewhere" "$t/loc.py"
# The script's own checkout decides the key, not the current directory: a copy of the script in
# $repo finds $repo's transcripts from anywhere, and gh runs in that checkout; the real script run
# from inside $repo does not.
unset ARC_STATS_PROJECTS
mkdir -p "$repo/scripts" "$t/ghcwd"; cp "$script" "$repo/scripts/agent-stats"
printf '#!/usr/bin/env bash\npwd -P >>"$STUB_DIR/gh-cwd"\nexec "%s" "$@"\n' "$t/bin/gh" >"$t/ghcwd/gh"; chmod +x "$t/ghcwd/gh"
stub; set +e; out="$(cd "$t/cwd" && PATH="$t/ghcwd:$PATH" CLAUDE_CONFIG_DIR="$cfg" "$repo/scripts/agent-stats" --since 2026-11-20 --until 2026-11-27 2>"$t/err")"; got=$?; set -e; err="$(cat "$t/err")"
printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
ok "location: main key and its worktree keys only, from the script's checkout (not the cwd)" \
  '[[ $got == 0 ]] && grep -q "^agent=akey " <<<"$out" && grep -q "^agent=awt1 " <<<"$out" && ! grep -q "aother\|aelse" <<<"$out"'
ok "location: gh runs in the script's checkout" '[[ -s "$STUB_DIR/gh-cwd" ]] && ! grep -qvxF "$(cd "$repo" && pwd -P)" "$STUB_DIR/gh-cwd"'
# R7: with CDPATH=. a cd to a relative path prints the directory; the lookup must not take it.
stub; set +e; out="$(cd "$repo" && CDPATH=. CLAUDE_CONFIG_DIR="$cfg" scripts/agent-stats --since 2026-11-20 --until 2026-11-27 2>"$t/err")"; got=$?; set -e; err="$(cat "$t/err")"
printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
ok "location: CDPATH=. does not break the checkout lookup (R7)" '[[ $got == 0 ]] && grep -q "^agent=akey " <<<"$out"'
# A copy in a second git checkout (not the script under test, which may sit in a review copy
# with no .git), run from inside $repo: $repo's transcripts are not read (R11).
other="$t/other.repo"; git -c init.defaultBranch=main init -q "$other"
mkdir -p "$other/scripts"; cp "$script" "$other/scripts/agent-stats"
stub; set +e; out="$(cd "$repo" && CLAUDE_CONFIG_DIR="$cfg" "$other/scripts/agent-stats" --since 2026-11-20 --until 2026-11-27 2>"$t/err")"; got=$?; set -e; err="$(cat "$t/err")"
printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
ok "location: the cwd's checkout is not used" '[[ $got == 0 ]] && ! grep -q "akey\|awt1" <<<"$out"'
mkdir -p "$t/nogit/scripts"; cp "$script" "$t/nogit/scripts/agent-stats"
stub; set +e; out="$(cd "$repo" && CLAUDE_CONFIG_DIR="$cfg" "$t/nogit/scripts/agent-stats" --since 2026-11-20 --until 2026-11-27 2>"$t/err")"; got=$?; set -e; err="$(cat "$t/err")"
printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
ok "location: a script outside a git checkout says so and names ARC_STATS_PROJECTS" '[[ $got == 1 ]] && no_table && grep -q "not in a git checkout" <<<"$err" && grep -q ARC_STATS_PROJECTS <<<"$err"'
stub; set +e; out="$(mkdir -p "$repo/sub" && cd "$repo/sub" && CLAUDE_CONFIG_DIR="$cfg" ARC_STATS_PROJECTS="$cfg/projects/-elsewhere:$cfg/projects/$key-other" "$script" --since 2026-11-20 --until 2026-11-27 2>"$t/err")"; got=$?; set -e; err="$(cat "$t/err")"
printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
ok "location: ARC_STATS_PROJECTS replaces the set" \
  '[[ $got == 0 ]] && grep -q "^agent=aelse " <<<"$out" && grep -q "^agent=aother " <<<"$out" && ! grep -q "akey\|awt1" <<<"$out"'

# ---------------------------------------------------------------- usage and help
export ARC_STATS_PROJECTS="$P"
stub; run --help
help_has() { local w; for w in --since --until --pr --compare CLAUDE_CONFIG_DIR ARC_STATS_PROJECTS cache_read_input_tokens "Lead triage" "| # | Source | Finding | Disposition |" p75 "1000"; do grep -qF -- "$w" <<<"$out" || return 1; done; }
ok "A10: --help documents options, environment and definitions" '[[ $got == 0 ]] && help_has'
for args in "" "--since" "--since 2026-13-01" "--since 2026-11-20 --pr 3" "--pr x" "--compare 2026-11-01..2026-11-02" "--compare a..b c..d" "--until 2026-11-20" "--bogus"; do
  stub
  # shellcheck disable=SC2086 # split on purpose
  run $args
  ok "usage: '$args' -> 64, no gh call" '[[ $got == 64 ]] && [[ ! -s "$STUB_DIR/calls" ]] && no_table'
done

# ---------------------------------------------------------------- A9 privacy
ok "A9: no canary, key or other text in any stdout/stderr" \
  '! grep -qF "$CANARY" "$t/all-output" && ! grep -qF "$FAKEKEY" "$t/all-output" && ! grep -qE "thinking about|unrelated chat|broken row|payload|tool result|Brief " "$t/all-output"'
exit "$fail"
