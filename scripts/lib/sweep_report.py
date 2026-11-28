"""The seed sweep's summary, worst case and ledger reader (M5/12 B5, B6a, B4e; D71). Standard
library only, run as `python3 -I`; no network. Commands (scripts/seed-sweep calls them):

  report --out DIR SWEEP_DIR...   DIR/summary.md and DIR/summary.json over one or more sweeps
  cost [SEED_DIR...]              each seed's worst case and the total (default: demo/seeds/*)
  worst DIR                       DIR's worst case alone (scripts/showcase on its run's inputs/)
  spend RUN_ID...                 what the ledger holds for these run ids (exit 1 if unreadable)

A sweep directory (scripts/seed-sweep, B4f): SWEEP_DIR/sweep.json (`arc-seed-sweep` version 1:
mode, head, dirty, budget, stop, and `seeds`, each {name, state, reason?}), the showcase run of
each seed under SWEEP_DIR/<name>/run (read with showcase_report's checked `Record`), each
variant solve under SWEEP_DIR/<name>/solve-<id>/ (argv, stdout, stderr, status, ms, run_id), and
every paid step's ledger run id in a `run_id` file of its step directory (B3c). A live sweep's
costs come from the ledger by run id prefix (`run_id_prefix`, and `<prefix>NN-` for its NN-th
seed), not from those files; an older record without a prefix falls back to the files.

Every byte from a run is untrusted (B5f): decoded as UTF-8 with replacement, local paths
rewritten (<run>, <repo>, ~), control characters replaced, cut at 120 characters with a marker,
and, in summary.md only, Markdown's active characters escaped. A malformed or missing file of
one seed makes that figure (or, for its run record, the whole seed) `unknown`; the summary is
still written.
"""

import json
import os
import pwd
import re
import stat
import sys
from decimal import ROUND_CEILING, ROUND_HALF_EVEN, ROUND_HALF_UP, Decimal, InvalidOperation, localcontext

sys.dont_write_bytecode = True  # no __pycache__ next to the scripts
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from showcase_report import (NUM_RE, Record, Refused, Unread, answer_of, bare, json_value, open_owned, path_of,  # noqa: E402
                             printed_text, same_answer, write_new)

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SEED_NAME_RE = re.compile(r"[a-z0-9-]{1,64}")
RUN_ID_RE = re.compile(r"[A-Za-z0-9._-]{1,128}")
STATES = ("done", "build failed", "calibration refused", "golden refused", "stopped", "not run")
FINISHED = ("done", "build failed", "calibration refused", "golden refused")
MATCH = ("same", "new numbers", "reworded", "both", "subject")
MAX_SEEDS = 32
SWEEP_JSON_CAP = 256 << 10
STREAM = 1 << 20
LEDGER_CAP = 64 << 20
CUT = 120
DIFFERENCES_CUT = 512  # M5/13c C2: the differences cell
DIFFERENCE_ITEM_CUT = 1600  # one listed difference: above arc's 1536-byte line, so not cut in practice
MAX_DIFFERENCES = 8  # arc prints at most 8 `difference` lines (C1)
EQUIVALENCE_REASONS = ("not-equivalent", "equivalence-uncertain")
MICRO = Decimal("0.000001")
SCORE_RE = re.compile(r"-?[0-9]+(\.[0-9]+)?")
USD_RE = re.compile(r"\$([0-9]+\.[0-9]{6})")


# --- untrusted text (B5f) ----------------------------------------------------------------------

def clean(text, subs=(), cut=CUT):
    """Paths rewritten, control characters replaced, cut at `cut` characters with a marker."""
    for path, name in subs:
        if path:
            text = text.replace(path, name)
    text = "".join("�" if (ord(c) < 32 or 127 <= ord(c) < 160 or 0xD800 <= ord(c) < 0xE000) else c
                   for c in text)
    return text if len(text) <= cut else text[:cut] + " [cut]"


MD_ACTIVE = re.compile(r"([\\`|<>\[\]*_&])")  # `&`: no character reference (Codex 13c r1 B2)


def md(value, cut=CUT):
    """A cleaned string (or None) for a Markdown table cell or line: active characters escaped."""
    if value is None:
        return "unknown"
    text = MD_ACTIVE.sub(r"\\\1", clean(str(value), cut=cut))
    return "\\" + text if text.startswith("#") else text


# --- the ledger (B4e) --------------------------------------------------------------------------

def ledger_path(env, platform):
    """`crates/arc-llm/src/budget.rs` `default_ledger_path`: `dirs::state_dir()` else
    `dirs::data_dir()`, then `reasoning-cache/ledger.jsonl`. macOS: ~/Library/Application Support
    (no state dir); Linux: $XDG_STATE_HOME if absolute, else ~/.local/state. The home is $HOME
    if set and not empty, else the passwd entry (`dirs`' rule). None elsewhere."""
    home = env.get("HOME") or ""
    if not home:
        try:
            home = pwd.getpwuid(os.getuid()).pw_dir
        except KeyError:
            return None
    if platform == "darwin":
        base = os.path.join(home, "Library", "Application Support")
    elif platform.startswith("linux"):
        xdg = env.get("XDG_STATE_HOME") or ""
        base = xdg if os.path.isabs(xdg) else os.path.join(home, ".local", "state")
    else:
        return None
    return os.path.join(base, "reasoning-cache", "ledger.jsonl")


class Unreadable(Exception):
    pass


def _no_dups(pairs):
    out = {}
    for k, v in pairs:
        if k in out:
            raise ValueError("duplicate key")
        out[k] = v
    return out


# `ts` as `jiff::Timestamp` parses what the guard writes (RFC 3339 with an offset). Stricter than
# jiff only in rejecting forms the guard never writes, which then fall back to the worst case.
TS_RE = re.compile(r"[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])[Tt ]([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]"
                   r"(\.[0-9]{1,9})?([Zz]|[+-]([01][0-9]|2[0-3]):[0-5][0-9])")
LINE_KEYS = {"v", "ts", "kind", "reservation_id", "run_id", "role", "model", "estimate_micro_usd",
             "cost_micro_usd", "by_model", "unknown_models", "nonstandard"}
U64 = (1 << 64) - 1


def _micro(x):
    return isinstance(x, int) and not isinstance(x, bool) and 0 <= x <= U64


