"""The seed sweep runner (M5/12 B4, D71): the showcase flow over many seeds under a budget, S's
answer to every hit, one record and one summary. Standard library only, run as `python3 -I` by
scripts/seed-sweep (its header has the usage). Every paid step runs in scripts/showcase or here
as `arc solve`, each under its seed's caps.env cap with its own ledger run id (B3c, B4c).

Children run in their own process group (`start_new_session`), so on SIGINT or SIGTERM the
sweep stops exactly the groups it started (never a kill by name or pattern, B4g): SIGTERM to the
group, a grace period, SIGKILL, then it waits until no member is left.
"""

import json
import os
import re
import signal
import subprocess
import sys
import time
from decimal import Decimal, InvalidOperation

sys.dont_write_bytecode = True  # no __pycache__ next to the scripts
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from showcase_report import Record, Refused, answer_of, write_new  # noqa: E402
from sweep_report import (FUNC_RE, MAX_SEEDS, MICRO, REPO, RUN_ID_RE, SEED_NAME_RE, Unreadable,  # noqa: E402
                          Usage, cmd_report, ledger_path, read_caps, read_ledger, small, spend, worst_case)

REFUSED_ENV = re.compile(r"ANTHROPIC_BASE_URL|ARC_MODEL_.*|ARC_EFFORT_.*|ARC_MAX_TOKENS_.*|ARC_RECORD|ARC_FIXTURES_DIR")
BUDGET_RE = re.compile(r"[0-9]+(\.[0-9]{1,6})?")
STREAM = 64 << 20  # a build's stderr (its trace) is read whole: the D66 summary is at its end
GRACE = 20  # seconds between SIGTERM and SIGKILL of a child's group (a build cleans up)

# Budget refusals, `crates/arc-llm/src/budget.rs` `BudgetError::WouldExceed`:
#   "{cap} cap {limit} would be exceeded: spent {spent} + estimate {estimate}"
# with `Cap`'s Display `run` / `monthly` and `MicroUsd`'s Display "${}.{:06}" (pricing.rs).
_USD = r"\$[0-9]+\.[0-9]{6}"
WOULD_EXCEED = r"cap {u} would be exceeded: spent {u} \+ estimate {u}".format(u=_USD)
RUN_CAP_RE = re.compile(r"\brun " + WOULD_EXCEED)
MONTHLY_CAP_RE = re.compile(r"\bmonthly " + WOULD_EXCEED)
# `crates/arc-cli/src/calibrate.rs` `threshold()`, printed by lib.rs as "arc calibrate: {message}":
#   "the scores do not separate the labels: {counts}; the lowest pass must be above the highest
#    miss; nothing was written"
#   "the threshold {min_score} does not separate the labels by serve's rule (its tolerance
#    included): {counts}; nothing was written"
# counts: "the lowest pass score {pass} (of {passes} pass) and the highest miss score {miss} (of
# {misses} miss)". Either is B4d's `calibration refused`.
_SCORE = r"-?[0-9]+(?:\.[0-9]+)?"
_COUNTS = (r"the lowest pass score {s} \(of [0-9]+ pass\) and the highest miss score {s} \(of [0-9]+ miss\)"
           .format(s=_SCORE))
CAL_REFUSED_RE = re.compile(
    r"^arc calibrate: (?:the scores do not separate the labels: {c}; the lowest pass must be above the highest "
    r"miss; nothing was written|the threshold {s} does not separate the labels by serve's rule \(its tolerance "
    r"included\): {c}; nothing was written)$".format(c=_COUNTS, s=_SCORE), re.M)
# `crates/arc-build/src/summary.rs` `impl Display for BuildSummary` (D66 A8): every indented line.
ATTEMPT_LINE = re.compile(r"^  attempt ([0-9]+): [0-9]+ ms(?:; phase [1-4] [0-9]+ ms)*(?:; root validation "
                          r"(passed|failed|ended) (?:before stage 1|at stage 1|at stage 2 round [0-9]+) in [0-9]+ ms)?$")
