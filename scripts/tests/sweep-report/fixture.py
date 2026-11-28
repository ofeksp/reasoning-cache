"""Synthesized seed sweeps for scripts/tests/sweep-report.test.sh (slice M5/12 B5): sweep
directories in the layout scripts/seed-sweep writes (SWEEP_DIR/sweep.json, the showcase run under
SWEEP_DIR/<name>/run, variant solves under SWEEP_DIR/<name>/solve-<id>/) and a fake budget
ledger. Nothing here runs arc.

usage: fixture.py OUT HOME   writes OUT/a (live), OUT/b (replay), OUT/c (live, alpha again) and
                             the ledger at its default place under HOME (macOS and Linux rules)
"""
import json
import os
import sys

OUT, HOME = sys.argv[1], sys.argv[2]
os.umask(0o077)


def w(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data.encode("utf-8") if isinstance(data, str) else data)


def hit(answer_json, best, cost="$0.000700"):
    # arc serve escapes the answer line (escaped_cut, M5/15b C1): `\` doubled
    answer_json = answer_json.replace("\\", "\\\\")
    b = f"scores best={best} (entry 0) runner-up=none margin=n/a\n" if best is not None else ""
    return (f"outcome hit\nentry the total\ntemplate t\n{b}values [1]\nanswer total = {answer_json}\n"
            f"coverage witnessed\ncost total={cost} target={cost}\n")


def fallback(reason, best, answer, cost="$0.000700", differences=""):
    """`differences`: lines printed after the outcome line (M5/13c C1), each ending in a newline."""
    return (f"outcome fallback reason={reason}\n{differences}scores best={best} (entry 0) runner-up=none margin=n/a\n"
            f"answer {answer}\ntext S says so\ncost total={cost} target=$0.000000 source={cost}\n")


KINDS = ["same", "new numbers", "reworded", "both", "subject", "near miss", "unrelated"]


def step(run, name, status=0, stdout="", stderr="", run_id=None):
    d = os.path.join(run, "steps", name)
    w(os.path.join(d, "argv"), "arc\n")
    w(os.path.join(d, "stdout"), stdout)
    w(os.path.join(d, "stderr"), stderr)
    w(os.path.join(d, "status"), f"{status}\n")
    w(os.path.join(d, "ms"), "5\n")
    if run_id:
        w(os.path.join(d, "run_id"), run_id + "\n")
    return name


def solve_dir(seed_dir, vid, status, stdout, run_id):
    d = os.path.join(seed_dir, f"solve-{vid}")
    for f, v in (("argv", "arc\nsolve\n"), ("stdout", stdout), ("stderr", ""), ("status", f"{status}\n"),
                 ("ms", "5\n"), ("run_id", run_id + "\n")):
        w(os.path.join(d, f), v)


def make_run(sweep, name, mode, query, variants, solve=None, build=None, calibrate=None, run_json=None):
    """variants: [(serve stdout or None for no serve step, serve status, file text or None for the
    query's bytes, (solve status, solve stdout) or None)]; solve/build/calibrate: dicts of step()
    arguments, or None for no such step."""
    seed_dir = os.path.join(sweep, name)
    run = os.path.join(seed_dir, "run")
    inputs = os.path.join(run, "inputs")
    w(os.path.join(inputs, "query.txt"), query)
    rows = ["id\tfile\tkind\texpected\tpath\tanswer\twhy"]
    for i, (_, _, text, _) in enumerate(variants, 1):
        vid, kind = f"{i:02d}", KINDS[i - 1]
        f = f"variants/{vid}-{kind.replace(' ', '-')}.txt"
        rows.append(f"{vid}\t{f}\t{kind}\thit\tfast\t-\twhy")
        w(os.path.join(inputs, f), query if text is None else text)
    w(os.path.join(inputs, "variants.tsv"), "\n".join(rows) + "\n")
    os.makedirs(os.path.join(run, "steps"), exist_ok=True)
    steps = []
    n = 0
    for kind, args in (("solve", solve), ("build", build), ("show", {} if build else None),
                       ("calibrate", calibrate)):
        if args is not None:
            n += 1
            steps.append(step(run, f"{n:02d}-{kind}", **args))
    for i, (stdout, status, _, vsolve) in enumerate(variants, 1):
        vid = f"{i:02d}"
        if stdout is not None:
            n += 1
            steps.append(step(run, f"{n:02d}-serve-{vid}", status=status, stdout=stdout,
                              run_id=f"sw-{name}-serve-{vid}"))
        if vsolve is not None:
            solve_dir(seed_dir, vid, vsolve[0], vsolve[1], f"sw-{name}-vsolve-{vid}")
    doc = {"format": "arc-showcase-run", "version": 1, "mode": mode, "head": "0" * 40, "dirty": False,
           "replay": None, "steps": steps}
    w(os.path.join(run, "run.json"), run_json if run_json is not None else json.dumps(doc))


