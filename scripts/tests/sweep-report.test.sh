#!/usr/bin/env bash
# gate-weight: 4
# Tests for scripts/lib/sweep_report.py (slice M5/12 B5, B6a, B4e's ledger reader) on synthesized
# sweep directories (scripts/tests/sweep-report/fixture.py): every B5c verdict, the excluded
# counts, two sweeps merged and a seed finished in both refused, the B5d rates with their
# denominators, B5e's quartiles and below-min_score counts, B5f's escaping, a malformed seed
# marked unknown, the ledger (settled, released, open, a trailing partial line, an invalid line,
# the 64 MiB cap, macOS and Linux locations) and the worst-case cost (B6a). Nothing runs arc and
# nothing is sent; every run is under `env -i` with a throwaway HOME.
# Run: scripts/tests/sweep-report.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd -P)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
fails=0
fail() { echo "FAIL $*"; fails=$((fails + 1)); }
ok() { echo "ok   $*"; }
lib="$root/scripts/lib/sweep_report.py"
had_pycache=0; [[ ! -e "$root/scripts/lib/__pycache__" ]] || had_pycache=1
home="$t/home"
mkdir -p "$home" "$t/fx"
rep() { env -i PATH="/usr/bin:/bin" HOME="$home" XDG_STATE_HOME="$home/.local/state" python3 -I "$lib" "$@"; }
python3 -I "$here/sweep-report/fixture.py" "$t/fx" "$home"
case "$(uname -s)" in Darwin) ledger="$home/Library/Application Support/reasoning-cache/ledger.jsonl" ;;
  *) ledger="$home/.local/state/reasoning-cache/ledger.jsonl" ;; esac
good_ledger="$t/ledger.good"
cp "$ledger" "$good_ledger"
complete="$t/ledger.complete" # without the trailing partial line
sed '$d' "$good_ledger" >"$complete"

# asserts OUT_DIR CHECKS: runs the python CHECKS on OUT_DIR/summary.json (as `s`) and
# OUT_DIR/summary.md (as `md`); each `check(name, cond)` prints ok/FAIL. CHECKS is python source
# the shell never expands.
cat >"$t/prelude.py" <<'EOF'
import json, sys
out, home = sys.argv[1], sys.argv[2]
s = json.load(open(out + "/summary.json"))
md = open(out + "/summary.md", encoding="utf-8").read()
seeds = {x["name"]: x for x in s["seeds"]}
def v(seed, vid): return {x["id"]: x for x in seeds[seed]["variants"]}[vid]
def rate(r): return (r["num"], r["den"])
def check(name, cond):
    print(("ok   " if cond else "FAIL ") + name)
EOF
asserts() {
  { cat "$t/prelude.py"; printf '%s\n' "$2"; } >"$t/asserts.py"
  python3 -I "$t/asserts.py" "$1" "$home" >"$t/asserts.out" 2>&1 || fail "the assertion script crashed for $1"
  cat "$t/asserts.out"
  fails=$((fails + $(grep -c '^FAIL' "$t/asserts.out" || true)))
}

# --- one live sweep with a readable ledger -------------------------------------------------------
if rep report --out "$t/r1" "$t/fx/a" >"$t/r1.out" 2>&1; then ok "report writes the summary of sweep a"; else
  fail "report on sweep a:"; sed 's/^/     /' "$t/r1.out"; fi