OTHER_LINE = re.compile(r"^  (?:save: [0-9]+ ms|total: [0-9]+ ms|stop rule: .+)$")

pending = []  # signals received; the handler only records them (no raise mid-fork or mid-write)


class Interrupted(Exception):
    pass


def on_signal(signum, _frame):
    pending.append(signum)


def check_pending():
    if pending:
        raise Interrupted(pending[0])


def stop_group(p):
    """B4g: SIGTERM to the child's process group, SIGKILL after the grace period, then wait until
    no member of the group is left. Only the group this sweep created is signalled."""
    def kill(sig):
        try:
            os.killpg(p.pid, sig)
        except (ProcessLookupError, PermissionError):
            pass
    kill(signal.SIGTERM)
    end = time.monotonic() + GRACE
    while time.monotonic() < end:
        if p.poll() is not None and not alive(p.pid):
            return
        time.sleep(0.05)
    kill(signal.SIGKILL)
    end = time.monotonic() + 10
    while (p.poll() is None or alive(p.pid)) and time.monotonic() < end:
        time.sleep(0.05)


def alive(pgid):
    try:
        os.killpg(pgid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def run_child(argv, env, out, err):
    """The child's exit status (negative: the signal that ended it); Interrupted on a signal to the
    sweep, after the child's whole group is gone."""
    check_pending()
    with open(out, "wb") as o, (open(err, "wb") if err else open(os.devnull, "wb")) as e:
        p = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=o, stderr=e if err else subprocess.STDOUT,
                             start_new_session=True)
    while True:
        if pending:
            stop_group(p)
            raise Interrupted(pending[0])
        try:
            rc = p.wait(timeout=0.2)
            break
        except subprocess.TimeoutExpired:
            pass
    if alive(p.pid):  # a member outlived the leader (a stray background child): not left running
        stop_group(p)
    return rc


def build_result(stderr, status):
    """B4d: the reason a failed build is a result (`build failed`), or None (a stop)."""
    if MONTHLY_CAP_RE.search(stderr):
        return None
    if status == 3:
        return "the stop rule says stop (D66; cache saved, serves not run)"
    if status != 1:
        return None
    if RUN_CAP_RE.search(stderr):
        return "refused by the seed's run cap (BUILD_CAP_USD)"
    if "build summary (D66):\n" not in stderr:
        return None
    block = stderr.rsplit("build summary (D66):\n", 1)[1].split("\n")
    attempts, totals, failed = 0, 0, False
    for line in block:
        if not line.startswith("  "):
            break
        f, a = FUNC_RE.match(line), ATTEMPT_LINE.match(line)
        if f:
            if f.group(3) == "interrupted":
                return None
            failed = failed or f.group(3) == "failed"
        elif a:
            if a.group(2) == "ended":
                return None
            attempts += 1
            failed = failed or a.group(2) == "failed"
        elif OTHER_LINE.match(line):
            totals += line.startswith("  total: ")
        else:
            return None  # an unparsable summary
    if attempts == 0 or totals != 1 or not failed:
        return None
    if re.search(r"^also: ", stderr, re.M):  # build.rs: "{failure}\nalso: {error}" (recording, run end)
        return None
    return "the build's own checks failed (a function or the root validation; D66 summary)"