def sweep_json(sweep, mode, seeds, budget="50"):
    w(os.path.join(sweep, "sweep.json"), json.dumps({
        "format": "arc-seed-sweep", "version": 1, "mode": mode, "head": "1" * 40, "dirty": False,
        "budget": budget, "stop": None,
        "seeds": [dict({"name": n, "state": s}, **({"reason": r} if r else {})) for n, s, r in seeds]}))


D66 = """build summary (D66):
  function: attempt 1 sales failed after 3 tries [stage 2, stage 2, stage 2] in 10 ms
  function: attempt 2 sales accepted after 1 try [accepted] in 5 ms
  function: attempt 2 pro|fit` accepted after 2 tries [stage 1, accepted] in 5 ms
  function: attempt 2 \x1b[31mtotal accepted after 1 try [accepted] in 5 ms
  attempt 1: 100 ms; phase 1 5 ms; phase 2 5 ms
  attempt 2: 200 ms; phase 1 5 ms; root validation passed at stage 2 round 1 in 20 ms
  save: 3 ms
  total: 300 ms
  stop rule: continue (limits: median tries above 3, or more than 30% of the functions of all attempts failed or needed more than 5 tries)
"""
D66_SMALL = """build summary (D66):
  function: attempt 1 x accepted after 1 try [accepted] in 5 ms
  attempt 1: 50 ms; root validation passed at stage 1 in 2 ms
  total: 60 ms
"""
OUTCOME = "cache built (paper §2.2.1)\nstore: /s\nentry key: k\nfunction: daily sales\nfunction: daily profit\nattempts: 2\nspent: {} (bundled prices)\n"
LONG = "y" * 300

a = os.path.join(OUT, "a")
make_run(a, "alpha", "live", "Maya sells 45 cups at 1.5 dollars. How much?", [
    (hit("437.5", "1"), 0, None, None),
    (hit("680", "0.95"), 0, "v02", (0, "S works\nanswer 680.0\n")),
    (hit("437.4999", "0.9"), 0, "v03", (0, "answer 437.5\n")),
    (hit("181.5", "0.88"), 0, "v04", (0, "answer 190\n")),
    (fallback("not-equivalent", "0.97", "437.5"), 0, "v05", None),
    (hit(json.dumps("58|7`.5\x1b[2J\nX" + LONG), "0.6"), 0, "v06", (0, "answer $587.50\n")),
    (fallback("below-threshold", "0.12", "90"), 0, "v07", None),
], solve=dict(stdout="Step 1\nanswer 437.5\n", run_id="sw-alpha-solve"),
   build=dict(stdout=OUTCOME.format("$0.150000"), stderr="trace\n" + D66, run_id="sw-alpha-build"),
   calibrate=dict(stdout="pass 0.91 q1\npass 0.85 q2\nmiss 0.3 q3\nmiss 0.42 q4\nmin_score 0.635\nmin_margin 0\ncalibration: /x\n"))
# 10b2's path: an `equivalence` span closed in serve-03 (a hit) and serve-07 (a fallback)
EQ = ("2026-11-27T00:00:00.000001Z  INFO serve:equivalence{verdict=same ms=1}: arc_serve::flow: close "
      "time.busy=1.00ms time.idle=1.00\u00b5s\n")
