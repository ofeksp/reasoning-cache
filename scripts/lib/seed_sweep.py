"""The seed sweep runner (M5/12 B4, D71): the showcase flow over many seeds under a budget, S's
answer to every hit, one record and one summary. Standard library only, run as `python3 -I` by
scripts/seed-sweep (its header has the usage). Every paid step runs in scripts/showcase or here
as `arc solve`, each under its seed's caps.env cap with its own ledger run id (B3c, B4c).

Live, the sweep builds arc itself once (D75 b: `cargo build --release --locked -p arc-cli` on a
clean tree at HEAD), keeps a private copy in the sweep directory, records its identity (revision,
SHA-256) in sweep.json and hands that copy and identity to every seed's showcase
(ARC_SHOWCASE_ARC_REVISION, ARC_SHOWCASE_ARC_SHA256); every variant solve runs the same copy. Before
each seed and each variant solve the copy's hash and HEAD are checked again (a mismatch: Stop).

Children run in their own process group (`start_new_session`), so on SIGINT or SIGTERM the
sweep stops exactly the groups it started (never a kill by name or pattern, B4g): SIGTERM to the
group, a grace period, SIGKILL, then it waits until no member is left.
"""

import json
import os
import tempfile
import re
import signal
import subprocess
import sys
import time
from decimal import Decimal, InvalidOperation

sys.dont_write_bytecode = True  # no __pycache__ next to the scripts
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from showcase_report import (GOLDEN_REFUSED, Record, Refused, answer_of, cargo_executable, read_cargo_stream,  # noqa: E402
                             sha256_regular, write_new)
from sweep_report import (FUNC_RE, MAX_SEEDS, MICRO, REPO, SEED_NAME_RE, Unreadable,  # noqa: E402
                          Usage, cmd_report, ledger_path, read_caps, read_ledger, spend, worst_case)

REFUSED_ENV = re.compile(r"ANTHROPIC_BASE_URL|ARC_MODEL_.*|ARC_EFFORT_.*|ARC_MAX_TOKENS_.*|ARC_RECORD|ARC_FIXTURES_DIR")
BUDGET_RE = re.compile(r"[0-9]+(\.[0-9]{1,6})?")
STREAM = 64 << 20  # a build's stderr (its trace) is read whole: the D66 summary is at its end
BUILD_ENV = ("PATH", "HOME", "RUSTUP_HOME", "CARGO_HOME", "TMPDIR")  # fix r2: the live build's whole environment
# Seconds between SIGTERM and SIGKILL of a child's group. Longer than arc's own cleanup after a
# signal: `crates/arc-host/src/container.rs` `ContainerJobs::stop_all` waits up to its GRACE (30 s)
# + 5 s = 35 s for the container runtime, whose CLI runs in its own process group (runner.rs), so
# a SIGKILL before then could leave that cleanup running after the sweep exits (fix r2, row 9).
GRACE = 45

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


def run_child(argv, env, out, err, cwd=None):
    """The child's exit status (negative: the signal that ended it); Interrupted on a signal to the
    sweep, after the child's whole group is gone."""
    check_pending()
    with (open(out, "wb") if isinstance(out, str) else os.fdopen(os.dup(out.fileno()), "wb")) as o, \
            (open(err, "wb") if err else open(os.devnull, "wb")) as e:
        p = subprocess.Popen(argv, env=env, stdin=subprocess.DEVNULL, stdout=o, stderr=e if err else subprocess.STDOUT,
                             start_new_session=True, cwd=cwd)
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
    # A signal that arrived while the child was waited on (the wait returned its status first) is
    # seen here, while the seed is still current: it ends `stopped`, never `done` (fix r3, row 3).
    check_pending()
    return rc


def build_result(stderr, status):
    """B4d: the reason a failed build is a result (`build failed`), or None (a stop)."""
    if MONTHLY_CAP_RE.search(stderr):
        return None
    if re.search(r"^also: ", stderr, re.M):  # build.rs: "{failure}\nalso: {error}" (recording, run end)
        return None  # checked before any result rule: a second failure is a stop (fix r2, row 6)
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
    return "the build's own checks failed (a function or the root validation; D66 summary)"


def classify(run_dir, rc):
    """B4d after a seed's showcase: ("done", None), a result ("build failed" | "calibration
    refused" | "golden refused", reason) or ("stop", reason)."""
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
        # B3a (fix r3, row 2): S answered, but its answer line is not lossless; the showcase
        # recorded why in run.json and stopped before the build. Read from the record, not stderr.
        refused = rec.run.get("golden_refused")
        if (rc == 1 and isinstance(refused, str) and refused in GOLDEN_REFUSED
                and [x[3:] for x in rec.steps] == ["solve"]):
            return "golden refused", GOLDEN_REFUSED[refused]
    except Refused as e:
        return "stop", f"the showcase left no readable record ({e})"
    if rc != 0:
        return "stop", f"the showcase exited {rc} (see showcase.log)"
    return "done", None