def classify(run_dir, rc):
    """B4d after a seed's showcase: ("done", None), a result ("build failed" | "calibration
    refused", reason) or ("stop", reason)."""
    try:
        rec = Record(run_dir, strict=False)
        for step in rec.steps:
            kind = step[3:]
            st = rec.text(f"steps/{step}/status", 64).strip()
            status = int(st) if re.fullmatch(r"[0-9]{1,3}", st) else None
            if status == 0:  # a failed show stops too: the showcase exits non-zero after it
                continue
            err = rec.text(f"steps/{step}/stderr", STREAM)
            if MONTHLY_CAP_RE.search(err):
                return "stop", f"step {step} was refused by the monthly cap"
            if kind == "build" and status is not None:
                why = build_result(err, status)
                if why:
                    return "build failed", why
            if kind == "calibrate" and status == 1:
                m = CAL_REFUSED_RE.search(err)
                if m:
                    return "calibration refused", "the dev scores do not separate the labels"
            return "stop", f"step {step} exited {status}"
    except Refused as e:
        return "stop", f"the showcase left no readable record ({e})"
    if rc != 0:
        return "stop", f"the showcase exited {rc} (see showcase.log)"
    return "done", None


class Sweep:
    def __init__(self, a):
        self.a, self.out = a, a["out"]
        self.mode, self.budget = ("live" if a["live"] else "replay"), a["budget"]
        self.entries = [{"name": n, "state": "not run", "reason": None, "variants": a["counts"].get(n)}
                        for n, _ in a["seeds"]]
        self.stop, self.spent = None, {"usd": "0.000000", "source": "replay (free)", "open": 0}
        self.tag = f"sw-{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}-{os.getpid()}"
        self.head = git("rev-parse", "HEAD") or "unknown"
        self.dirty = bool(git("status", "--porcelain"))

    def write(self):
        doc = {"format": "arc-seed-sweep", "version": 1, "mode": self.mode, "head": self.head, "dirty": self.dirty,
               "budget": self.budget, "spend": self.spent, "stop": self.stop, "seeds": self.entries}
        tmp = os.path.join(self.out, "sweep.json.tmp")
        if os.path.lexists(tmp):
            os.unlink(tmp)
        write_new(tmp, (json.dumps(doc, indent=1) + "\n").encode("utf-8"))
        os.replace(tmp, os.path.join(self.out, "sweep.json"))

    def run_ids(self):
        ids = set()
        for name, _ in self.a["seeds"]:
            base = os.path.join(self.out, name)
            dirs = [os.path.join(base, "run", "steps", s) for s in listdir(os.path.join(base, "run", "steps"))]
            dirs += [os.path.join(base, s) for s in listdir(base) if s.startswith("solve-")]
            for d in dirs:
                f = os.path.join(d, "run_id")
                if not os.path.lexists(f):
                    continue  # a replay step, or one that never started
                try:
                    rid = small(f, 256).decode("utf-8", "replace").strip()
                except Refused as e:
                    raise Unreadable(f"a run id of the sweep cannot be read: {e}")
                if not RUN_ID_RE.fullmatch(rid):
                    raise Unreadable(f"a run id of the sweep is malformed: {f}")
                ids.add(rid)
        return ids

    def spent_usd(self, ran):
        """B4e: the ledger's figure over the sweep's run ids, or every seed that ran at its worst
        case if the ledger cannot be read."""
        if self.mode == "replay":
            return Decimal(0)
        try:
            micro, opened, _ = spend(read_ledger(ledger_path(os.environ, sys.platform)), self.run_ids())
            usd = Decimal(micro) * MICRO
            self.spent = {"usd": str(usd.quantize(MICRO)), "source": "ledger", "open": opened}
        except Unreadable as e:
            usd = sum((worst_case(d)[0] for d in ran), Decimal(0))
            self.spent = {"usd": str(usd.quantize(MICRO)), "source": f"worst case (ledger unreadable: {e})", "open": 0}
        return usd

    def env(self, extra, unset=()):
        env = {k: v for k, v in os.environ.items() if k not in unset}
        env.update(extra)
        return env

    def seed(self, i, name, seed_dir):
        a, entry = self.a, self.entries[i]
        base = os.path.join(self.out, name)
        os.mkdir(base, 0o700)
        prefix = f"{self.tag}-{i + 1:02d}-"
        argv = [os.path.join(REPO, "scripts", "showcase"), "--demo-dir", seed_dir, "--out", os.path.join(base, "run"),
                "--arc", a["arc"]] + (["--live"] if self.mode == "live" else ["--replay", os.path.join(a["replay"], name)])
        log = os.path.join(base, "showcase.log")
        print(f"seed-sweep: {name}: showcase", flush=True)
        rc = run_child(argv, self.env({"ARC_SHOWCASE_RUN_ID": prefix}), log, None)
        state, reason = classify(os.path.join(base, "run"), rc)
        if state == "stop":
            raise Stop(reason)
        if state != "done":
            entry.update(state=state, reason=reason)
            return
        self.variant_solves(entry, base, prefix)
        entry.update(state="done", reason=None)

    def variant_solves(self, entry, base, prefix):
        """B4c: S's answer to every hit whose variant is not byte-equal to the seed's query."""
        run = os.path.join(base, "run")
        rec = Record(run, strict=False)
        query = rec.read("inputs/query.txt", 32768)[0]
        cap = read_caps(rec.text("inputs/caps.env", 65536))["SOLVE_CAP_USD"]
        rows, done = rec.variants(), []
        for step in rec.steps:
            m = re.fullmatch(r"[0-9]{2}-serve-([0-9]{2})", step)
            if not m or m.group(1) not in rows or rec.text(f"steps/{step}/status", 64).strip() != "0":
                continue
            if answer_of(rec.text(f"steps/{step}/stdout", 1 << 20))[0] != "hit":
                continue
            vid, file = m.group(1), rows[m.group(1)]["file"]
            if rec.read(f"inputs/{file}", 32768)[0] == query:
                continue  # the seed's own S answer (no call)
            d = os.path.join(base, f"solve-{vid}")
            os.mkdir(d, 0o700)
            argv = [self.a["arc"], "solve", "--question", os.path.join(run, "inputs", file),
                    "--out", os.path.join(d, "transcript.txt")]
            unset = ("ARC_BUDGET_USD", "ARC_RECORD", "ARC_FIXTURES_DIR", "ARC_RUN_ID")
            if self.mode == "live":
                rid, fx = f"{prefix}vsolve-{vid}", os.path.join(base, "fixtures", f"solve-{vid}")
                os.makedirs(fx, 0o700)
                argv += ["--max-cost", cap]
                with open(os.path.join(d, "run_id"), "w") as f:  # saved before the step starts (B3c)
                    f.write(rid + "\n")
                env = self.env({"ARC_BUDGET_USD": cap, "ARC_RUN_ID": rid, "ARC_RECORD": "1", "ARC_FIXTURES_DIR": fx}, unset)
            else:
                home = os.path.join(base, "home")
                os.makedirs(home, 0o700, exist_ok=True)
                argv += ["--replay", os.path.join(self.a["replay"], os.path.basename(base), f"solve-{vid}")]
                h = os.environ.get("HOME", "")
                env = self.env({"HOME": home, "XDG_STATE_HOME": os.path.join(home, ".local", "state"),
                                "XDG_DATA_HOME": os.path.join(home, ".local", "share"),
                                "RUSTUP_HOME": os.environ.get("RUSTUP_HOME", h + "/.rustup"),
                                "CARGO_HOME": os.environ.get("CARGO_HOME", h + "/.cargo")},
                               unset + ("ANTHROPIC_API_KEY",))
            with open(os.path.join(d, "argv"), "w") as f:
                f.write("".join(x + "\n" for x in argv))
            t0 = time.monotonic()
            rc = run_child(argv, env, os.path.join(d, "stdout"), os.path.join(d, "stderr"))
            with open(os.path.join(d, "ms"), "w") as f:
                f.write(f"{int((time.monotonic() - t0) * 1000)}\n")
            with open(os.path.join(d, "status"), "w") as f:
                f.write(f"{rc if rc >= 0 else 128 - rc}\n")
            done.append(vid)
            entry["reason"] = f"in progress (variant solves done: {' '.join(done)})"
            self.write()
            if rc != 0:
                raise Stop(f"the variant solve {vid} exited {rc if rc >= 0 else 128 - rc}")


