#!/usr/bin/env bash
# gate-weight: 3
# Tests for scripts/lib/showcase_report.py's answer readers (slice M5/15b, D75 c and d): a hit's
# value recovered exactly from `arc serve`'s `answer <output> = <json>` line (C1, C2, Bounds), the
# fallback rule (D1), and the committed recording's verdicts (D1: variant 07's `90 km/h` matches
# `90`). Standard library only; nothing is run but the script's own functions.
# Run: scripts/tests/showcase-answers.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd -P)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'chmod -R u+rwx "$t" 2>/dev/null; rm -rf "$t"' EXIT
fails=0
fail() { echo "FAIL $*"; fails=$((fails + 1)); }
ok() { echo "ok   $*"; }
check() { local what="$1"; shift; if "$@"; then ok "$what"; else fail "$what"; fi; }

# --- C1, C2: the hit parser, one case per line of the table ------------------------------------
cases() {
  python3 -I -B - "$root/scripts/lib" <<'EOF'
import json, sys, time
sys.path.insert(0, sys.argv[1])
import showcase_report as s
CUT = s.CUT_MARKER

def esc(text):
    """arc serve's escaping (escape.rs push_escaped, without the cut): `\\` doubled, control
    characters (C0, DEL, C1) and U+200B/U+2028/U+2029 (format characters) as \\u{..}."""
    out = []
    for c in text:
        if c == "\\":
            out.append("\\\\")
        elif ord(c) < 32 or 127 <= ord(c) < 160 or c in "\u200b\u2028\u2029":
            out.append("\\u{%x}" % ord(c))
        else:
            out.append(c)
    return "".join(out)

def line(output, value):
    """`arc serve`'s hit stdout for `output` and the JSON value `value` (serde_json's compact
    form, non-ASCII kept)."""
    return "outcome hit\nanswer " + esc(output + " = " + json.dumps(value, ensure_ascii=False, separators=(",", ":"))) + "\ncoverage witnessed\n"

bad = []
def want(name, stdout, expected):
    got = s.answer_of(stdout)
    if got != ("hit", expected) or isinstance(got[1], s.Unread):
        bad.append(f"{name}: got {got!r}, want {expected!r}")

def unread(name, stdout, why):
    o, a = s.answer_of(stdout)
    if o != "hit" or not isinstance(a, s.Unread) or a.why != why:
        bad.append(f"{name}: got {(o, a)!r}, want Unread({why})")

want("number", line("total profit in dollars over the whole period", 437.5), "437.5")
want("integer", line("x", 680), "680")
want("' = ' in the description", line("a = b over c", 4), "4")
want("' = ' in a text value", line("result", "x = 4"), "x = 4")
want("' = ' in both", line("p = q", "x = 4 = y"), "x = 4 = y")
want("an escaped quote in the text", line("r", 'say "hi" = no'), 'say "hi" = no')
want("a backslash in the text", line("r", "a\\b = c\\"), "a\\b = c\\")
want("a backslash in the description", line("d\\ = e", 7), "7")
want("a control character in the text", line("r", "tab\there\nnew = line"), "tab\there\nnew = line")
want("a control character in the description", line("d\x01 = x", "v"), "v")
want("a format character in the text", line("r", "zero\u200bwidth"), "zero\u200bwidth")
want("non-ASCII text", line("r", "€5 = fünf"), "€5 = fünf")
want("a list", line("items", [1, "a = b", 2.5]), '[1,"a = b",2.5]')
want("a record", line("rec", {"k": "v = w", "n": 1}), '{"k":"v = w","n":1}')
want("an empty text value", line("r", ""), "")
want("text that looks like JSON", line("r", '"quoted" = 5'), '"quoted" = 5')
# an earlier split fails: the description ends in a JSON-looking token, then ` = `
want("an earlier split that is not one complete value", "outcome hit\nanswer n = 1 = 2\n", "2")
want("the first split's remainder is JSON plus text: the second wins", 'outcome hit\nanswer a = "b" = "c"\n', "c")
want("a description ending in a quote", line('say "x', "y = z"), "y = z")
unread("a cut line", "outcome hit\nanswer x = \"" + "a" * 1030 + CUT + "\n", "cut")
unread("a cut line whose prefix is complete JSON", "outcome hit\nanswer x = 4" + CUT + "\n", "cut")
unread("trailing text after the value", "outcome hit\nanswer x = 4 apples\n", "unparsed")
unread("no ' = ' at all", "outcome hit\nanswer 437.5\n", "unparsed")
unread("an invalid escape", "outcome hit\nanswer x = \"a\\qb\"\n", "unparsed")
unread("an escape of a surrogate", "outcome hit\nanswer x = \"\\u{d800}\"\n", "unparsed")
unread("an unescaped lone backslash at the end", "outcome hit\nanswer x = 4\\\n", "unparsed")
unread("NaN is not JSON arc serve prints", "outcome hit\nanswer x = NaN\n", "unparsed")
unread("a line over MAX_LINE_BYTES (not arc serve's)", "outcome hit\nanswer x = \"" + "a" * 1100 + "\"\n", "unparsed")
# fix r2 (tests m1-m3, Codex M5, Codex B5, Codex M3)
body = 'x = "' + "a" * (s.MAX_LINE_BYTES - 6) + '"'  # exactly 1024 escaped bytes, uncut
want("exactly MAX_LINE_BYTES", "outcome hit\nanswer " + body + "\n", "a" * (s.MAX_LINE_BYTES - 6))
want("overlapping splits (description ends in ' =')", "outcome hit\nanswer x = = 5\n", "5")
unread("an escape above U+10FFFF", 'outcome hit\nanswer x = "\\u{110000}"\n', "unparsed")
unread("an escaped delimiter is not a delimiter", "outcome hit\nanswer x\\u{20}=\\u{20}4\n", "unparsed")
unread("a hit without its answer line", "outcome hit\ncoverage witnessed\n", "missing")
want('a decoded "none" is the answer', 'outcome hit\nanswer x = "none"\n', "none")
if s.answer_of("outcome fallback reason=below-threshold\nanswer none\n")[1] != "none":
    bad.append("a fallback without an answer keeps the sentinel none")
# a decode too deep for the pure-Python scanner (an interpreter without the C speedups) is a
# rejected split, not a RecursionError out of the parser
import json.scanner
fast = s.JSON.scan_once
s.JSON.scan_once = json.scanner.py_make_scanner(s.JSON)
try:
    want("a too-deep split is skipped, the next one wins", "outcome hit\nanswer x = " + "[" * 900 + " = 5\n", "5")
    unread("a too-deep value is unparsed", "outcome hit\nanswer x = " + "[" * 900 + "\n", "unparsed")
except RecursionError:
    bad.append("RecursionError escaped the hit parser")
finally:
    s.JSON.scan_once = fast
# a fallback's line is returned as printed (its rule is fallback_matches)
if s.answer_of("outcome fallback reason=below-threshold\nanswer 90 km/h\n") != ("fallback reason=below-threshold", "90 km/h"):
    bad.append("a fallback's answer is its line as printed")
if s.answer_of("answer 437.5\n") != ("none", "437.5"):
    bad.append("arc solve's answer line (no outcome) is returned as printed")

# C2: an unread value never matches, even against its own text
u = s.answer_of("outcome hit\nanswer x = 4" + CUT + "\n")[1]
if not str(u).startswith("[cut] "):
    bad.append(f"the cut answer is shown as cut: {u!r}")

import sweep_report
if sweep_report.verdict(u, "4") != "unparsed" or sweep_report.verdict(u, None) != "unparsed":
    bad.append("the sweep's verdict on a cut hit is unparsed")
# Bounds: a 1 MiB line of ` = ` finishes quickly
for body in (" = " * ((1 << 20) // 3), "x" + " = 1" * ((1 << 20) // 4), '"' + " = " * 340,
             ' = "' + "a = " * 250):
    t0 = time.monotonic()
    o, a = s.answer_of("outcome hit\nanswer " + body + "\n")
    took = time.monotonic() - t0
    if not isinstance(a, s.Unread) or took > 1.0:
        bad.append(f"a hostile line of {len(body)} bytes: {type(a).__name__} in {took:.2f}s")

for b in bad:
    print(b)
sys.exit(1 if bad else 0)
EOF
}
check "C1/C2 hit lines: the value after the leftmost complete-JSON split, unescaped; cut and unparsed lines unread; bounded" cases

# --- D1: the fallback rule ------------------------------------------------------------------------
fallback() {
  python3 -I -B - "$root/scripts/lib" <<'EOF'
import sys
sys.path.insert(0, sys.argv[1])
import showcase_report as s
CUT = s.CUT_MARKER
bad = []
for a in ("90 km/h", "90", "90.0 km/h", "$90", "90 km per hour", "90 dollars", "€90", "90%", "90.00", "90 km/h ",
          "90 Km/H"):
    if not s.fallback_matches(a, "90"):
        bad.append(f"{a!r} should match 90")
for a in ("900 km/h", "90.5 km/h", "-90", "95 km/h", "about 90 km/h", "90 km/h or 95 km/h", "90 km/h" + CUT,
          "ninety", "", "none", "90 km per hour exactly", "90 / h", "90  km/h", "90km/h", "90 km/h.", "+90",
          "1e2", "90 €", "$-90", "90\\\\ km"):
    if s.fallback_matches(a, "90"):
        bad.append(f"{a!r} should not match 90")
if not s.fallback_matches("-12.5 dollars", "-12.50") or not s.fallback_matches("-$12.5", "-12.5"):
    bad.append("a negative expectation by decimal compare")
if s.fallback_matches("90 km/h", "km/h"):
    bad.append("a non-number expectation is compared as before (byte for byte)")
if not s.fallback_matches("blue", "blue") or s.fallback_matches("blue" + CUT, "blue" + CUT):
    bad.append("a non-number expectation: equal lines match, a cut line never")
# Codex r2 #5: an S answer line longer than arc solve's 1024-byte cut is unparsed, never decoded
if not isinstance(s.printed_text("\\u{9}" * 205 + "4"), s.Unread) or s.printed_text("a\\\\b") != "a\\b":
    bad.append("printed_text: an overlong line is unread; an uncut one is decoded")
# Codex r2 #4: cargo output over the cap is refused (an arc record past a cut could be a second one)
import io
s.CARGO_MESSAGES_CAP = 16
if s.read_cargo_stream(io.BytesIO(b"x" * 17)) is not None or s.read_cargo_stream(io.BytesIO(b"x" * 16)) != "x" * 16:
    bad.append("read_cargo_stream: over the cap is None, at the cap is read")
# fix r2 (tests m4): an invalid escape is a mismatch, not a crash
if s.fallback_matches("90 km\\q", "90"):
    bad.append("a fallback line with an invalid escape is a mismatch")
# fix r2 (rust m1, Codex M4): an overlong line is a mismatch, and the unit match is linear
import time
for name, f in (("a 1 MiB fallback line", lambda: s.fallback_matches("90 " + "a" * (1 << 20) + "1", "90")),
                ("the unit pattern on a 200 KB word", lambda: s.FALLBACK_RE.match("90 " + "a" * 200000 + "1"))):
    t0 = time.monotonic()
    r = f()
    if r or time.monotonic() - t0 > 1.0:
        bad.append(f"{name}: {r!r} in {time.monotonic() - t0:.2f}s")
if s.fallback_matches("90 " + "a" * 1100, "90"):
    bad.append("a fallback line over MAX_LINE_BYTES is a mismatch")
# same_answer (the hit comparison) is unchanged: no unit, no currency
if s.same_answer("90 km/h", "90") or s.same_answer("$90", "90") or not s.same_answer("680.0", "680"):
    bad.append("same_answer changed")
for b in bad:
    print(b)
sys.exit(1 if bad else 0)
EOF
}
check "D1 fallback answers: a plain decimal with at most a unit of 1-3 words matches; anything else does not" fallback

# --- D1 on the committed recording, through the script's own summary ------------------------------
mkdir -p "$t/rec"
cp -R "$root/crates/arc-cli/tests/fixtures/mvp/run" "$t/rec/run"
mkdir "$t/rec/run/inputs"
cp "$root/demo/showcase/variants.tsv" "$t/rec/run/inputs/"
# The recording keeps no serve stderr (the trace): an `equivalence` span close line where
# variants.tsv's path says equivalence, else an empty stderr (path_of's fast / -).
eq='2026-11-27T00:00:00Z  INFO serve:equivalence{verdict=same ms=1}: arc_serve::flow: close time.busy=1.00ms'
while IFS=$'\t' read -r id _ _ _ path _; do
  [[ "$id" == id ]] && continue
  for d in "$t/rec/run/steps/"*-serve-"$id"; do
    if [[ "$path" == equivalence ]]; then printf '%s\n' "$eq" >"$d/stderr"; else : >"$d/stderr"; fi
  done
done <"$root/demo/showcase/variants.tsv"
chmod -R go-w "$t/rec" && chmod 700 "$t/rec/run"
python3 -I -B "$root/scripts/lib/showcase_report.py" summary "$t/rec/run" >"$t/summary" 2>&1 || true
check "D1 the committed recording's summary: seven variants, no mismatch, 07 shows 90 km/h" bash -c '
  [[ "$(grep -c "^variant " "$1")" == 7 ]] && ! grep -q mismatch "$1" &&
  grep -qx "variant 07 unrelated: expected fallback reason=below-threshold, got fallback reason=below-threshold, answer 90 km/h" "$1"' _ "$t/summary"
# C2 in the summary: a cut hit is shown as cut and is a mismatch, even when its prefix is the answer
printf 'outcome hit\nanswer total profit = 437.5\xe2\x80\xa6[cut]\n' >"$t/rec/run/steps/05-serve-01/stdout"
python3 -I -B "$root/scripts/lib/showcase_report.py" summary "$t/rec/run" >"$t/summary" 2>&1 || true
check "C2 a cut hit line in the summary: shown as cut, a mismatch" \
  grep -q '^variant 01 same: .*answer \[cut\] total profit = 437.5.*\[cut\] mismatch (answer line cut; expected answer 437.5)$' "$t/summary"

# Codex r2 #6: a solve step whose stdout has no answer line (here a hit-shaped one) writes no golden
printf 'outcome hit\ncoverage witnessed\n' >"$t/rec/run/steps/05-serve-01/stdout"
rm -f "$t/rec/run/inputs/golden.txt"
rc=0; python3 -I -B "$root/scripts/lib/showcase_report.py" s-golden "$t/rec/run" 05-serve-01 >/dev/null 2>&1 || rc=$?
check "r2 s-golden refuses an answer that is missing (exit 1, no golden.txt)" test "$rc" = 1 -a ! -e "$t/rec/run/inputs/golden.txt"
printf '[missing] (no answer line)' >"$t/rec/run/inputs/golden.txt"
rc=0; python3 -I -B "$root/scripts/lib/showcase_report.py" s-golden-check "$t/rec/run" 05-serve-01 >/dev/null 2>&1 || rc=$?
check "r2 s-golden-check rejects the missing-answer placeholder" test "$rc" = 1

# --- fix r3 (fix round 2): terminal_safe, cargo_executable, json_value, printed_text ------------
r3() {
  python3 -I -B - "$root/scripts/lib" <<'EOF'
import json, sys
sys.path.insert(0, sys.argv[1])
import showcase_report as s
bad = []
# row 8 (tests m1, reviewer-tests killers2): every class terminal_safe escapes, one case each
for c in (chr(0x7f), chr(0x85), chr(0x2028), chr(0x2029), chr(0x202e), chr(0xfeff), chr(0x1b), chr(0xa)):
    got = s.terminal_safe("a" + c + "b")
    if got != "a" + chr(92) + "u{%x}b" % ord(c):
        bad.append(f"terminal_safe U+{ord(c):04X}: {got!r}")
# row 8 (tests n2): a backslash is shown doubled, so the text `\u{1b}` never reads as an escaped ESC
if s.terminal_safe("x" + chr(92) + "u{1b}") != "x" + chr(92) * 2 + "u{1b}":
    bad.append("terminal_safe leaves a backslash single: " + repr(s.terminal_safe("x" + chr(92) + "u{1b}")))
if s.terminal_safe("x" + chr(92) + "u{1b}") == s.terminal_safe("x" + chr(0x1b)):
    bad.append("terminal_safe shows the text \\u{1b} as it shows ESC")
# row 9 (tests m2): only one absolute executable of the bin target arc
def msg(name, kind, exe, ascii=True):
    return json.dumps(dict(reason="compiler-artifact", target=dict(name=name, kind=kind), executable=exe),
                      ensure_ascii=ascii)
P = "/x/y/release/arc"
if s.cargo_executable(msg("arc", ["bin"], P) + "\n" + msg("arc", ["bin"], P + "2")) is not None:
    bad.append("cargo_executable accepts two different arc executables")
if s.cargo_executable(msg("arc", ["example"], P)) is not None:
    bad.append("cargo_executable accepts a non-bin target named arc")
if s.cargo_executable(msg("arc", ["bin"], P.lstrip("/"))) is not None:
    bad.append("cargo_executable accepts a relative executable")
if s.cargo_executable(msg("arc", ["bin"], P)) != P:
    bad.append("cargo_executable misses the one arc executable")
# row 4 (Codex r2 M3): records split on \n only; U+2028 (and U+0085) are valid inside a JSON path
U = "/x/a" + chr(0x2028) + "b" + chr(0x85) + "c/release/arc"
got = s.cargo_executable(msg("arc_cli", ["lib"], None) + "\n" + msg("arc", ["bin"], U, ascii=False) + "\n")
if got != U:
    bad.append(f"cargo_executable with U+2028 in the path: {got!r}")
# row 5 (Codex r2 M4): a deeply nested non-object line is skipped, the artifact after it read
deep = '{"a":' * 1000000 + "1" + "}" * 1000000
try:
    got = s.cargo_executable("[" * 1000000 + "]" * 1000000 + "\n" + msg("arc", ["bin"], P) + "\n")
    if got != P:
        bad.append(f"cargo_executable after a deeply nested array line: {got!r}")
except RecursionError:
    bad.append("RecursionError escaped cargo_executable (array line)")
# Codex r3 #1: an object line that does not decode (too deep) could be a second arc record:
# ambiguous, None; so is a second arc record whose extra field is nested too deeply
second = msg("arc", ["bin"], P + "2")[:-1] + ', "x": ' + "[" * 1000000 + "]" * 1000000 + "}"
for name, text in (("a deep object line", msg("arc", ["bin"], P) + "\n" + deep + "\n"),
                   ("a second arc record with a deep field", msg("arc", ["bin"], P) + "\n" + second + "\n"),
                   ("a broken object line", msg("arc", ["bin"], P) + '\n{"reason": "compiler-artifact", \n')):
    try:
        got = s.cargo_executable(text)
        if got is not None:
            bad.append(f"cargo_executable ignores {name}: {got!r}")
    except RecursionError:
        bad.append(f"RecursionError escaped cargo_executable ({name})")
# the shared helper: a ValueError for deep nesting, the value otherwise
try:
    s.json_value(deep)
    bad.append("json_value decoded a value nested 1,000,000 deep")
except ValueError:
    pass
except RecursionError:
    bad.append("RecursionError escaped json_value")
if s.json_value('{"a": [1]}') != {"a": [1]} or s.json_value('"x" 1', decoder=s.JSON) != ("x", 3):
    bad.append("json_value changed a plain decode")
# row 3 (Codex r2 M2): a missing answer stays Unread through printed_text
_, a = s.answer_of("outcome hit\ncoverage witnessed\n")
p = s.printed_text(a)
if not isinstance(p, s.Unread) or p.why != "missing":
    bad.append(f"printed_text turned a missing answer into text: {p!r}")
for b in bad:
    print("FAIL", b)
sys.exit(1 if bad else 0)
EOF
}
check "r3 terminal_safe escapes DEL, C1, U+2028/9, Cf and doubles \\; cargo_executable: one absolute bin arc, \\n records, deep lines skipped; json_value; a missing S answer stays unread" r3

if ((fails)); then echo "showcase-answers.test.sh: $fails failure(s)"; exit 1; fi
echo "showcase-answers.test.sh: all passed"