for st in ("07-serve-03", "11-serve-07"):
    w(os.path.join(a, "alpha", "run", "steps", st, "stderr"), EQ)
make_run(a, "beta", "live", "Tom has 3 bags of 4 apples. How many?", [
    (hit("12", "1"), 0, None, None),
    (hit("15", "0.9"), 0, "v02", (1, "")),
    ("", 1, "v03", None),
    (hit("20", "0.4"), 0, "v04", None),
    (hit("12", "0.92"), 0, "v05", (0, "answer 12\n")),
    (fallback("not-equivalent", "0.5", "7"), 0, "v06", None),
    (hit("3", "0.45"), 0, "v07", (0, "answer 3\n")),  # exactly min_score: not below
], solve=dict(stdout="answer none\n", run_id="sw-beta-solve"),
   build=dict(stdout=OUTCOME.format("$0.120000"), stderr=D66_SMALL, run_id="sw-beta-build"),
   calibrate=dict(stdout="pass 0.8 a\npass 0.7 b\nmiss 0.2 c\nmiss 0.1 d\nmin_score 0.45\n"))
make_run(a, "gamma", "live", "Q gamma 1 2", [(None, 0, "v", None)] * 7,
         solve=dict(stdout="answer 9\n", run_id="sw-gamma-solve"),
         build=dict(status=1, stdout="", stderr="run cap $2 would be exceeded\n" + D66_SMALL.replace(
             "passed", "failed"), run_id="sw-gamma-build"))
make_run(a, "delta", "live", "Q delta 3 4", [(None, 0, "v", None)] * 7,
         solve=dict(stdout="answer 4\n", run_id="sw-delta-solve"),
         build=dict(stdout=OUTCOME.format("$0.100000"), stderr=D66_SMALL, run_id="sw-delta-build"),
         calibrate=dict(status=1, stdout="pass 0.41 a\nmiss 0.52 b\n", stderr=(
             "arc calibrate: the scores do not separate the labels: the lowest pass score 0.41 (of 6 "
             "pass) and the highest miss score 0.52 (of 4 miss); the lowest pass must be above the "
             "highest miss; nothing was written\n")))
make_run(a, "eps", "live", "Q eps 5", [(hit("1", "1"), 0, None, None)], run_json="[]")
sweep_json(a, "live", [("alpha", "done", None), ("beta", "done", None),
                       ("gamma", "build failed", f"refused by the run cap (see {HOME}/runs/x | `y`)"),
                       ("delta", "calibration refused", None), ("eps", "done", None), ("zeta", "not run", None)])

b = os.path.join(OUT, "b")
make_run(b, "zeta", "replay", "Ana has 5 pens. How many?", [
    (hit("5", "1", "$0.000500"), 0, None, None),
    (hit("6", "0.9", "$0.000500"), 0, "v02", (0, "answer 6\n")),
    (hit("7", "0.9", "$0.000500"), 0, "v03", (0, "answer 7\n")),
    (hit("8", "0.9", "$0.000500"), 0, "v04", (0, "answer 8\n")),
    (hit("5", "0.9", "$0.000500"), 0, "v05", (0, "answer 5\n")),
    (fallback("not-equivalent", "0.7", "9", "$0.000500"), 0, "v06", None),
    (fallback("below-threshold", "0.2", "1", "$0.000500"), 0, "v07", None),
], solve=dict(stdout="answer 5\n", run_id="sw-zeta-solve"),
   build=dict(stdout="function: charge $1.000000\n" + OUTCOME.format("$0.140000"), stderr=D66_SMALL,
              run_id="sw-zeta-build"),
   calibrate=dict(stdout="pass 0.75 a\nmiss 0.25 b\nmin_score 0.5\n"))
sweep_json(b, "replay", [("alpha", "stopped", None), ("zeta", "done", None)], budget=None)

c = os.path.join(OUT, "c")
make_run(c, "alpha", "live", "Maya again 1", [(hit("1", "1"), 0, None, None)])
sweep_json(c, "live", [("alpha", "done", None)])