asserts "$t/r1" '
check("B5c correct: a hit equal to the reused seed answer (same variant)", v("alpha","01")["verdict"] == "correct" and v("alpha","01")["s_answer"] == "437.5")
check("B5c correct: 680 against S 680.0 (decimal compare)", v("alpha","02")["verdict"] == "correct")
check("B5c rounding: 437.4999 against S 437.5", v("alpha","03")["verdict"] == "rounding")
check("B5c wrong: 181.5 against S 190", v("alpha","04")["verdict"] == "wrong")
check("B5c S: a fallback", v("alpha","05")["verdict"] == "S" and v("alpha","07")["verdict"] == "S")
check("B5c S: a fallback shows its answer as the S answer", v("alpha","05")["s_answer"] == "437.5")
check("B5c unparsed: S answered $587.50", v("alpha","06")["verdict"] == "unparsed")
check("B5c unknown: S said none for the seed (reused by the same variant)", v("beta","01")["verdict"] == "unknown")
check("B5c unknown: the variant solve failed", v("beta","02")["verdict"] == "unknown")
check("B5c unknown: no variant solve at all", v("beta","04")["verdict"] == "unknown")
check("B5c correct: a variant solve on the subject variant", v("beta","05")["verdict"] == "correct")
check("B5c error: a serve that exited 1", v("beta","03")["outcome"] == "error" and v("beta","03")["verdict"] is None)
check("B5c outcomes: hit fast and fallback with the reason", v("alpha","01")["outcome"] == "hit fast" and v("alpha","05")["outcome"] == "fallback not-equivalent")
check("B5c path: an equivalence span close line in the serve stderr is hit equivalence (10b2 path_of)", v("alpha","03")["outcome"] == "hit equivalence" and v("alpha","02")["outcome"] == "hit fast")
check("B5c path: an equivalence span in a fallback leaves it a fallback", v("alpha","07")["outcome"] == "fallback below-threshold")
check("B5c IS1 best score", v("alpha","04")["best"] == "0.88")
tot = s["totals"]
check("B5d served count", tot["served"] == 13)
check("B5d excluded: the error variant", tot["excluded"]["error"] == 1)
check("B5d excluded seeds by state", tot["excluded"]["seeds"] == {"build failed": 1, "calibration refused": 1, "not run": 1, "unknown": 1})
check("B5d excluded variants by state", tot["excluded"]["variants"] == {"build failed": 7, "calibration refused": 7})
check("B5d hit rate 8 / 9", rate(tot["hit_rate"]) == (8, 9))
check("B5d hit rate per kind", {k: rate(r) for k, r in tot["hit_rate_by_kind"].items()} == {"same": (2, 2), "new numbers": (2, 2), "reworded": (1, 1), "both": (2, 2), "subject": (1, 2)})
check("B5d wrong-hit rate 1 / 10", rate(tot["wrong_hit_rate"]) == (1, 10))
check("B5d beside: rounding 1, unparsed 1, unknown 3", tot["beside"] == {"rounding": 1, "unparsed": 1, "unknown": 3})
check("B5d unparsed listed", [(x["seed"], x["id"]) for x in tot["unparsed"]] == [("alpha", "06")])
check("B5d hits on near miss and unrelated listed", [(x["seed"], x["id"]) for x in tot["unexpected_hits"]] == [("alpha", "06"), ("beta", "07")])
check("B5d false-fallback rate 1 / 9", rate(tot["false_fallback_rate"]) == (1, 9))
check("B5d fallback reasons", tot["fallback_reasons"] == {"not-equivalent": 1})
c = tot["cost"]
check("B4e/B5d total spend from the ledger (settled, released 0, open at estimate; other runs not counted)", c["total"] == "2.446300")
check("B4e open reservations flagged", c["open"] == 1 and seeds["alpha"]["cost"]["open"] == 1)
check("B5b cost split of alpha", {k: seeds["alpha"]["cost"][k] for k in ("solve", "build", "serves", "variant_solves", "total")} == {"solve": "0.008000", "build": "0.150000", "serves": "0.018300", "variant_solves": "0.017000", "total": "0.193300"})
check("B5d per build mean, min, max", c["per_build"] == {"count": 4, "mean": "0.592500", "min": "0.100000", "max": "2.000000"})
check("B5d per serve means", c["per_serve"] == {"hit": {"count": 10, "mean": "0.001430"}, "fallback": {"count": 3, "mean": "0.003333"}})
check("B5d variant solves total", c["variant_solves"] == "0.025000")
check("B5d cost per seed", c["per_seed"] == {"alpha": "0.193300", "beta": "0.141000", "gamma": "2.007000", "delta": "0.105000"})
check("B5c per-variant serve and solve cost", v("alpha","06")["cost"] == "0.003000" and v("alpha","06")["solve_cost"] == "0.005000")
check("cost source is the ledger", s["sweeps"][0]["cost_source"] == "ledger")
b = seeds["alpha"]["build"]
check("B5b build passed, attempts 2", b["result"] == "passed" and b["attempts"] == 2)
check("B5b functions and tries per function", [(f["attempt"], f["outcome"], f["tries"]) for f in b["functions"]] == [(1, "failed", 3), (2, "accepted", 1), (2, "accepted", 2), (2, "accepted", 1)])
check("B5b root validation per attempt", b["roots"] == [{"attempt": 1, "result": None, "stage": None}, {"attempt": 2, "result": "passed", "stage": "at stage 2 round 1"}])
check("B5b a failed build and its reason", seeds["gamma"]["build"]["result"] == "failed (exit 1)" and seeds["gamma"]["build"]["roots"][0]["result"] == "failed" and seeds["gamma"]["reason"].startswith("refused by the run cap (see ~/runs/x"))
cal = seeds["alpha"]["calibration"]
check("B5b calibrated min_score and dev scores per label", cal["min_score"] == "0.635" and cal["pass"] == ["0.91", "0.85"] and cal["miss"] == ["0.3", "0.42"])
sc = s["scores"]
check("B5e match class: count, min, quartiles, max", {k: sc["match"][k] for k in ("count", "min", "q1", "median", "q3", "max")} == {"count": 9, "min": "0.4", "q1": "0.9", "median": "0.92", "q3": "0.97", "max": "1"})
check("B5e match class sorted list", sc["match"]["sorted"] == ["0.4", "0.88", "0.9", "0.9", "0.92", "0.95", "0.97", "1", "1"])
check("B5e interpolated quartiles (near miss)", (sc["near miss"]["q1"], sc["near miss"]["median"], sc["near miss"]["q3"]) == ("0.525", "0.55", "0.575"))
check("B5e dev pass quartiles", (sc["dev pass"]["q1"], sc["dev pass"]["median"], sc["dev pass"]["q3"]) == ("0.775", "0.825", "0.865"))
check("B5e below their own seed min_score", [sc[k]["below_min_score"] for k in ("match", "near miss", "unrelated", "dev pass", "dev miss")] == [1, 1, 1, 0, 4])
check("B5e a refused calibration: its two scores in their own list, not in dev", sc["refused"] == [{"seed": "delta", "lowest_pass": "0.41", "highest_miss": "0.52"}] and sc["dev pass"]["count"] == 4)
check("B5f a malformed run.json marks the seed unknown, the summary still written", seeds["eps"]["unknown"] is not None and "eps" in md)
check("B5f no raw control character in summary.md", not any(ord(ch) < 32 and ch != "\n" for ch in md) and "\x1b" not in md)
rows = [l for l in md.split("\n") if "58\\|7" in l and not l.startswith("- ")]
check("B5f a newline inside an answer does not break the table row", len(rows) == 1 and rows[0].startswith("| 06 |") and rows[0].endswith("|") and "\\[cut\\]" in rows[0])
check("B5f answer: pipe and backtick escaped", "58\\|7\\`.5" in md)
check("B5f function name: pipe and backtick escaped", "pro\\|fit\\`" in md)
check("B5f long answer cut at 120 with a marker", "y" * 121 not in md and "\\[cut\\]" in md)
check("B5f the HOME path is rewritten", home not in md and "~/runs/x" in md and home not in json.dumps(s))
check("B5f summary.json keeps the string as a JSON string (control replaced, cut)", v("alpha","06")["answer"].startswith("58|7`.5�[2J�X") and len(v("alpha","06")["answer"]) <= 130)
check("B5 summary.md names the rates with their denominators", "8 / 9" in md and "1 / 10" in md)
'

