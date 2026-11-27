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
  'has "pr=301 markers=3 last_marker_to_merge_min=120.0 gate_s=701.7 triage_rows_skipped=1"'
ok "A5: marker 1 (later reports, reports after the next marker not counted)" \
  'has "pr=301 marker=1 token=r1 codex=20.0 triage=30.0 gate=- spec=10.0 tests=- rust=5.0 security=-"'
ok "A5: marker 2 (<type>-reviewer, security review, failed gate on old head is still a gate report)" \
  'has "pr=301 marker=2 token=r2 codex=- triage=- gate=15.0 spec=- tests=9.0 rust=6.0 security=3.0"'
ok "A5: marker 3 (round-<n> and test review forms)" 'has "pr=301 marker=3 token=r3 codex=- triage=- gate=90.0 spec=- tests=30.0 rust=20.0 security=-"'
ok "A5: second PR (same-second report counts as 0.0; gate total only from the phase-times header)" 'has "pr=302 markers=1 last_marker_to_merge_min=180.0 gate_s=- triage_rows_skipped=0" && has "pr=302 marker=1 token=r1 codex=10.0 triage=- gate=120.0 spec=- tests=- rust=0.0 security=-"'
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
ok "A7: PR totals" 'has "prs=2 markers_median=2 last_marker_to_merge_min_median=150.0 last_marker_to_merge_min_p75=165.0 gate_s_median=701.7"'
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
  '[[ $got == 0 ]] && grep -q "^agent=aimpl1 " <<<"$out" && grep -q "^agent=arev1 " <<<"$out" && ! grep -q "aimpl2\|anometa" <<<"$out" && has "pr=999 markers=0 last_marker_to_merge_min=- gate_s=- triage_rows_skipped=0"'
ok "A2: --pr makes no gh pr list call" '! grep -q "^pr list" "$STUB_DIR/calls"'

# ---------------------------------------------------------------- empty range
stub; run --since 2030-01-01 --until 2030-01-02
ok "A7: no data prints -, never 0" \
  '[[ $got == 0 ]] && has "role=all agents=0 peak_median=- peak_p75=- peak_max=- turns_median=- wall_min_median=-" && has "prs=0 markers_median=- last_marker_to_merge_min_median=- last_marker_to_merge_min_p75=- gate_s_median=-"'

# ---------------------------------------------------------------- --compare
stub; run --compare 2026-11-20..2026-11-22 2026-11-23..2026-11-27
ok "A3: compare: exit 0, side by side with difference" \
  '[[ $got == 0 ]] && has "role.implementer.agents a=2 b=0 diff=-2" && has "role.all.peak_max a=51005 b=500 diff=-50505" && has "pr.markers_median a=- b=2 diff=-" && has "role.unknown.agents a=0 b=1 diff=1"'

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

# ---------------------------------------------------------------- A12
stub; jq -n '[range(1000) | {number: (.+1), mergedAt: "2026-11-21T00:00:00Z"}]' >"$STUB_DIR/prs.json"
run --since 2026-11-20 --until 2026-11-27
ok "A12: a list that reaches the limit fails clearly, no table" '[[ $got != 0 ]] && no_table && grep -q "too large" <<<"$err"'

# ---------------------------------------------------------------- gh failures
stub; touch "$STUB_DIR/fail-pr"; run --pr 301
ok "A8: gh pr view failure names the PR, no table" '[[ $got != 0 ]] && no_table && grep -q "PR #301" <<<"$err"'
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
unset ARC_STATS_PROJECTS
stub; set +e; out="$(cd "$repo" && CLAUDE_CONFIG_DIR="$cfg" "$script" --since 2026-11-20 --until 2026-11-27 2>"$t/err")"; got=$?; set -e; err="$(cat "$t/err")"
printf '%s\n%s\n' "$out" "$err" >>"$t/all-output"
ok "location: main key and its worktree keys only" \
  '[[ $got == 0 ]] && grep -q "^agent=akey " <<<"$out" && grep -q "^agent=awt1 " <<<"$out" && ! grep -q "aother\|aelse" <<<"$out"'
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