d = os.path.join(OUT, "d")  # verdicts on raw answers: equal for 120 characters, then different
make_run(d, "theta", "replay", "Lee has 2 cats and 3 dogs. How many pets?", [
    (hit(json.dumps("c\\d"), "1", "$0.000500"), 0, None, None),  # fix r2: the seed's own S answer decoded too
    (hit(json.dumps("t" * 130 + "a"), "0.9", "$0.000500"), 0, "v02", (0, "answer " + "t" * 130 + "b\n")),
    # M5/15b fix r2 (Codex B4): S's answer is compared decoded (arc solve doubles `\`): one
    # backslash on both sides is correct; two in the cache against S's one is not
    (hit(json.dumps("a\\b"), "0.9", "$0.000500"), 0, "v03", (0, "answer a\\\\b\n")),
    (hit(json.dumps("a\\\\b"), "0.9", "$0.000500"), 0, "v04", (0, "answer a\\\\b\n")),
    # fix r2 (Codex B5): a decoded "none" is the cache's answer; a hit without its answer line is
    # unread, never S's missing answer
    (hit(json.dumps("none"), "0.9", "$0.000500"), 0, "v05", (0, "answer 5\n")),
    ("outcome hit\nentry the total\ncoverage witnessed\ncost total=$0.000500 target=$0.000500\n", 0, "v06",
     (0, "answer none\n")),
    # fix r2: a cut S answer never matches, even the cache's text equal to how it is shown
    (hit(json.dumps("[cut] abc…[cut]"), "0.9", "$0.000500"), 0, "v07", (0, "answer abc…[cut]\n")),
], solve=dict(stdout="answer c\\\\d\n", run_id="sw-theta-solve"),
   build=dict(stdout=OUTCOME.format("$0.140000"), stderr=D66_SMALL, run_id="sw-theta-build"),
   calibrate=dict(stdout="pass 0.75 a\nmiss 0.25 b\nmin_score 0.5\n"))
# fix r3 (Codex r2 M2): an S solve with no answer line (here hit-shaped) is unknown, never the
# placeholder text; the seed's own solve (variant 01, the same query) and a variant solve (03).
# fix r3 (Codex r2 minor 2): the cache's text equals S's printed cut line, so only cut detection
# keeps variant 02 from `correct`.
MISSING = json.dumps("[missing] (no answer line)")
make_run(d, "kappa", "replay", "Kim has 4 hats and 1 cap. How many?", [
    (hit(MISSING, "1", "$0.000500"), 0, None, None),
    (hit(json.dumps("abc…[cut]"), "0.9", "$0.000500"), 0, "v02", (0, "answer abc…[cut]\n")),
    (hit(MISSING, "0.9", "$0.000500"), 0, "v03", (0, "outcome hit\ncoverage witnessed\n")),
], solve=dict(stdout="outcome hit\ncoverage witnessed\n", run_id="sw-kappa-solve"),
   build=dict(stdout=OUTCOME.format("$0.140000"), stderr=D66_SMALL, run_id="sw-kappa-build"),
   calibrate=dict(stdout="pass 0.75 a\nmiss 0.25 b\nmin_score 0.5\n"))
sweep_json(d, "replay", [("theta", "done", None), ("kappa", "done", None)], budget=None)