# --- M5/13c C2: T's differences on equivalence fallbacks ------------------------------------------
if rep report --out "$t/re" "$t/fx/e" >"$t/re.out" 2>&1; then ok "report writes the summary of sweep e"; else
  fail "report on sweep e:"; sed 's/^/     /' "$t/re.out"; fi
asserts "$t/re" '
check("C2 summary.json: an equivalence-uncertain fallback carries T differences as a list, cleaned, not cut at the cell width", v("iota","02")["differences"] == ["", "uses `x` | y &#x202E;", "see ~/notes �[2J*bold*", "q" * 600, "r" * 1600 + " [cut]"])
check("C2 summary.json: at most 8 differences; lines past 8 count as omitted", v("iota","03")["differences"] == [f"d{i}" + "w" * 78 for i in range(8)] and v("iota","03")["differences_omitted"] == 4)
check("C2 summary.json: an equivalence fallback that printed none is an empty list; a count of 7 digits is ignored", v("iota","04")["differences"] == [] and v("iota","04")["differences_omitted"] == 0)
check("C2 summary.json: hits and other reasons carry none (null)", all(v("iota", i)["differences"] is None for i in ("01", "05", "06", "07")))
rows = {l.split(" | ")[0][2:]: l for l in md.split("\n") if l.startswith("| 0")}
check("C2 a new last column in the seed table", "| verdict | serve cost | solve cost | T\x27s differences |" in md)
cell2 = rows["02"].rsplit(" | ", 1)[1]
check("C2 the cell joins with / and escapes Markdown (backtick, pipe, star, ampersand) and the HOME path", cell2.startswith("(empty) / uses \\`x\\` \\| y \\&#x202E; / see ~/notes �\\[2J\\*bold\\* / qqq"))
check("C2 the cell is cut at 512 characters (7 escapes added) with a visible mark", cell2.endswith("q \\[cut\\] |") and len(cell2) == len("x" * 519 + " \\[cut\\] |"))
joined3 = " / ".join(f"d{i}" + "w" * 78 for i in range(8))
check("C2 a cell over both limits keeps the omitted count: the text is cut to leave it room", rows["03"].endswith("| " + joined3[:512 - len(" / 4 more omitted")] + " \\[cut\\] / 4 more omitted |"))
check("C2 none printed on an equivalence fallback without difference lines", rows["04"].endswith("| none printed |"))
check("C2 - on hits and other fallback reasons", all(rows[i].endswith(" | - |") for i in ("01", "05", "06", "07")))
check("C2 no difference of another reason leaks into the summary", "not shown" not in md and "not shown" not in json.dumps(s))
check("C2 no raw control character in summary.md", "\x1b" not in md)
'
# an old stdout (no difference lines) still reports: sweep a's not-equivalent rows read "none printed"
asserts "$t/r1" '
check("C2 a stdout from before 13c reads as none printed", v("alpha","05")["differences"] == [] and "| none printed |" in md)
'