class Stop(Exception):
    pass


def git(*args):
    try:
        return subprocess.run(["git", "-C", REPO, *args], capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def listdir(path):
    try:
        return sorted(os.listdir(path))
    except OSError:
        return []


def parse(argv):
    a = {"live": False, "replay": None, "out": None, "budget": None, "arc": os.path.join(REPO, "target", "release", "arc"),
         "seeds": [], "counts": {}}
    dirs, it = [], iter(argv)
    for x in it:
        if x == "--live":
            a["live"] = True
        elif x in ("--replay", "--out", "--budget", "--arc"):
            v = next(it, None)
            if v is None:
                raise Usage(f"{x} needs a value")
            a[x[2:]] = v
        elif x.startswith("-"):
            raise Usage(f"unknown argument: {x} (see the header of scripts/seed-sweep)")
        else:
            dirs.append(x)
    if a["live"] and a["replay"]:
        raise Usage("--live and --replay exclude each other")
    if not a["out"]:
        raise Usage("--out SWEEP_DIR is required")
    if os.path.lexists(a["out"]):
        raise Usage(f"--out exists: {a['out']}")
    if a["budget"] is not None:
        try:
            b = Decimal(a["budget"]) if BUDGET_RE.fullmatch(a["budget"]) else None
        except InvalidOperation:
            b = None
        if b is None or not 0 < b <= 200:
            raise Usage("--budget must be a dollar amount above 0 and at most 200")
    if a["live"]:
        if a["budget"] is None:
            raise Usage("--live needs --budget USD")
        for k in os.environ:
            if REFUSED_ENV.fullmatch(k):
                raise Usage(f"live mode refuses {k} in the environment")
        if not (os.environ.get("ARC_SHOWCASE_LIVE") == "1" and os.environ.get("ARC_LIVE") == "1"
                and os.environ.get("ANTHROPIC_API_KEY")):
            raise Usage("live mode needs ARC_SHOWCASE_LIVE=1, ARC_LIVE=1 and ANTHROPIC_API_KEY")
    else:
        a["replay"] = os.path.abspath(a["replay"] or os.path.join(REPO, "crates", "arc-cli", "tests", "fixtures", "seed-sweep"))
    if not dirs:
        base = os.path.join(REPO, "demo", "seeds")
        dirs = [os.path.join(base, d) for d in listdir(base) if os.path.isdir(os.path.join(base, d))]
    if not 1 <= len(dirs) <= MAX_SEEDS:
        raise Usage(f"1 to {MAX_SEEDS} seeds per sweep")
    names = set()
    for d in dirs:
        if not os.path.isdir(d):
            raise Usage(f"not a seed directory: {d}")
        name = os.path.basename(os.path.normpath(os.path.abspath(d)))
        if not SEED_NAME_RE.fullmatch(name) or name in names:
            raise Usage(f"seed names must be unique and [a-z0-9-]: {name}")
        names.add(name)
        if not a["live"] and not os.path.isdir(os.path.join(a["replay"], name)):
            raise Usage(f"no replay directory for seed {name}: {os.path.join(a['replay'], name)}")
        a["seeds"].append((name, os.path.abspath(d)))
    a["arc"] = os.path.abspath(a["arc"])
    a["out"] = os.path.abspath(a["out"])
    return a


def precheck(a):
    """B4b: every seed passes the showcase's input check in the sweep's mode; the worst cases."""
    total = Decimal(0)
    for name, d in a["seeds"]:
        argv = [os.path.join(REPO, "scripts", "showcase"), "--check", "--demo-dir", d] + (["--live"] if a["live"] else [])
        r = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
        if r.returncode != 0:
            raise Usage(f"seed {name} fails the showcase's check: {(r.stderr or r.stdout).strip()}")
        try:
            w, _, caps = worst_case(d)
        except Refused as e:
            raise Usage(f"seed {name}: {e}")
        if any(Decimal(caps[k]) < MICRO for k in ("BUILD_CAP_USD", "SOLVE_CAP_USD", "SERVE_CAP_USD")):
            raise Usage(f"seed {name}: every cap in caps.env must be at least $0.000001")
        a["counts"][name] = int(caps["SERVE_COUNT"])
        total += w
        print(f"seed-sweep: {name}: worst case ${w}")
    print(f"seed-sweep: {len(a['seeds'])} seeds, worst case ${total}, budget "
          + (f"${a['budget']}" if a["budget"] is not None else "none (replay)"), flush=True)


def main(argv):
    signal.signal(signal.SIGINT, on_signal)  # explicit: a background job inherits SIGINT ignored
    signal.signal(signal.SIGTERM, on_signal)
    a = parse(argv)
    precheck(a)
    check_pending()
    parent = os.path.dirname(a["out"])
    os.makedirs(parent, exist_ok=True)
    try:
        os.mkdir(a["out"], 0o700)  # atomic: a second sweep with this --out is refused
    except FileExistsError:
        raise Usage(f"--out exists: {a['out']}")
    lock = os.path.join(a["out"], "lock")
    os.mkdir(lock)
    sw, code, ran, current = Sweep(a), 0, [], None
    try:
        sw.write()
        for i, (name, d) in enumerate(a["seeds"]):
            check_pending()
            current = None
            if a["budget"] is not None and sw.mode == "live":
                left = Decimal(a["budget"]) - sw.spent_usd(ran)
                w = worst_case(d)[0]
                if w > left:
                    sw.stop = {"reason": f"budget: seed {name} worst case ${w} is more than the ${left.quantize(MICRO)} "
                                         f"left of ${a['budget']}", "exit": 4}
                    code = 4
                    break
            current = sw.entries[i]
            current.update(state="stopped", reason="in progress")
            ran.append(d)
            sw.write()
            sw.seed(i, name, d)
            print(f"seed-sweep: {name}: {current['state']}" + (f" ({current['reason']})" if current["reason"] else ""))
            current = None
            sw.write()
    except (Stop, Refused, OSError) as e:
        what = str(e) if isinstance(e, Stop) else f"the sweep could not go on: {e}"
        if current is not None:
            current.update(state="stopped", reason=what)
        sw.stop, code = {"reason": f"{current['name']}: {what}" if current else what, "exit": 1}, 1
    except Interrupted as e:
        name = signal.Signals(e.args[0]).name
        if current is not None:
            current.update(state="stopped", reason=f"interrupted ({name})")
            try:  # every process of the seed is gone (stop_group); a SIGKILLed showcase left its lock
                os.rmdir(os.path.join(a["out"], current["name"], "run", "lock"))
            except OSError:
                pass
        sw.stop, code = {"reason": f"interrupted ({name})", "exit": 128 + e.args[0]}, 128 + e.args[0]
    finally:
        signal.signal(signal.SIGINT, signal.SIG_IGN)  # the record and summary are written whatever comes now
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        if sw.mode == "live":
            sw.spent_usd(ran)
        sw.write()
        try:
            cmd_report(["--out", a["out"], a["out"]])
        except (Refused, Usage, OSError) as e:
            print(f"seed-sweep: the summary could not be written: {e}", file=sys.stderr)
            code = code or 1
        os.rmdir(lock)
    if sw.stop:
        print(f"seed-sweep: stopped: {sw.stop['reason']}", file=sys.stderr)
    print(f"seed-sweep: summary {os.path.join(a['out'], 'summary.md')}")
    return code


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Usage as e:
        print(f"seed-sweep: {e}", file=sys.stderr)
        sys.exit(2)
    except Interrupted as e:  # a signal before the sweep directory exists: nothing was run
        print(f"seed-sweep: interrupted ({signal.Signals(e.args[0]).name}) before any step", file=sys.stderr)
        sys.exit(128 + e.args[0])