e = os.path.join(OUT, "e")  # M5/13c C2: T's differences on equivalence fallbacks
# 9 differences of 80 characters (over arc's 8) and a count: the cell hits both its 512-character
# cut and the omitted count (Codex 13c r1 m6)
NINE = "".join(f"difference d{i}{'w' * 78}\n" for i in range(9)) + "differences omitted 3\n"
make_run(e, "iota", "replay", "Ivy has 6 cups and 2 jugs. How many?", [
    (hit("8", "1", "$0.000500"), 0, None, None),
    (fallback("equivalence-uncertain", "0.9", "8", "$0.000500",
              # an empty difference first: printed, so not `none printed` (Codex 13c r2 #3)
              f"difference \ndifference uses `x` | y &#x202E;\ndifference see {HOME}/notes \x1b[2J*bold*\n"
              f"difference {'q' * 600}\ndifference {'r' * 1700}\n"), 0, "v02", None),
    (fallback("not-equivalent", "0.9", "9", "$0.000500", NINE), 0, "v03", None),
    # none printed (or pre-13c); a count over 6 digits is not a count line (review r1, tests m2)
    (fallback("not-equivalent", "0.9", "10", "$0.000500", "differences omitted 1234567\n"), 0, "v04", None),
    (fallback("below-threshold", "0.2", "11", "$0.000500", "difference not shown\n"), 0, "v05", None),
    (fallback("unexplained-number", "0.9", "12", "$0.000500", "difference not shown either\n"), 0, "v06", None),
    (hit("8", "0.9", "$0.000500"), 0, "v07", (0, "answer 8\n")),
], solve=dict(stdout="answer 8\n", run_id="sw-iota-solve"),
   build=dict(stdout=OUTCOME.format("$0.140000"), stderr=D66_SMALL, run_id="sw-iota-build"),
   calibrate=dict(stdout="pass 0.75 a\nmiss 0.25 b\nmin_score 0.5\n"))
sweep_json(e, "replay", [("iota", "done", None)], budget=None)

# --- the ledger ------------------------------------------------------------------------------
lines, n = [], 0


def charge(run_id, cost=None, estimate=None, released=False, role="S"):
    global n
    n += 1
    rid = f"r{n}"
    est = estimate if estimate is not None else (cost or 0) + 1000
    lines.append({"v": 1, "ts": "2026-11-27T10:00:00Z", "kind": "reserve", "reservation_id": rid,
                  "run_id": run_id, "role": role, "model": "m", "estimate_micro_usd": est})
    if released:
        lines.append({"v": 1, "ts": "2026-11-27T10:00:01Z", "kind": "release", "reservation_id": rid,
                      "run_id": run_id, "role": role, "model": "m", "cost_micro_usd": 0})
    elif cost is not None:
        lines.append({"v": 1, "ts": "2026-11-27T10:00:01Z", "kind": "settle", "reservation_id": rid,
                      "run_id": run_id, "role": role, "model": "m", "cost_micro_usd": cost,
                      "by_model": {"m": cost}})


charge("sw-alpha-solve", 8000)
charge("sw-alpha-build", 100000, role="B")
charge("sw-alpha-build", 50000, role="J")
for vid, cost in (("01", 100), ("02", 200), ("03", 3000), ("04", 3000), ("05", 4000), ("06", 3000)):
    charge(f"sw-alpha-serve-{vid}", cost, role="T")
charge("sw-alpha-serve-07", estimate=5000, role="T")  # still open: counts at its estimate
for vid in ("02", "03", "04"):
    charge(f"sw-alpha-vsolve-{vid}", 4000)
charge("sw-alpha-vsolve-06", estimate=9000, released=True)
charge("sw-alpha-vsolve-06", 5000)
charge("sw-beta-solve", 6000)
charge("sw-beta-build", 120000, role="B")
for vid in ("01", "02", "03", "04", "05", "06", "07"):
    charge(f"sw-beta-serve-{vid}", 1000, role="T")
charge("sw-beta-vsolve-02", 2000)
charge("sw-beta-vsolve-05", 3000)
charge("sw-beta-vsolve-07", 3000)
charge("sw-gamma-solve", 7000)
charge("sw-gamma-build", 2000000, role="B")
charge("sw-delta-solve", 5000)
charge("sw-delta-build", 100000, role="B")
charge("other-run", 999999)  # another arc process: not the sweep's
charge("sw-zeta-build", 777777, role="B")  # replay reads no ledger: never counted
text = "".join(json.dumps(x) + "\n" for x in lines)
text += '{"v":1,"ts":"2026-11-27T10:00:02Z","kind":"settle"'  # a writer mid-append: ignored
for d in (os.path.join(HOME, "Library", "Application Support"), os.path.join(HOME, ".local", "state")):
    w(os.path.join(d, "reasoning-cache", "ledger.jsonl"), text)