# --- fix r2 rows 12-14: a missing trace, a deeply nested calibration.json, a bad variant id -------
cp -Rp "$t/fx/a" "$t/fx/m"
rm "$t/fx/m/alpha/run/steps/07-serve-03/stderr"
perl -pi -e 's/^01\t/01\r\t/' "$t/fx/m/beta/run/inputs/variants.tsv"
if rep report --out "$t/rm" "$t/fx/m" >"$t/rm.out" 2>&1; then
  asserts "$t/rm" '
check("B5c a hit whose serve stderr is missing has an unknown path, not hit fast (row 12)", v("alpha","03")["outcome"] == "hit unknown")
check("B5f a variant id that is not two digits marks the seed unknown (row 14)", seeds["beta"]["unknown"] is not None and "\r" not in md)
'
else fail "report with a missing trace and a bad id:"; sed 's/^/     /' "$t/rm.out"; fi
cp -Rp "$t/fx/a" "$t/fx/rid"
perl -pi -e 's/^02\t/01\t/' "$t/fx/rid/beta/run/inputs/variants.tsv"
if rep report --out "$t/rrid" "$t/fx/rid" >"$t/rrid.out" 2>&1; then
  asserts "$t/rrid" '
check("B5f a repeated variant id (two 01 rows) marks the seed unknown (fix r3 row 8)", seeds["beta"]["unknown"] is not None and seeds["alpha"]["unknown"] is None)
'
else fail "report with a repeated variant id:"; sed 's/^/     /' "$t/rrid.out"; fi
cp -Rp "$t/fx/b" "$t/fx/n"
python3 -I -c 'import sys; open(sys.argv[1], "w").write("[" * 20000 + "]" * 20000)' "$t/fx/n/zeta/run/calibration.json"
: >"$(echo "$t"/fx/n/zeta/run/steps/*-calibrate)/stdout" # as replay: the min_score is read from calibration.json
if rep report --out "$t/rn" "$t/fx/n" >"$t/rn.out" 2>&1; then
  asserts "$t/rn" '
check("B5f a deeply nested replay calibration.json: min_score unknown, the summary still written (row 13)", seeds["zeta"]["unknown"] is None and seeds["zeta"]["calibration"]["min_score"] is None and "Seed zeta" in md)
'
else fail "report with a deeply nested calibration.json:"; sed 's/^/     /' "$t/rn.out"; fi
if python3 -I -B -c 'import sys; sys.path.insert(0, sys.argv[1]); import sweep_report as r; t = r.md("a\rb\x1bc"); sys.exit(any(ord(c) < 32 for c in t))' "$root/scripts/lib"; then
  ok "B5f md() replaces control characters in every displayed string (row 14)"
else fail "B5f md() lets a control character through"; fi
# fix r3 (the shared decode helper): a ledger line nested too deeply, or a non-object line, makes
# the ledger unreadable (the worst-case fallback), never a RecursionError out of the sweep
deep_ledger="$(python3 -I -B - "$root/scripts/lib" "$t/deep.jsonl" <<'EOF'
import sys
sys.path.insert(0, sys.argv[1])
import sweep_report as r
out = []
for line in ('{"a":' * 1000000 + "1" + "}" * 1000000, "[" * 1000000, "[]"):  # "[]": Codex r3 #5
    with open(sys.argv[2], "w") as f:
        f.write(line + "\n")
    try:
        r.read_ledger(sys.argv[2])
        out.append("read")
    except r.Unreadable as e:
        out.append("unreadable" if "line 1 is not one JSON object" in str(e) else f"other: {e}")
    except RecursionError:
        out.append("RecursionError")