def read_ledger(path):
    """{reservation id: [run_id, amount, open]} for the whole ledger, every complete line checked
    as `budget/ledger.rs` `Ledger::entries` checks it. A last line without its newline (a writer
    mid-append) is ignored. Raises Unreadable on any other problem."""
    if path is None:
        raise Unreadable("no ledger location on this platform")
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError as e:
        raise Unreadable(f"cannot open the ledger: {e.strerror}")
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise Unreadable("the ledger is not a regular file")
        if st.st_size > LEDGER_CAP:
            raise Unreadable("the ledger is larger than 64 MiB")
        chunks, n = [], 0
        while n <= LEDGER_CAP:
            b = os.read(fd, 1 << 20)
            if not b:
                break
            chunks.append(b)
            n += len(b)
        if n > LEDGER_CAP:
            raise Unreadable("the ledger is larger than 64 MiB")
    finally:
        os.close(fd)
    lines = b"".join(chunks).split(b"\n")
    lines.pop()  # "" after the last newline, or a partial line being appended: ignored
    entries = {}
    for i, raw in enumerate(lines, 1):
        try:  # fix r3: json_value (deep nesting is a ValueError too); a non-object is never decoded
            if not raw.lstrip(b" \t\r").startswith(b"{"):
                raise ValueError("not an object")
            rec = json_value(raw.decode("utf-8"), object_pairs_hook=_no_dups)
        except ValueError:
            raise Unreadable(f"ledger line {i} is not one JSON object")
        if not isinstance(rec, dict) or set(rec) - LINE_KEYS or type(rec.get("v")) is not int or rec["v"] != 1:
            raise Unreadable(f"ledger line {i} has an unknown shape or version")
        kind, rid, run = rec.get("kind"), rec.get("reservation_id"), rec.get("run_id")
        if (not isinstance(rec.get("ts"), str) or not TS_RE.fullmatch(rec["ts"]) or "model" not in rec or rec.get("role") not in ("S", "B", "T", "G", "J")
                or not isinstance(rid, str) or not isinstance(run, str) or kind not in ("reserve", "settle", "release")):
            raise Unreadable(f"ledger line {i} lacks a field or has a bad one")
        by_model = rec.get("by_model", {})
        if not isinstance(by_model, dict) or not all(_micro(c) for c in by_model.values()):
            raise Unreadable(f"ledger line {i} has a bad by_model")
        for k in ("estimate_micro_usd", "cost_micro_usd"):
            if k in rec and rec[k] is not None and not _micro(rec[k]):
                raise Unreadable(f"ledger line {i} has a bad {k}")
        if kind == "reserve":
            if rec.get("estimate_micro_usd") is None or rid in entries:
                raise Unreadable(f"ledger line {i}: a reservation without an estimate or seen before")
            entries[rid] = [run, rec["estimate_micro_usd"], True, rec["role"]]
            continue
        cost, e = rec.get("cost_micro_usd"), entries.get(rid)
        if cost is None or e is None or not e[2] or e[0] != run or e[3] != rec["role"]:
            raise Unreadable(f"ledger line {i}: a {kind} without its open reservation")
        if (kind == "release" and (cost != 0 or by_model)) or (kind == "settle" and min(sum(by_model.values()), U64) != cost):
            raise Unreadable(f"ledger line {i}: the cost does not match its kind or by_model")
        e[1], e[2] = cost, False
    return entries


def spend(entries, run_ids):
    """(micro-dollars, open reservations, their estimate) over `run_ids`: settled cost, 0 for a
    released one, the estimate for one still open."""
    total = opened = est = 0
    for run, amount, is_open, _ in entries.values():
        if run in run_ids:
            total += amount
            if is_open:
                opened, est = opened + 1, est + amount
    return total, opened, est


def usd(micro):
    return None if micro is None else str((Decimal(micro) * MICRO).quantize(MICRO))


# --- worst case (B6a) --------------------------------------------------------------------------

CAP_KEYS = {"BUILD_CAP_USD": r"[0-9]+(\.[0-9]{1,6})?", "SERVE_CAP_USD": r"[0-9]+(\.[0-9]{1,6})?",
            "SOLVE_CAP_USD": r"[0-9]+(\.[0-9]{1,6})?", "SERVE_COUNT": r"[1-9]|1[0-2]",
            "SOLVE_STEP": r"solve|transcript", "JUDGE_COMMITTEE": r"[12]",
            "SERVE_RECORD": r"fixtures|off|skip"}


def read_caps(text):
    """caps.env by scripts/showcase's rule: the seven known keys, KEY=VALUE, comments and blank
    lines skipped; Refused otherwise."""
    caps = {}
    for line in text.split("\n"):
        if not line or line.startswith("#"):
            continue
        m = re.fullmatch(r"([A-Z_]+)=([a-z0-9.]+)", line)
        if not m or m.group(1) not in CAP_KEYS or not re.fullmatch(CAP_KEYS[m.group(1)], m.group(2)) or m.group(1) in caps:
            raise Refused("caps.env: a line is not one of the seven KEY=VALUE pairs")
        caps[m.group(1)] = m.group(2)
    if len(caps) != len(CAP_KEYS):
        raise Refused("caps.env: expected the seven keys")
    return caps