def sha256_of(path):
    """D75 b: a regular file's SHA-256 (one read of the file, bounded by its size); None when it is
    not a regular file (a symlink, a FIFO: refused without blocking, fix r2) or cannot be read."""
    return sha256_regular(path)


def tree_clean():
    """D75 b: nothing modified, staged or untracked (ignored files do not count) in the repository,
    and (fix r2, Codex M1) no tracked file marked assume-unchanged (a lower-case `git ls-files -v`
    tag) or skip-worktree (`S`, `s`), whose edits git status does not show."""
    if git("status", "--porcelain", "--untracked-files=all") != "":
        return False
    tags = git("ls-files", "-v")
    return tags is not None and not re.search(r"(?m)^[a-zS]", tags)


def out_allowed(out):
    """D75 b: OUT (absolute, normalised) is outside the repository or at a path git ignores, so the
    sweep's own output never makes the tree dirty."""
    d, rest = out, []
    while not os.path.isdir(d):
        parent = os.path.dirname(d)
        if parent == d:
            return False
        rest.insert(0, os.path.basename(d))
        d = parent
    full, repo = os.path.join(os.path.realpath(d), *rest), os.path.realpath(REPO)
    # fix r2 (tests m7): realpath keeps the case as typed, so on a case-insensitive filesystem a
    # path inside the repository can fail the prefix test; git, run from the existing part, names
    # the work tree it is in, compared by file identity. Fix r3 (Codex r2 M2): each path git reads
    # starts with ./, so a first name such as `:(top)runs` is a name, never pathspec magic
    top = git_in(d, "rev-parse", "--show-toplevel")
    if top is not None and same_file(top, repo):
        if not rest:
            return False if same_file(d, repo) else git_in(d, "check-ignore", "-q", "--", ".") is not None
        return git_in(d, "check-ignore", "-q", "--", os.path.join(".", *rest)) is not None
    if full == repo:
        return False
    if not full.startswith(repo + os.sep):
        return True
    return git("check-ignore", "-q", "--", os.path.join(".", os.path.relpath(full, repo))) is not None


def same_file(a, b):
    try:
        return os.path.samefile(a, b)
    except OSError:
        return False