print(" ".join(out))
EOF
)"
if [[ "$deep_ledger" == "unreadable unreadable unreadable" ]]; then ok "r3 a deeply nested or non-object ledger line is unreadable (no RecursionError)"
else fail "r3 deeply nested ledger lines: $deep_ledger"; fi

if rc=0 && rep report --out "$t/rdup" "$t/fx/a" "$t/fx/a" >"$t/rdup.out" 2>&1; then rc=0; else rc=$?; fi
if ((rc == 2)) && grep -q 'named twice' "$t/rdup.out" && [[ ! -e "$t/rdup/summary.json" ]]; then ok "B5a one sweep named twice is refused (Codex r2 M4)"
else fail "B5a one sweep named twice: exit $rc, $(cat "$t/rdup.out")"; fi
if [[ "$(python3 -I -B -c 'import sys; sys.path.insert(0, sys.argv[1]); import sweep_report as r; l = {"x": ["sw-other-run", 5, False, "S"]}; print(r.sweep_spend({"run_id_prefix": "sw-"}, l), r.sweep_spend({"run_id_prefix": "sw-20261127T100000Z-42-abcdef-"}, {"x": ["sw-20261127T100000Z-42-abcdef-01-vsolve-02", 5, False, "S"]}))' "$root/scripts/lib")" == "None (5, 0, 5)" ]]; then
  ok "B5d a run_id_prefix not in the runner's form attributes nothing (Codex r2 M3)"
else fail "B5d a short run_id_prefix is used"; fi

# --- two sweeps merged; a seed finished in both is refused -----------------------------------------
if rep report --out "$t/r4" "$t/fx/d" >"$t/r4.out" 2>&1; then ok "report on sweep d"; else
  fail "report on sweep d:"; sed 's/^/     /' "$t/r4.out"; fi
asserts "$t/r4" '
check("B5c verdicts compare the raw answers: equal for 120 characters, then different, is unparsed", v("theta","02")["verdict"] == "unparsed")
check("15b r2 (Codex B4): one backslash in the cache and in S (printed doubled) is correct", v("theta","03")["verdict"] == "correct")
check("15b r2 (Codex B4): two backslashes in the cache against S one is not correct", v("theta","04")["verdict"] == "unparsed")
check("15b r2 (Codex B5): a decoded \"none\" hit is kept as the answer", v("theta","05")["answer"] == "none" and v("theta","05")["verdict"] == "unparsed")
check("15b r2 (Codex B5): a hit without its answer line is unread (not null, unparsed even when S has none)", isinstance(v("theta","06")["answer"], str) and v("theta","06")["answer"].startswith("[missing]") and v("theta","06")["verdict"] == "unparsed")
check("15b r2: a cut S answer never matches, even the same text from the cache", v("theta","07")["verdict"] == "unparsed")
check("15b r2 (Codex B4): the seed solve answer is decoded too (one backslash each side)", v("theta","01")["verdict"] == "correct")
check("15b r3 (Codex r2 M2): a seed solve without its answer line is unknown, never a match for the placeholder text from the cache (Codex r3 #2)", v("kappa","01")["verdict"] == "unknown")
check("15b r3 (Codex r2 M2): a variant solve without its answer line is unknown, never a match for the placeholder text from the cache (Codex r3 #2)", v("kappa","03")["verdict"] == "unknown")
check("15b r3 (Codex r2 minor 2): the cache text equal to S printed cut line is unparsed (only cut detection decides)", v("kappa","02")["verdict"] == "unparsed")
'
if [[ "$(python3 -I -B -c 'import sys; sys.path.insert(0, sys.argv[1]); import sweep_report as r; print(r.verdict("1", "0." + "0" * 39 + "1"))' "$root/scripts/lib")" == wrong ]]; then ok "B5c rounding at any precision: 1 against 0.(39 zeros)1 is wrong, no crash"; else fail "B5c rounding at any precision"; fi
# M5/14 P7 (D73): `rounding` only when S shows a precision and the cache answer is more precise
# and rounds to it, half up or half to even (6.145 and 6.135 against $6.14); everything else numeric that differs is `wrong`
p7="$(python3 -I -B -c '
import sys; sys.path.insert(0, sys.argv[1]); import sweep_report as r
cases = [("6.1425", "$6.14"), ("6.104", "6.10"), ("565.04", "565"), ("565.04", "565.0"), ("6.14", "6.1425"),
         ("6.15", "$6.14"), ("6.1449", "6.14"), ("6.145", "6.15"), ("565.5", "566"), ("6.1400", "6.1"), ("6.2", "6.14"), ("6.14", "$6.10"), ("6.1049", "6.10"),
         ("6.145", "$6.14"), ("6.135", "$6.14"), ("6.1451", "$6.14")]