def small(path, cap=65536):
    """Bytes of a regular file (no symlink) of at most `cap` bytes; Refused otherwise."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError as e:
        raise Refused(f"cannot open {path}: {e.strerror}")
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise Refused(f"{path} is not a regular file")
        data = os.read(fd, cap + 1)
    finally:
        os.close(fd)
    if len(data) > cap:
        raise Refused(f"{path} is larger than {cap} bytes")
    return data


def worst_case(seed_dir):
    """B6a: SOLVE_CAP + BUILD_CAP + SERVE_COUNT x SERVE_CAP + (SERVE_COUNT - E) x SOLVE_CAP, E the
    variant files byte-equal to query.txt, rounded up to the cent. Returns (Decimal, E, caps)."""
    caps = read_caps(small(os.path.join(seed_dir, "caps.env")).decode("utf-8", "replace"))
    query = small(os.path.join(seed_dir, "query.txt"), 32768)
    rows = small(os.path.join(seed_dir, "variants.tsv"), 1 << 20).decode("utf-8", "replace").split("\n")[1:]
    files = [r.split("\t")[1] for r in rows if r and len(r.split("\t")) > 1]
    n = int(caps["SERVE_COUNT"])
    if len(files) != n or not all(re.fullmatch(r"variants/[0-9]{2}-[a-z0-9-]+\.txt", f) for f in files):
        raise Refused(f"{seed_dir}/variants.tsv does not list SERVE_COUNT variant files")
    e = sum(small(os.path.join(seed_dir, f), 32768) == query for f in files)
    solve, build, serve = (Decimal(caps[k]) for k in ("SOLVE_CAP_USD", "BUILD_CAP_USD", "SERVE_CAP_USD"))
    total = solve + build + n * serve + (n - e) * solve
    return total.quantize(Decimal("0.01"), rounding=ROUND_CEILING), e, caps


def cmd_cost(dirs):
    if not dirs:
        base = os.path.join(REPO, "demo", "seeds")
        dirs = sorted(os.path.join(base, d) for d in os.listdir(base) if os.path.isdir(os.path.join(base, d)))
    total = Decimal(0)
    for d in dirs:
        w, e, caps = worst_case(d)
        n = int(caps["SERVE_COUNT"])
        total += w
        print(f"worst case {os.path.basename(os.path.normpath(d))} ${w} (solve {caps['SOLVE_CAP_USD']} + build "
              f"{caps['BUILD_CAP_USD']} + {n} serves x {caps['SERVE_CAP_USD']} + {n - e} variant solves x "
              f"{caps['SOLVE_CAP_USD']})")
    print(f"total ${total} ({len(dirs)} seeds)")
    return 0


# --- reading a sweep ---------------------------------------------------------------------------

class Tree(Record):
    """A checked, read-only directory (Record's no-follow reads, without a run.json)."""

    def __init__(self, path):  # noqa: super().__init__ reads run.json, which a sweep dir has not
        self.path = os.path.abspath(path)
        self.fd = open_owned(self.path)


def load_sweep(path):
    tree = Tree(path)
    raw, size = tree.read("sweep.json", SWEEP_JSON_CAP + 1)
    if size > SWEEP_JSON_CAP:
        raise Refused(f"{path}/sweep.json is larger than 256 KiB")
    try:
        doc = json_value(raw.decode("utf-8"))  # fix r3: deep nesting is a ValueError too
    except ValueError:
        raise Refused(f"{path}/sweep.json is not valid JSON")
    seeds = doc.get("seeds") if isinstance(doc, dict) else None
    if (doc.get("format"), doc.get("version")) != ("arc-seed-sweep", 1) or not isinstance(seeds, list) \
            or len(seeds) > MAX_SEEDS or doc.get("mode") not in ("replay", "live"):
        raise Refused(f"{path}/sweep.json is not an arc-seed-sweep version 1 record")
    names = set()
    for s in seeds:
        if not isinstance(s, dict) or not isinstance(s.get("name"), str) or not SEED_NAME_RE.fullmatch(s["name"]) \
                or s.get("state") not in STATES or s["name"] in names or not isinstance(s.get("reason", ""), (str, type(None))):
            raise Refused(f"{path}/sweep.json has a seed entry that is not {{name, state, reason}}")
        names.add(s["name"])
    return tree, doc


def merge(sweeps):
    """(name, sweep index, entry) in order of first appearance; a seed finished in two sweeps is
    refused; a stopped or not-run entry yields to the sweep where the seed finished."""
    chosen, order = {}, []
    for i, (_, doc) in enumerate(sweeps):
        for s in doc["seeds"]:
            name = s["name"]
            if name not in chosen:
                order.append(name)
                chosen[name] = (i, s)
                continue
            _, old = chosen[name]
            if old["state"] in FINISHED and s["state"] in FINISHED:
                raise Usage(f"seed {name} finished in more than one sweep")
            if s["state"] in FINISHED or old["state"] not in FINISHED:
                chosen[name] = (i, s)
    return [(n, chosen[n][0], chosen[n][1]) for n in order]


class Usage(Exception):
    pass


FUNC_RE = re.compile(r"^  function: attempt ([0-9]+) (.*) (accepted|failed|interrupted) after ([0-9]+) tr(?:y|ies) \[.*\] in [0-9]+ ms$")
ATTEMPT_RE = re.compile(r"^  attempt ([0-9]+): ")
ROOT_RE = re.compile(r"; root validation (passed|failed|ended) (before stage 1|at stage 1|at stage 2 round [0-9]+) in [0-9]+ ms")
REFUSED_RE = re.compile(r"the lowest pass score (-?[0-9]+(?:\.[0-9]+)?) \(of [0-9]+ pass\) and the highest miss score (-?[0-9]+(?:\.[0-9]+)?) \(of [0-9]+ miss\)")


def score(text):
    """A finite decimal in [-1, 1] as a normalized string, else None."""
    if not SCORE_RE.fullmatch(text):
        return None
    d = Decimal(text)
    return num(d) if -1 <= d <= 1 else None


def num(d):
    s = format(d.normalize(), "f")
    return "0" if s in ("-0", "") else s


def hit_label(stderr, outcome):
    """B5c's hit outcome: `hit fast` / `hit equivalence` by showcase_report's path_of (10b2)."""
    return "hit " + path_of(stderr, outcome)


class Seed:
    """One seed's figures from its sweep directory; any figure it cannot read is None."""

    def __init__(self, tree, sweep_dir, name, entry, ledger, subs, sweep=0, prefix=None):
        """`prefix`: the seed's own run id prefix `<tag>-NN-` (a live sweep with a readable ledger):
        every figure is then the ledger's for the ids under it, whatever the run_id files say."""
        self.name, self.state, self.sweep, self.prefix = name, entry["state"], sweep, prefix
        self.reason = clean(entry["reason"], subs) if entry.get("reason") else None
        self.tree, self.ledger, self.subs = tree, ledger, subs
        self.unknown = None
        self.variants, self.build, self.calibration = [], None, None
        self.solve = {"status": None, "answer": None}
        self.cost = {"solve": None, "build": None, "serves": None, "variant_solves": None, "total": None,
                     "open": 0, "partial": False}
        self.planned = entry.get("variants") if type(entry.get("variants")) is int else None
        if self.state == "not run":
            return
        try:
            os.close(tree.open_dir(name))  # SWEEP_DIR/<name> itself: no symlink followed
            self.rec = Record(os.path.join(sweep_dir, name, "run"))
            self.subs = [(self.rec.path, "<run>"), (os.path.realpath(self.rec.path), "<run>")] + list(subs)
            self.read()
        except (Refused, ValueError, KeyError, IndexError, OSError, AttributeError, TypeError) as e:
            self.unknown = clean(str(e) or type(e).__name__, self.subs)

    def text(self, rel, cap=STREAM):
        try:
            return self.rec.text(rel, cap)
        except Refused:
            return None

    def step_of(self, kind):
        return next((s for s in self.rec.steps if s[3:] == kind), None)

    def status(self, step):
        t = self.text(f"steps/{step}/status", 64)
        return int(t.strip()) if t is not None and re.fullmatch(r"[0-9]{1,3}", t.strip()) else None

    def micro(self, rel_dir, reported=None):
        """A step's cost in micro-dollars: the ledger by its run id, else what arc reported."""
        if self.ledger is not None and self.prefix is not None:  # fix r3, row 7: no run_id file read
            # The showcase's ids are `<prefix><its run tag>-<NN-step>` (scripts/showcase run_step),
            # the variant solves' `<prefix>vsolve-<id>` (seed_sweep.py).
            step = rel_dir.rsplit("/", 1)[-1]
            p, vs = re.escape(self.prefix), self.prefix + "vsolve-"
            if rel_dir.startswith("run/steps/"):
                pat = re.compile(p + r"[A-Za-z0-9._-]+-" + re.escape(step))
                ids = {e[0] for e in self.ledger.values() if pat.fullmatch(e[0]) and not e[0].startswith(vs)}
            else:  # solve-<id>
                ids = {vs + step[len("solve-"):]}
            total, opened, _ = spend(self.ledger, ids)
            self.cost["open"] += opened
            return total
        if self.ledger is not None:
            raw = self.read_text(f"{rel_dir}/run_id", 256)
            rid = raw.strip() if raw else None
            if rid is None or not RUN_ID_RE.fullmatch(rid):
                return None
            total, opened, _ = spend(self.ledger, {rid})
            self.cost["open"] += opened
            return total
        if reported is not None:
            m = USD_RE.search(reported)
            return int(Decimal(m.group(1)) / MICRO) if m else None
        return None

    def read_text(self, rel, cap):
        """A file relative to SWEEP_DIR/<name> (`run/...` or `solve-<id>/...`), or None."""
        try:
            return self.tree.text(f"{self.name}/{rel}", cap)
        except Refused:
            return None

    def read(self):
        rec = self.rec
        self.solve_raw = None
        solve = self.step_of("solve")
        if solve:
            self.solve["status"] = self.status(solve)
            out = self.text(f"steps/{solve}/stdout")
            if self.solve["status"] == 0 and out is not None:
                a = answer_of(out)[1]
                self.solve["answer"] = None if a == "none" else clean(a, self.subs)
                self.solve_raw = None if a == "none" else printed_text(a)
            self.cost["solve"] = self.micro(f"run/steps/{solve}")
        build = self.step_of("build")
        if build:
            self.read_build(build)
        cal = self.step_of("calibrate")
        if cal:
            self.read_calibration(cal)
        rows = rec.variants()  # ids checked there: two digits, unique
        query = rec.read("inputs/query.txt", 32768)[0]
        serves, vsolves = [], []
        for vid, row in rows.items():
            self.variants.append(self.read_variant(vid, row, query, serves, vsolves))
        self.cost["serves"] = sum(serves) if serves and None not in serves else None
        self.cost["variant_solves"] = sum(x for x in vsolves if x is not None) if None not in vsolves else None
        parts = [self.cost[k] for k in ("solve", "build", "serves", "variant_solves")]
        self.cost["partial"] = None in parts
        self.cost["total"] = sum(p for p in parts if p is not None)
        if self.prefix is not None:  # every ledger line of this seed, a step without a directory included
            mine = {e[0] for e in self.ledger.values() if e[0].startswith(self.prefix)}
            self.cost["total"], self.cost["open"], _ = spend(self.ledger, mine)

    def read_build(self, step):
        status = self.status(step)
        stdout, stderr = self.text(f"steps/{step}/stdout") or "", self.text(f"steps/{step}/stderr") or ""
        result = {0: "passed", 3: "passed (stop rule verdict: stop)"}.get(status, f"failed (exit {status})")
        functions, roots, attempts = [], [], None
        if "build summary (D66):" in stderr:
            block = stderr.split("build summary (D66):", 1)[1].split("\n")
            for line in block:
                m = FUNC_RE.match(line)
                if m:
                    functions.append({"attempt": int(m.group(1)), "name": clean(m.group(2), self.subs),
                                      "outcome": m.group(3), "tries": int(m.group(4))})
                m = ATTEMPT_RE.match(line)
                if m:
                    r = ROOT_RE.search(line)
                    roots.append({"attempt": int(m.group(1)), "result": r.group(1) if r else None,
                                  "stage": r.group(2) if r else None})
            attempts = len(roots)
        saved = [clean(l[len("function: "):], self.subs) for l in stdout.split("\n") if l.startswith("function: ")]
        self.build = {"status": status, "result": result, "attempts": attempts, "functions": functions,
                      "roots": roots, "saved": saved}
        spent = next((ln for ln in stdout.split("\n") if re.fullmatch(r"spent: \$[0-9]+\.[0-9]{6} \(.*\)", ln)), "")
        self.cost["build"] = self.micro(f"run/steps/{step}", spent)

    def read_calibration(self, step):
        out, err = self.text(f"steps/{step}/stdout") or "", self.text(f"steps/{step}/stderr") or ""
        cal = {"min_score": None, "pass": [], "miss": [], "refused": None}
        for line in out.split("\n"):
            parts = line.split(" ", 2)
            if len(parts) >= 2 and parts[0] in ("pass", "miss") and score(parts[1]) is not None:
                cal[parts[0]].append(score(parts[1]))
            elif len(parts) == 2 and parts[0] == "min_score":
                cal["min_score"] = score(parts[1])
        if cal["min_score"] is None:  # replay copies calibration.json: no stdout
            try:
                doc = json_value(self.rec.text("calibration.json", 65536))
                v = doc.get("min_score") if isinstance(doc, dict) else None
                cal["min_score"] = score(repr(v)) if isinstance(v, (int, float)) and not isinstance(v, bool) else None
            except (Refused, ValueError):  # deep nesting is a ValueError (json_value; fix r2 row 13, r3)
                pass
        m = REFUSED_RE.search(err)
        if self.status(step) != 0:
            cal["pass"], cal["miss"], cal["min_score"] = [], [], None
            if m and score(m.group(1)) is not None and score(m.group(2)) is not None:
                cal["refused"] = {"lowest_pass": score(m.group(1)), "highest_miss": score(m.group(2))}
        self.calibration = cal

    def differences(self, out):
        """M5/13c C2: T's `difference <text>` lines right after the outcome line of an equivalence
        fallback's stdout (C1), at most MAX_DIFFERENCES, each cleaned and cut at
        DIFFERENCE_ITEM_CUT, and the omitted count: a `differences omitted <n>` line's n plus any
        lines past MAX_DIFFERENCES (an untrusted stdout, Codex r1 M3). A stdout from before 13c
        has none: []."""
        found, omitted = [], 0
        for line in out.split("\n")[1:]:
            if line.startswith("difference "):
                if len(found) < MAX_DIFFERENCES:
                    found.append(clean(line[len("difference "):], self.subs, DIFFERENCE_ITEM_CUT))
                else:
                    omitted += 1
                continue
            m = re.fullmatch(r"differences omitted ([0-9]{1,6})", line)
            if m:
                omitted += int(m.group(1))
            break
        return found, omitted

    def read_variant(self, vid, row, query, serves, vsolves):
        v = {"id": vid, "kind": clean(row.get("kind", "?"), self.subs), "outcome": None, "best": None,
             "answer": None, "s_answer": None, "verdict": None, "cost": None, "solve_cost": None,
             "differences": None, "differences_omitted": 0}
        step = self.step_of(f"serve-{vid}")
        if step is None:
            v["outcome"] = "error" if self.state == "done" else None
            return v
        out, status = self.text(f"steps/{step}/stdout"), self.status(step)
        outcome, answer = answer_of(out or "")
        m = re.fullmatch(r"fallback reason=([a-z-]{1,64})", outcome)
        if status != 0 or out is None or (outcome != "hit" and not m):
            v["outcome"] = "error"
        elif outcome == "hit":
            trace = self.text(f"steps/{step}/stderr")  # None: missing or unreadable (fix r2, row 12)
            v["outcome"] = "hit unknown" if trace is None else hit_label(trace, outcome)
        else:
            v["outcome"] = f"fallback {m.group(1)}"
            if m.group(1) in EQUIVALENCE_REASONS:
                v["differences"], v["differences_omitted"] = self.differences(out)
        b = re.search(r"^scores best=(\S+) ", out or "", re.M)
        v["best"] = score(b.group(1)) if b else None
        # fix r2 (Codex B5): `none` is the no-answer sentinel of a fallback only; a hit's missing
        # line is an Unread and a decoded `"none"` is the cache's answer
        missing = outcome != "hit" and answer == "none"
        v["answer"] = None if missing else clean(answer, self.subs)
        raw = None if missing else answer
        c = self.micro(f"run/steps/{step}", re.search(r"^cost total=\S+", out or "", re.M) and
                       re.search(r"^cost total=\S+", out or "", re.M).group(0))
        v["cost"] = usd(c)
        serves.append(c)  # an errored serve may still have spent
        if v["outcome"] == "error":
            return v
        if v["outcome"].startswith("fallback"):
            v["verdict"], v["s_answer"] = "S", v["answer"]  # B5c: a fallback's answer is S's
            return v
        try:
            same = self.rec.read(f"inputs/{row['file']}", 32768)[0] == query
        except Refused:
            same = False
        if same:
            s_answer, s_raw = self.solve["answer"], self.solve_raw
        else:
            st = self.read_text(f"solve-{vid}/status", 64)
            so = self.read_text(f"solve-{vid}/stdout", STREAM)
            s_answer = s_raw = None
            if st is not None and st.strip() == "0" and so is not None:
                a = answer_of(so)[1]
                s_answer = None if a == "none" else clean(a, self.subs)
                s_raw = None if a == "none" else printed_text(a)
            if st is not None:
                sc = self.micro(f"solve-{vid}")
                v["solve_cost"] = usd(sc)
                vsolves.append(sc)
        v["s_answer"] = s_answer
        v["verdict"] = verdict(raw, s_raw)
        return v


def finite(text):
    """`text` is a finite number in any spelling `Decimal` reads (`1e-8`, `12.50`); not `nan`."""
    try:
        return Decimal(text).is_finite()
    except InvalidOperation:
        return False


def verdict(answer, s_answer):
    """B5c on a hit: correct, rounding, wrong, unparsed or unknown (S's answer missing). A numeric
    mismatch is `rounding` only in one direction (D73, M5/14 P7): S's answer, trailing zeros after
    the decimal point removed, still has at least one decimal place (a nonzero decimal digit), the
    cache's answer (trailing zeros removed) has more decimal places than S's answer as written,
    and the cache's answer rounded ROUND_HALF_UP or ROUND_HALF_EVEN (as J's P5 rule) to S's
    written places equals S's numerically (`6.1425` and `6.145` against `$6.14`; `6.14` against
    `$6.10` is `wrong`). Every other numeric mismatch is `wrong`: an S integer never absorbs a more precise cache answer (`565.04`
    against `565` or `565.0`), and a less precise cache answer is never `rounding` (`6.14` against
    `6.1425`). Each side is stripped by `bare` on its own
    (M5/13 A5), so `$5` against `€5` and `5%` against `$5` are correct. Equal bare forms that are
    finite numbers in any spelling (`1e-8` against `1e-8%`) are correct; otherwise both sides
    are compared through `bare` only when both bare forms are plain decimals, else as given (the
    bare symbols `$` against `€`, or `$a` against `€a`, are unparsed)."""
    if isinstance(answer, Unread):  # M5/15b C2: a cut or unparsed hit line is never correct
        return "unparsed"
    if isinstance(s_answer, Unread):  # fix r2 (Codex B4): a cut S answer is not one to match;
        # fix r3 (Codex r3 #2): S printed no answer line at all: S's answer is missing (unknown)
        return "unknown" if s_answer.why == "missing" else "unparsed"
    if s_answer is None:
        return "unknown"
    if answer is not None and bare(answer) == bare(s_answer) and finite(bare(answer)):
        return "correct"
    if answer is not None and NUM_RE.match(bare(answer)) and NUM_RE.match(bare(s_answer)):
        answer, s_answer = bare(answer), bare(s_answer)
    if answer is not None and same_answer(answer, s_answer):
        return "correct"
    if answer is None or not (NUM_RE.match(answer) and NUM_RE.match(s_answer)):
        return "unparsed"
    try:
        with localcontext() as ctx:
            ctx.prec = 2 * (len(answer) + len(s_answer)) + 10
            places = lambda d: max(0, -d.normalize().as_tuple().exponent)
            # S must show a nonzero decimal digit (normalized); the rounding is to the places
            # S displayed, so `6.14` against `$6.10` stays `wrong`.
            shown = max(0, -Decimal(s_answer).as_tuple().exponent)
            nonzero, places_here = places(Decimal(s_answer)), places(Decimal(answer))
            # Half up or half to even, as J's P5 rule accepts either (`6.145` against `$6.14`).
            unit = Decimal(1).scaleb(-shown)
            rounds_to = any(Decimal(answer).quantize(unit, rounding=mode) == Decimal(s_answer)
                            for mode in (ROUND_HALF_UP, ROUND_HALF_EVEN))
            if nonzero >= 1 and places_here > shown and rounds_to:
                return "rounding"
    except InvalidOperation:
        return "unparsed"
    return "wrong"


# --- totals (B5d, B5e) -------------------------------------------------------------------------

def stats(values):
    """count, min, quartiles (linear interpolation between closest ranks, inclusive), max, sorted."""
    xs = sorted(Decimal(x) for x in values)
    out = {"count": len(xs), "min": None, "q1": None, "median": None, "q3": None, "max": None,
           "sorted": [num(x) for x in xs]}
    if xs:
        def q(k):
            p = Decimal(len(xs) - 1) * k / 4
            i = int(p)
            return xs[i] + (xs[min(i + 1, len(xs) - 1)] - xs[i]) * (p - i)
        out.update(min=num(xs[0]), q1=num(q(1)), median=num(q(2)), q3=num(q(3)), max=num(xs[-1]))
    return out


def mean(values):
    if not values:
        return None
    return usd(int((Decimal(sum(values)) / len(values)).quantize(Decimal(1), rounding=ROUND_HALF_UP)))


PREFIX_RE = re.compile(r"sw-[0-9]{8}T[0-9]{6}Z-[0-9]{1,10}-[0-9a-f]{6}-")


def sweep_spend(doc, ledger):
    """B5d over every paid step of one live sweep, whatever its seeds' states or records (fix r2,
    row 8): (total, open reservations, variant solves) in micro-dollars over the ledger lines whose
    run id has the sweep's prefix; None without a ledger or a prefix (replay, older records)."""
    prefix = doc.get("run_id_prefix")  # exactly the form seed_sweep.py writes (Codex r2 M3)
    if ledger is None or not isinstance(prefix, str) or not PREFIX_RE.fullmatch(prefix):
        return None
    mine = {e[0] for e in ledger.values() if e[0].startswith(prefix)}
    vs = {r for r in mine if re.fullmatch(re.escape(prefix) + r"[0-9]{2}-vsolve-[0-9]{2}", r)}
    total, opened, _ = spend(ledger, mine)
    return total, opened, spend(ledger, vs)[0]


def seed_prefix(doc, name, ledger):
    """`<run_id_prefix>NN-`, NN the seed's place in its sweep (seed_sweep.py `Sweep.seed`), or None
    (replay, no readable ledger, no prefix in the runner's form)."""
    prefix = doc.get("run_id_prefix")
    if ledger is None or not isinstance(prefix, str) or not PREFIX_RE.fullmatch(prefix):
        return None
    return f"{prefix}{[s['name'] for s in doc['seeds']].index(name) + 1:02d}-"


def totals(seeds, by_sweep=()):
    t = {"served": 0, "excluded": {"error": 0, "seeds": {}, "variants": {}},
         "hit_rate": {"num": 0, "den": 0}, "hit_rate_by_kind": {k: {"num": 0, "den": 0} for k in MATCH},
         "wrong_hit_rate": {"num": 0, "den": 0}, "beside": {"rounding": 0, "unparsed": 0, "unknown": 0},
         "unparsed": [], "unexpected_hits": [], "false_fallback_rate": {"num": 0, "den": 0},
         "fallback_reasons": {}}
    scores = {k: [] for k in ("match", "near miss", "unrelated", "dev pass", "dev miss")}
    below = {k: [0, 0] for k in scores}
    refused, builds, hit_costs, fb_costs, vsolve, per_seed, total, opened = [], [], [], [], [], {}, 0, 0
    by_sweep = list(by_sweep)
    for i, figures in enumerate(by_sweep):  # a live sweep with a readable ledger: every paid step's id
        if figures is not None:
            total, opened, vsolve = total + figures[0], opened + figures[1], vsolve + [figures[2]]
    for s in seeds:
        ms = s.calibration["min_score"] if s.calibration else None
        from_seeds = s.sweep >= len(by_sweep) or by_sweep[s.sweep] is None  # else the ledger's figures above
        if s.unknown is None and s.state != "not run":
            per_seed[s.name] = usd(s.cost["total"])
            if from_seeds:
                total += s.cost["total"]
                opened += s.cost["open"]
                vsolve += [int(Decimal(v["solve_cost"]) / MICRO) for v in s.variants if v["solve_cost"] is not None]
            if s.cost["build"] is not None:
                builds.append(s.cost["build"])
        if s.calibration and s.calibration["refused"]:
            refused.append(dict({"seed": s.name}, **s.calibration["refused"]))
        if s.state != "done" or s.unknown is not None:
            key = "unknown" if s.unknown is not None else s.state
            t["excluded"]["seeds"][key] = t["excluded"]["seeds"].get(key, 0) + 1
            k = len(s.variants) if s.variants else (s.planned if s.state == "not run" else 0)
            if k and s.unknown is None:
                t["excluded"]["variants"][key] = t["excluded"]["variants"].get(key, 0) + k
            continue
        for label in ("pass", "miss"):
            for x in s.calibration[label] if s.calibration else []:
                scores[f"dev {label}"].append(x)
                if ms is not None:
                    below[f"dev {label}"][1] += 1
                    below[f"dev {label}"][0] += Decimal(x) < Decimal(ms)
        for v in s.variants:
            if v["outcome"] in (None, "error"):
                t["excluded"]["error"] += 1
                continue
            t["served"] += 1
            is_hit = v["outcome"].startswith("hit")
            cls = "match" if v["kind"] in MATCH else v["kind"]
            if v["best"] is not None and cls in scores:
                scores[cls].append(v["best"])
                if ms is not None:
                    below[cls][1] += 1
                    below[cls][0] += Decimal(v["best"]) < Decimal(ms)
            c = None if v["cost"] is None else int(Decimal(v["cost"]) / MICRO)
            if c is not None:
                (hit_costs if is_hit else fb_costs).append(c)
            if cls == "match":
                t["hit_rate"]["den"] += 1
                t["hit_rate_by_kind"][v["kind"]]["den"] += 1
                t["false_fallback_rate"]["den"] += 1
                if is_hit:
                    t["hit_rate"]["num"] += 1
                    t["hit_rate_by_kind"][v["kind"]]["num"] += 1
                else:
                    t["false_fallback_rate"]["num"] += 1
                    r = v["outcome"].split(" ", 1)[1]
                    t["fallback_reasons"][r] = t["fallback_reasons"].get(r, 0) + 1
            if is_hit:
                t["wrong_hit_rate"]["den"] += 1
                t["wrong_hit_rate"]["num"] += v["verdict"] == "wrong"
                if v["verdict"] in t["beside"]:
                    t["beside"][v["verdict"]] += 1
                item = {"seed": s.name, "id": v["id"], "kind": v["kind"], "answer": v["answer"], "s_answer": v["s_answer"]}
                if v["verdict"] == "unparsed":
                    t["unparsed"].append(item)
                if cls != "match":
                    t["unexpected_hits"].append(item)
    t["cost"] = {"total": usd(total), "open": opened,
                 "per_build": {"count": len(builds), "mean": mean(builds), "min": usd(min(builds)) if builds else None,
                               "max": usd(max(builds)) if builds else None},
                 "per_serve": {"hit": {"count": len(hit_costs), "mean": mean(hit_costs)},
                               "fallback": {"count": len(fb_costs), "mean": mean(fb_costs)}},
                 "variant_solves": usd(sum(vsolve)), "per_seed": per_seed}
    sc = {k: dict(stats(v), below_min_score=below[k][0], with_min_score=below[k][1]) for k, v in scores.items()}
    sc["refused"] = refused
    return t, sc


# --- output ------------------------------------------------------------------------------------

def rate(r):
    pct = f"{Decimal(100 * r['num']) / r['den']:.1f}%" if r["den"] else "n/a"
    return f"{r['num']} / {r['den']} ({pct})"


def money(x):
    return "unknown" if x is None else f"${x}"


def differences_cell(v):
    """M5/13c C2: the seed table's last cell: `-` unless the row is an equivalence fallback, then
    T's differences joined with ` / ` (and the omitted count), `none printed` without any. The
    cleaned differences are cut first, with a mark, so that they and the count fit in
    DIFFERENCES_CUT characters (the count stays visible, Codex 13c r1 m6); then the cell is
    Markdown-escaped."""
    if v["differences"] is None:
        return "-"
    count = f"{v['differences_omitted']} more omitted" if v["differences_omitted"] else ""
    if not v["differences"] and not count:
        return "none printed"
    # an empty printed difference stays visible (Codex 13c r2 #3)
    text = " / ".join(d or "(empty)" for d in v["differences"])
    if text:
        text = clean(text, cut=DIFFERENCES_CUT - (len(" / " + count) if count else 0))
    cell = " / ".join(part for part in (text, count) if part)
    return md(cell, cut=len(cell))


def write_md(sweeps_meta, seeds, t, sc):
    L = ["# Seed sweep summary", "", "Sweeps:", ""]
    for i, m in enumerate(sweeps_meta):
        L.append(f"- {i}: {md(m['path'])}: mode {md(m['mode'])}, head {md(m['head'])}, dirty {md(m['dirty'])}, "
                 f"budget {md(m['budget'])}, stop {md(m['stop'])}; costs: {md(m['cost_source'])}; "
                 f"the runner's spend: {md(m.get('runner_spend'))}")
    c = t["cost"]
    ex = t["excluded"]
    L += ["", "## Totals", "",
          f"- served variants: {t['served']} (excluded and not in any rate: {ex['error']} error variants; seeds "
          + (", ".join(f"{md(k)} {n}" for k, n in sorted(ex["seeds"].items())) or "none") + "; their variants "
          + (", ".join(f"{md(k)} {n}" for k, n in sorted(ex["variants"].items())) or "none") + ")",
          f"- hit rate (match class): {rate(t['hit_rate'])}; per kind: "
          + ", ".join(f"{k} {rate(r)}" for k, r in t["hit_rate_by_kind"].items()),
          f"- wrong-hit rate: {rate(t['wrong_hit_rate'])}; beside it: rounding {t['beside']['rounding']}, "
          f"unparsed {t['beside']['unparsed']}, unknown {t['beside']['unknown']}",
          f"- false-fallback rate (match class): {rate(t['false_fallback_rate'])}; by reason: "
          + (", ".join(f"{md(k)} {n}" for k, n in sorted(t["fallback_reasons"].items())) or "none"),
          f"- cost: total {money(c['total'])} ({c['open']} open reservations counted at their estimate); per build "
          f"mean {money(c['per_build']['mean'])}, min {money(c['per_build']['min'])}, max {money(c['per_build']['max'])} "
          f"over {c['per_build']['count']}; per serve mean {money(c['per_serve']['hit']['mean'])} for hits, "
          f"{money(c['per_serve']['fallback']['mean'])} for fallbacks; variant solves {money(c['variant_solves'])}", ""]
    for title, items in (("Unparsed hits", t["unparsed"]), ("Hits on near-miss or unrelated variants", t["unexpected_hits"])):
        L += [f"### {title}", ""] + ([f"- {md(x['seed'])} {md(x['id'])} ({md(x['kind'])}): answer {md(x['answer'])}, "
                                      f"S {md(x['s_answer'])}" for x in items] or ["none"]) + [""]
    L += ["## Score distributions (IS1 best; the summary proposes no threshold)", "",
          "| class | count | min | q1 | median | q3 | max | below own min_score | sorted |", "|---|---|---|---|---|---|---|---|---|"]
    for k in ("match", "near miss", "unrelated", "dev pass", "dev miss"):
        x = sc[k]
        L.append(f"| {k} | {x['count']} | {md(x['min'])} | {md(x['q1'])} | {md(x['median'])} | {md(x['q3'])} | "
                 f"{md(x['max'])} | {x['below_min_score']} / {x['with_min_score']} | {' '.join(x['sorted'])} |")
    L += ["", "Refused calibrations (lowest pass, highest miss): "
          + (", ".join(f"{md(r['seed'])} {md(r['lowest_pass'])} / {md(r['highest_miss'])}" for r in sc["refused"]) or "none"), ""]
    for s in seeds:
        L += [f"## Seed {md(s.name)}", "", f"- state: {md(s.state)}" + (f" ({md(s.reason)})" if s.reason else "")]
        if s.unknown is not None:
            L += [f"- figures unknown: {md(s.unknown)}", ""]
            continue
        if s.state == "not run":
            L.append("")
            continue
        b = s.build
        if b:
            L.append(f"- build: {md(b['result'])}, attempts {md(b['attempts'])}, functions saved {len(b['saved'])}: "
                     + (", ".join(md(f) for f in b["saved"]) or "none"))
            for f in b["functions"]:
                L.append(f"  - attempt {f['attempt']} function {md(f['name'])}: {f['outcome']} after {f['tries']} tries")
            for r in b["roots"]:
                L.append(f"  - attempt {r['attempt']} root validation: {md(r['result'])} {md(r['stage'])}")
        cal = s.calibration
        if cal:
            L.append(f"- calibration: min_score {md(cal['min_score'])}; dev pass {' '.join(cal['pass']) or 'none'}; "
                     f"dev miss {' '.join(cal['miss']) or 'none'}"
                     + (f"; refused (lowest pass {md(cal['refused']['lowest_pass'])}, highest miss "
                        f"{md(cal['refused']['highest_miss'])})" if cal["refused"] else ""))
        co = s.cost
        L.append(f"- S's answer to the seed: {md(s.solve['answer'])}")
        L.append(f"- cost: solve {money(usd(co['solve']))}, build {money(usd(co['build']))}, serves "
                 f"{money(usd(co['serves']))}, variant solves {money(usd(co['variant_solves']))}, total "
                 f"{money(usd(co['total']))}" + (" (partial: some parts unknown)" if co["partial"] else "")
                 + (f", {co['open']} open reservations" if co["open"] else ""))
        if s.variants:
            L += ["", "| id | kind | outcome | best | answer | S's answer | verdict | serve cost | solve cost | T's differences |",
                  "|---|---|---|---|---|---|---|---|---|---|"]
            for v in s.variants:
                L.append(f"| {md(v['id'])} | {md(v['kind'])} | {md(v['outcome'])} | {md(v['best'])} | {md(v['answer'])} | "
                         f"{md(v['s_answer'])} | {md(v['verdict'])} | {money(v['cost'])} | {money(v['solve_cost'])} | "
                         f"{differences_cell(v)} |")
        L.append("")
    return "\n".join(L)


def seed_json(s, idx):
    co = dict(s.cost)
    for k in ("solve", "build", "serves", "variant_solves", "total"):
        co[k] = usd(co[k])
    return {"name": s.name, "sweep": idx, "state": s.state, "reason": s.reason, "unknown": s.unknown,
            "solve": s.solve, "build": s.build, "calibration": s.calibration, "cost": co, "variants": s.variants}


def cmd_report(args):
    if len(args) < 3 or args[0] != "--out":
        raise Usage("usage: sweep_report.py report --out DIR SWEEP_DIR...")
    out, paths = args[1], args[2:]
    sweeps = [load_sweep(p) for p in paths]
    seen = set()  # one sweep named twice would count its ledger lines twice (Codex r2 M4)
    for (tree, doc) in sweeps:
        ident = [os.path.realpath(tree.path)] + ([doc["run_id_prefix"]] if isinstance(doc.get("run_id_prefix"), str) else [])
        if seen & set(ident):
            raise Usage(f"a sweep is named twice (same directory or run id prefix): {clean(tree.path)}")
        seen.update(ident)
    chosen = merge(sweeps)
    home = os.environ.get("HOME", "")
    base = [(REPO, "<repo>")] + ([(home.rstrip("/"), "~")] if len(home) > 1 else [])
    meta, ledgers = [], []
    for (tree, doc), p in zip(sweeps, paths):
        ledger, source = None, "reported"
        if doc["mode"] == "live":
            try:
                ledger, source = read_ledger(ledger_path(os.environ, sys.platform)), "ledger"
            except Unreadable as e:
                source = f"reported (ledger unreadable: {e})"
        ledgers.append(ledger)
        meta.append({"path": clean(tree.path, base), "mode": doc["mode"], "head": clean(str(doc.get("head")), base),
                     "dirty": doc.get("dirty") is True, "budget": clean(str(doc.get("budget")), base),
                     "stop": clean(json.dumps(doc.get("stop")), base), "cost_source": source,
                     "runner_spend": clean(json.dumps(doc.get("spend")), base)})
    seeds = [Seed(sweeps[i][0], sweeps[i][0].path, name, entry, ledgers[i], base, i, seed_prefix(sweeps[i][1], name, ledgers[i]))
             for name, i, entry in chosen]
    t, sc = totals(seeds, [sweep_spend(doc, ledger) for (_, doc), ledger in zip(sweeps, ledgers)])
    os.makedirs(out, mode=0o700, exist_ok=True)
    doc = {"format": "arc-seed-sweep-summary", "version": 1, "sweeps": meta,
           "seeds": [seed_json(s, i) for s, (_, i, _) in zip(seeds, chosen)], "totals": t, "scores": sc}
    write_new(os.path.join(out, "summary.json"), (json.dumps(doc, indent=1, ensure_ascii=False) + "\n").encode("utf-8"))
    write_new(os.path.join(out, "summary.md"), write_md(meta, seeds, t, sc).encode("utf-8"))
    return 0


def cmd_spend(run_ids):
    if not run_ids or not all(RUN_ID_RE.fullmatch(r) for r in run_ids):
        raise Usage("usage: sweep_report.py spend RUN_ID...")
    try:
        entries = read_ledger(ledger_path(os.environ, sys.platform))
    except Unreadable as e:
        print(f"ledger unreadable: {e}")
        return 1
    total, opened, est = spend(entries, set(run_ids))
    print(f"spend ${usd(total)} open {opened} (estimate ${usd(est)})")
    return 0


def main(argv):
    if not argv:
        raise Usage("usage: sweep_report.py report|cost|spend ...")
    cmd, rest = argv[0], argv[1:]
    if cmd == "report":
        return cmd_report(rest)
    if cmd == "cost":
        return cmd_cost(rest)
    if cmd == "spend":
        return cmd_spend(rest)
    if cmd == "worst":
        if len(rest) != 1:
            raise Usage("usage: sweep_report.py worst DIR")
        print(worst_case(rest[0])[0])
        return 0
    raise Usage(f"unknown command {clean(cmd)}")


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Usage as e:
        print(f"sweep report: {e}", file=sys.stderr)
        sys.exit(2)
    except Refused as e:
        print(f"sweep report: refused: {e}", file=sys.stderr)
        sys.exit(2 if sys.argv[1:2] in (["cost"], ["worst"]) else 1)