class Sweep:
    def __init__(self, a):
        self.a, self.out = a, a["out"]
        self.mode, self.budget = ("live" if a["live"] else "replay"), a["budget"]
        self.entries = [{"name": n, "state": "not run", "reason": None, "variants": a["counts"].get(n),
                         "worst_case": str(a["worst"][n])} for n, _ in a["seeds"]]
        self.stop, self.spent = None, {"usd": "0.000000", "source": "replay (free)", "open": 0}
        # Every ledger run id of this sweep starts with "<tag>-": the showcase's steps
        # (ARC_SHOWCASE_RUN_ID "<tag>-NN-") and the variant solves ("<tag>-NN-vsolve-<id>").
        self.tag = f"sw-{time.strftime('%Y%m%dT%H%M%SZ', time.gmtime())}-{os.getpid()}-{os.urandom(3).hex()}"
        self.head = git("rev-parse", "HEAD") or "unknown"
        self.dirty = bool(git("status", "--porcelain"))
        self.arc, self.identity = a["arc"], None  # live: the sweep's verified copy and its identity (D75 b)

    def write(self):
        doc = {"format": "arc-seed-sweep", "version": 1, "mode": self.mode, "head": self.head, "dirty": self.dirty,
               "budget": self.budget, "run_id_prefix": self.tag + "-", "spend": self.spent, "stop": self.stop,
               "seeds": self.entries}
        if self.identity is not None:
            doc["arc"] = self.identity
        tmp = os.path.join(self.out, "sweep.json.tmp")
        if os.path.lexists(tmp):
            os.unlink(tmp)
        write_new(tmp, (json.dumps(doc, indent=1) + "\n").encode("utf-8"))
        os.replace(tmp, os.path.join(self.out, "sweep.json"))

    def spent_usd(self):
        """B4e: the ledger's figure over every run id the sweep assigned (all start with its tag, so
        a step whose run_id file is missing or spoiled is still counted, fix r2 row 3), or, if the
        ledger cannot be read, every started seed at the worst case admitted for it before it
        started (never re-read from its source directory, fix r2 row 4)."""
        if self.mode == "replay":
            return Decimal(0)
        try:
            entries = read_ledger(ledger_path(os.environ, sys.platform))
            mine = {e[0] for e in entries.values() if e[0].startswith(self.tag + "-")}
            micro, opened, _ = spend(entries, mine)
            usd = Decimal(micro) * MICRO
            self.spent = {"usd": str(usd.quantize(MICRO)), "source": "ledger", "open": opened}
        except Unreadable as e:
            usd = sum((Decimal(x["worst_case"]) for x in self.entries if x["state"] != "not run"), Decimal(0))
            self.spent = {"usd": str(usd.quantize(MICRO)), "source": f"worst case (ledger unreadable: {e})", "open": 0}
        return usd

    def build_arc(self):
        """D75 b, live: build arc at HEAD of the clean tree (the build sees no key), check HEAD and
        the tree did not change meanwhile, keep a private owner-only copy in the sweep directory
        and record its identity. Any failure stops the sweep before its first paid step."""
        rev = git("rev-parse", "--verify", "HEAD")
        if not rev or not re.fullmatch(r"[0-9a-f]{40}", rev):
            raise Stop("cannot read HEAD")
        print(f"seed-sweep: building arc at {rev}", flush=True)
        argv = ["cargo", "build", "--release", "--locked", "-p", "arc-cli", "--target-dir", os.path.join(REPO, "target"),
                "--message-format=json-render-diagnostics"]
        # fix r2 (security m3): only what cargo and rustup need; no RUSTFLAGS, RUSTC_WRAPPER,
        # CARGO_BUILD_*, CARGO_TARGET_*, CARGO_PROFILE_* (they change the binary under HEAD's name)
        env = {k: v for k, v in os.environ.items() if k in BUILD_ENV}
        # an anonymous file held across the build (Codex r2 #1: no path under --out to swap)
        with tempfile.TemporaryFile() as messages:
            rc = run_child(argv, env, messages, os.path.join(self.out, "build.log"),
                           cwd=REPO)  # this checkout's arc-cli, whatever the caller's directory (Codex r1a B2)
            if rc != 0:
                raise Stop(f"the release build of arc exited {rc} (see build.log)")
            if git("rev-parse", "--verify", "HEAD") != rev or not tree_clean():
                raise Stop("HEAD moved or the tree changed during the build (binary of unknown revision)")
            # fix r2 (Codex B2): the executable cargo reports it built, never a fixed path (a cargo
            # config's `build.target` leaves an older target/release/arc behind)
            messages.seek(0)
            text = read_cargo_stream(messages)
        built = None if text is None else cargo_executable(text)
        if built is None:
            raise Stop("the build reported no single arc executable (binary of unknown location)")
        dst = os.path.join(self.out, "arc.bin")  # not a seed name ([a-z0-9-]): no collision (Codex r1a M5)
        with open(built, "rb") as src:
            fd = os.open(dst, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o700)
            with os.fdopen(fd, "wb") as f:
                for chunk in iter(lambda: src.read(1 << 20), b""):
                    f.write(chunk)
        sha = sha256_of(dst)
        if sha is None:  # Codex r2 #3: never an identity without a hash
            raise Stop("cannot hash the sweep's arc copy")
        self.arc, self.identity = dst, {"revision": rev, "sha256": sha}
        self.head, self.dirty = rev, False
        self.write()

    def check_arc(self, before):
        """D75 b, live: before a paid step, HEAD is still the copy's revision and the copy is unchanged."""
        if self.identity is None:
            return
        if git("rev-parse", "--verify", "HEAD") != self.identity["revision"]:
            raise Stop(f"HEAD moved from {self.identity['revision']}, the revision of the sweep's arc (before {before})")
        if sha256_of(self.arc) != self.identity["sha256"]:
            raise Stop(f"the sweep's arc copy no longer matches its recorded SHA-256 (before {before})")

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
                "--arc", self.arc] + (["--live"] if self.mode == "live" else ["--replay", os.path.join(a["replay"], name)])
        log = os.path.join(base, "showcase.log")
        print(f"seed-sweep: {name}: showcase", flush=True)
        extra = {"ARC_SHOWCASE_RUN_ID": prefix}
        if self.mode == "live":  # the showcase refuses a snapshot above it before any paid step (fix r3, row 1)
            extra["ARC_SHOWCASE_ADMITTED_USD"] = str(a["worst"][name])
            # D75 b: the verified copy and its identity; the showcase checks the hash, HEAD and the tree
            extra["ARC_SHOWCASE_ARC_REVISION"] = self.identity["revision"]
            extra["ARC_SHOWCASE_ARC_SHA256"] = self.identity["sha256"]
        rc = run_child(argv, self.env(extra), log, None)
        state, reason = classify(os.path.join(base, "run"), rc)
        if state == "stop":
            raise Stop(reason)
        self.admitted_caps(base)  # a result too: nothing is accepted from caps never admitted
        if state != "done":
            entry.update(state=state, reason=reason)
            return
        self.variant_solves(entry, base, prefix)
        entry.update(state="done", reason=None)

    def admitted_caps(self, base):
        """The run's snapshot caps are the ones the budget rule admitted for the seed, else Stop."""
        rec = Record(os.path.join(base, "run"), strict=False)
        if read_caps(rec.text("inputs/caps.env", 65536)) != self.a["caps"][os.path.basename(base)]:
            raise Stop("the run's caps.env differs from the one the budget rule admitted")

    def variant_solves(self, entry, base, prefix):
        """B4c: S's answer to every hit whose variant is not byte-equal to the seed's query."""
        run = os.path.join(base, "run")
        rec = Record(run, strict=False)
        query = rec.read("inputs/query.txt", 32768)[0]
        cap = self.a["caps"][os.path.basename(base)]["SOLVE_CAP_USD"]  # the snapshot's, checked by admitted_caps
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
            self.check_arc(f"the variant solve {vid}")
            d = os.path.join(base, f"solve-{vid}")
            os.mkdir(d, 0o700)
            argv = [self.arc, "solve", "--question", os.path.join(run, "inputs", file),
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
    return git_in(REPO, *args)


def git_in(where, *args):
    try:
        return subprocess.run(["git", "-C", where, *args], capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def listdir(path):
    try:
        return sorted(os.listdir(path))
    except OSError:
        return []


def parse(argv):
    a = {"live": False, "replay": None, "out": None, "budget": None, "arc": None,
         "seeds": [], "counts": {}, "worst": {}, "caps": {}}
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
        # The showcase's steps run from the repository (it cds there) and the variant solves from
        # here: a relative HOME would put their ledgers apart and the budget rule would read one
        # of them only (security M1, fix r3 row 4).
        if not os.environ.get("HOME", "").startswith("/"):
            raise Usage("live mode needs an absolute HOME (the budget guard's ledger is found from it)")
        if a["arc"] is not None:  # D75 b
            raise Usage("live mode builds and verifies its own arc: --arc is replay-only")
        if not tree_clean():
            raise Usage("live mode: the repository has modified, staged or untracked files, or files marked assume-unchanged or "
                        "skip-worktree (commit them first: "
                        "a live sweep records a clean revision)")
        if not out_allowed(os.path.abspath(a["out"])):
            raise Usage("live mode: the sweep directory is inside the tracked tree (put it outside the repository "
                        "or under an ignored path such as runs/)")
    else:  # no recorded seed fixtures are committed yet: replay names its directory (fix r2, row 15)
        if not a["replay"]:
            raise Usage("replay needs --replay DIR (no recorded seed-sweep fixtures are committed)")
        a["replay"] = os.path.abspath(a["replay"])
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
    a["arc"] = os.path.abspath(a["arc"] or os.path.join(REPO, "target", "release", "arc"))  # live: replaced by the build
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
        a["worst"][name], a["caps"][name] = w, caps  # admitted once: the budget rule and fallback use these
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
    sw, code, current = Sweep(a), 0, None
    try:
        sw.write()
        if sw.mode == "live":
            sw.build_arc()
        for i, (name, d) in enumerate(a["seeds"]):
            check_pending()
            current = None
            if a["budget"] is not None and sw.mode == "live":
                left = Decimal(a["budget"]) - sw.spent_usd()
                w = a["worst"][name]
                if w > left:
                    sw.stop = {"reason": f"budget: seed {name} worst case ${w} is more than the ${left.quantize(MICRO)} "
                                         f"left of ${a['budget']}", "exit": 4}
                    code = 4
                    break
            try:  # the seed as admitted, read again just before it starts (Codex r2 B1)
                now = worst_case(d)
            except Refused as e:
                raise Stop(f"seed {name} cannot be read again before it starts: {e}")
            if (now[0], now[2]) != (a["worst"][name], a["caps"][name]):
                raise Stop(f"seed {name}: its caps or worst case changed since the pre-check (now ${now[0]})")
            sw.check_arc(f"seed {name}")  # D75 b: the seed has not started (it stays `not run`)
            current = sw.entries[i]
            current.update(state="stopped", reason="in progress")
            sw.write()
            sw.seed(i, name, d)
            print(f"seed-sweep: {name}: {current['state']}" + (f" ({current['reason']})" if current["reason"] else ""))
            current = None
            sw.write()
        check_pending()  # a signal after the last seed's last step: not an exit 0 (fix r2, row 21)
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
        try:  # never raises out of here: the record, summary and lock release still happen (row 27)
            sw.spent_usd()
            sw.write()
        except (Refused, OSError) as e:
            print(f"seed-sweep: the record could not be written: {e}", file=sys.stderr)
            code = code or 1
        try:
            cmd_report(["--out", a["out"], a["out"]])
        except (Refused, Usage, OSError) as e:
            print(f"seed-sweep: the summary could not be written: {e}", file=sys.stderr)
            code = code or 1
        try:
            os.rmdir(lock)
        except OSError as e:
            print(f"seed-sweep: cannot remove {lock}: {e}", file=sys.stderr)
            code = code or 1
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