print(" ".join(r.verdict(a, b) for a, b in cases))
' "$root/scripts/lib")"
want="rounding rounding wrong wrong wrong wrong rounding rounding wrong rounding wrong wrong rounding rounding rounding wrong"
if [[ "$p7" == "$want" ]]; then ok "P7 rounding only toward a precision S shows, from a more precise cache answer"
else fail "P7 verdicts: got '$p7', want '$want'"; fi
# M5/13 A5: one trailing % and one leading currency symbol (also after a leading -) are removed
# from each side before the compare; unit words are not; showcase_report.same_answer is unchanged
a5="$(python3 -I -B -c '
import sys; sys.path.insert(0, sys.argv[1]); import sweep_report as r, showcase_report as s
cases = [("54", "54%"), ("12.5", "$12.50"), ("0.54", "54%"), ("54", "54 kg"), ("-5", "-$5"), ("€3", "3"),
         ("£3.0", "¥3"), ("54%", "54"), ("54", "54%%"), ("5", "$$5"), ("garbage", "$587.50"), ("12.49", "$12.5"), ("$", "€"), ("$a", "€a"),
         ("$5", "€5"), ("1e-8", "1e-8%"), ("$1E3", "1E3"), ("1e-8", "2e-8%"), ("nan", "nan%")]
print(" ".join(r.verdict(a, b) for a, b in cases), s.same_answer("54", "54%"), s.same_answer("12.5", "$12.50"))
' "$root/scripts/lib")"
want="correct correct wrong unparsed correct correct correct correct unparsed unparsed unparsed rounding unparsed unparsed correct correct correct unparsed unparsed False False"
if [[ "$a5" == "$want" ]]; then ok "A5 % and a leading currency symbol are removed before the compare; unit words and doubled signs are not"
else fail "A5 verdicts: got '$a5', want '$want'"; fi
if rep report --out "$t/r2" "$t/fx/a" "$t/fx/b" >"$t/r2.out" 2>&1; then ok "report merges sweeps a and b"; else
  fail "report on a and b:"; sed 's/^/     /' "$t/r2.out"; fi
asserts "$t/r2" '
check("B5a merged: zeta from b (done there, not run in a), alpha from a (stopped in b)", seeds["zeta"]["state"] == "done" and seeds["zeta"]["sweep"] == 1 and seeds["alpha"]["state"] == "done" and seeds["alpha"]["sweep"] == 0)
check("B5a merged: the seed order of first appearance", [x["name"] for x in s["seeds"]] == ["alpha", "beta", "gamma", "delta", "eps", "zeta"])
check("B5d merged hit rate 13 / 14", (s["totals"]["hit_rate"]["num"], s["totals"]["hit_rate"]["den"]) == (13, 14))
check("B4e replay reads no ledger: reported costs", s["sweeps"][1]["cost_source"] == "reported" and seeds["zeta"]["cost"]["build"] == "0.140000" and seeds["zeta"]["cost"]["serves"] == "0.003500")
check("B4e replay: S solve cost unknown, the seed total partial", seeds["zeta"]["cost"]["solve"] is None and seeds["zeta"]["cost"]["partial"] is True)
check("B5d not-run count drops after the merge", s["totals"]["excluded"]["seeds"].get("not run") is None)
'
if rep report --out "$t/r3" "$t/fx/a" "$t/fx/c" >"$t/r3.out" 2>&1; then
  fail "a seed finished in two sweeps is accepted"
else
  rc=$?
  if ((rc == 2)) && grep -q "alpha" "$t/r3.out" && [[ ! -e "$t/r3/summary.md" ]]; then
    ok "B5a a seed done in two sweeps is refused (exit 2, named, nothing written)"
  else fail "B5a refusal: exit $rc, $(cat "$t/r3.out")"; fi
fi

# --- the ledger: invalid line, 64 MiB cap, spend, locations ----------------------------------------
{ cat "$complete"; printf '{"v":1,"ts":"x","kind":"settle"}\n'; } >"$ledger"
if rep report --out "$t/r4" "$t/fx/a" >"$t/r4.out" 2>&1; then
  asserts "$t/r4" '
check("B4e an invalid ledger line: costs fall back to what arc reported, the summary says so", s["sweeps"][0]["cost_source"].startswith("reported (ledger unreadable") and seeds["alpha"]["cost"]["serves"] == "0.004900" and seeds["alpha"]["cost"]["build"] == "0.150000")
check("B4e unreadable ledger is named in summary.md", "ledger unreadable" in md)
'
else fail "report with an invalid ledger line:"; sed 's/^/     /' "$t/r4.out"; fi
cp "$good_ledger" "$ledger"
out="$(rep spend sw-alpha-solve sw-alpha-serve-07 sw-alpha-vsolve-06 2>&1)" || true
if [[ "$out" == 'spend $0.018000 open 1 (estimate $0.005000)' ]]; then ok "B4e spend: settled + released 0 + open at estimate, trailing partial line ignored"
else fail "B4e spend printed: $out"; fi
python3 -I - "$ledger" <<'EOF'
import sys
with open(sys.argv[1], "r+b") as f:
    f.truncate((64 << 20) + 1)
EOF
if out="$(rep spend sw-alpha-solve 2>&1)"; then fail "a ledger over 64 MiB is read: $out"
elif [[ "$out" == *"ledger unreadable"*"64 MiB"* ]]; then ok "B4e a ledger over 64 MiB is unreadable"
else fail "B4e over-cap ledger: $out"; fi
cp "$good_ledger" "$ledger"
{ cat "$complete"; printf '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"settle","reservation_id":"r1","run_id":"sw-alpha-solve","role":"S","model":"m","cost_micro_usd":1,"by_model":{"m":1}}\n'; } >"$ledger"
if out="$(rep spend sw-alpha-solve 2>&1)"; then fail "a second settle of one reservation is accepted: $out"
else ok "B4e a settle without an open reservation makes the ledger unreadable"; fi
cp "$good_ledger" "$ledger"
{ cat "$complete"; printf '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"reserve","reservation_id":"zz","run_id":"q","role":"S","model":"m","estimate_micro_usd":9}\n{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"settle","reservation_id":"zz","run_id":"q","role":"S","model":"m","cost_micro_usd":5,"by_model":{"m":5}}\n'; } >"$ledger"
out="$(rep spend q 2>&1)" || true
if [[ "$out" == 'spend $0.000005 open 0 (estimate $0.000000)' ]]; then ok "B4e a consistent settle after the complete ledger is read"
else fail "B4e consistent settle: $out"; fi
{ cat "$complete"; printf '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"reserve","reservation_id":"zz","run_id":"q","role":"S","model":"m","estimate_micro_usd":9}\n{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"settle","reservation_id":"zz","run_id":"q","role":"S","model":"m","cost_micro_usd":5,"by_model":{"m":4}}\n'; } >"$ledger"
if out="$(rep spend q 2>&1)"; then fail "a settle whose by_model does not sum to its cost is accepted: $out"
else ok "B4e a settle whose by_model does not sum to its cost makes the ledger unreadable"; fi
cp "$good_ledger" "$ledger"
paths="$(python3 -I -B - "$lib" <<'EOF'
import importlib.util, sys
spec = importlib.util.spec_from_file_location("sweep_report", sys.argv[1])
m = importlib.util.module_from_spec(spec)
sys.path.insert(0, __import__("os").path.dirname(sys.argv[1]))
spec.loader.exec_module(m)
print(m.ledger_path({"HOME": "/h"}, "darwin"))
print(m.ledger_path({"HOME": "/h", "XDG_STATE_HOME": "/x"}, "darwin"))
print(m.ledger_path({"HOME": "/h", "XDG_STATE_HOME": "/x"}, "linux"))
print(m.ledger_path({"HOME": "/h", "XDG_STATE_HOME": "rel"}, "linux"))
print(m.ledger_path({"HOME": "/h"}, "linux"))
EOF
)"
want="/h/Library/Application Support/reasoning-cache/ledger.jsonl
/h/Library/Application Support/reasoning-cache/ledger.jsonl
/x/reasoning-cache/ledger.jsonl
/h/.local/state/reasoning-cache/ledger.jsonl
/h/.local/state/reasoning-cache/ledger.jsonl"
if [[ "$paths" == "$want" ]]; then ok "B4e ledger location follows default_ledger_path on macOS and Linux"
else fail "B4e ledger locations: $paths"; fi

# --- B6a worst case ---------------------------------------------------------------------------------
mk_seed() { # DIR CAPS E: a seed with SERVE_COUNT variants, E of them byte-equal to the query
  local d="$1" caps="$2" e="$3" n i
  mkdir -p "$d/variants"
  printf 'Q 1' >"$d/query.txt"
  printf '%s\n' "$caps" >"$d/caps.env"
  n="$(sed -n 's/^SERVE_COUNT=//p' "$d/caps.env")"
  printf 'id\tfile\tkind\texpected\tpath\tanswer\twhy\n' >"$d/variants.tsv"
  for ((i = 1; i <= n; i++)); do
    printf '%02d\tvariants/%02d-v.txt\tk\thit\tfast\t-\tw\n' "$i" "$i" >>"$d/variants.tsv"
    if ((i <= e)); then printf 'Q 1' >"$d/variants/$(printf %02d $i)-v.txt"; else printf 'Q %d' $((i + 1)) >"$d/variants/$(printf %02d $i)-v.txt"; fi
  done
}
std="BUILD_CAP_USD=2
SERVE_CAP_USD=0.5
SOLVE_CAP_USD=0.5
SERVE_COUNT=7
SOLVE_STEP=solve
JUDGE_COMMITTEE=2
SERVE_RECORD=fixtures"
mk_seed "$t/s/e1" "$std" 1
mk_seed "$t/s/e0" "$std" 0
mk_seed "$t/s/up" "${std/BUILD_CAP_USD=2/BUILD_CAP_USD=1.000001}" 1
out="$(rep cost "$t/s/e1" "$t/s/e0" "$t/s/up" 2>&1)" || true
case "$out" in *'e1 $9.00'*) ok "B6a E = 1: \$9.00" ;; *) fail "B6a E = 1: $out" ;; esac
case "$out" in *'e0 $9.50'*) ok "B6a E = 0: \$9.50" ;; *) fail "B6a E = 0: $out" ;; esac
case "$out" in *'up $8.01'*) ok "B6a rounded up to the cent (\$8.000001 -> \$8.01)" ;; *) fail "B6a round up: $out" ;; esac
case "$out" in *'total $26.51 (3 seeds)'*) ok "B6a the total" ;; *) fail "B6a total: $out" ;; esac
out="$(cd "$root" && rep cost 2>&1)" || true
case "$out" in *'total $153.00 (17 seeds)'*) ok "B6b the committed seeds: \$153.00 for 17 seeds" ;; *) fail "B6b committed seeds: $out" ;; esac
mk_seed "$t/s/bad" "${std/SERVE_COUNT=7/SERVE_COUNT=13}" 1
rc=0 && out="$(rep cost "$t/s/bad" 2>&1)" || rc=$?
if ((rc == 2)); then ok "B6a a bad caps.env is refused (exit 2)"; else fail "B6a bad caps.env: exit $rc, $out"; fi

# --- M5/15b fix r2 (security M1, Codex B3): the showcase summary of a run whose decoded hit value
# holds ESC and a newline (alpha's variant 06) prints one line per variant and no raw control byte
if env -i PATH="/usr/bin:/bin" HOME="$home" python3 -I -B "$root/scripts/lib/showcase_report.py" summary "$t/fx/a/alpha/run" >"$t/sum.out" 2>"$t/sum.err" &&
  [[ "$(grep -c '' "$t/sum.out")" == 7 && "$(grep -c '^variant ' "$t/sum.out")" == 7 ]] &&
  ! LC_ALL=C grep -q $'[\x01-\x1f\x7f]' "$t/sum.out" && grep -qF 'answer 58|7`.5\u{1b}[2J\u{a}X' "$t/sum.out"; then
  ok "15b r2 the showcase summary escapes control characters in a decoded hit (one line per variant)"
else fail "15b r2 the showcase summary leaks control characters:"; cat -v "$t/sum.out" "$t/sum.err" | sed 's/^/     /'; fi

# fix r2 row 26: no bytecode in git, none written next to the scripts by these tests
if ((had_pycache)) || [[ ! -e "$root/scripts/lib/__pycache__" ]]; then ok "no __pycache__ written under scripts/lib"
else fail "a test wrote scripts/lib/__pycache__ (python3 without -B before the module's own dont_write_bytecode)"; fi
if [[ -z "$(git -C "$root" ls-files -- '*.pyc' '**/__pycache__/**' 2>/dev/null)" ]]; then ok "no Python bytecode is tracked by git"
else fail "Python bytecode is tracked by git"; fi

echo "sweep-report tests: $fails failed"
((fails == 0))
