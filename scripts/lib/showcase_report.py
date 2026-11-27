"""The showcase's run record and report page (M5/10b1 B3r, B4, B4r, B4i). Standard library only,
run as `python3 -I`; no network. Commands (all called by scripts/showcase):

  record RUN_DIR MODE HEAD DIRTY REPLAY DEMO_DIR GOLDEN_REFUSED STEP...
                                                 write RUN_DIR/run.json (REPLAY "-" is null;
                                                 GOLDEN_REFUSED "-" or a GOLDEN_REFUSED key)
  steps RUN_DIR                                  print the listed steps, one per line
  owned RUN_DIR                                  exit 0 if RUN_DIR (not a symlink) is the user's
                                                 and not group or world writable; reads nothing in it
  meta RUN_DIR                                   print "mode head dirty demo_dir" (for
                                                 --serves-only; no demo_dir field: demo/showcase)
  unlisted RUN_DIR                               print the interrupted calibrate/show/serve step
                                                 dirs run.json does not list; exit 1 on any other
                                                 (steps, meta and unlisted allow unlisted dirs:
                                                 resume moves them aside; every other reader refuses)
  golden RUN_DIR STEP                            exit 0 if STEP's answer line equals the golden
  s-golden RUN_DIR STEP                          write STEP's answer as inputs/golden.txt (M5/12
                                                 B3a); exit 1 if it has none, 3 if it holds a
                                                 backslash, 4 if it ends with the cut marker
  s-golden-check RUN_DIR STEP                    exit 0 if inputs/golden.txt is STEP's answer, byte
                                                 for byte (a live resume without a committed golden)
  summary RUN_DIR                                one line per serve step (B3's summary)
  report RUN_DIR [OUT.html]                      the self-contained page (default report.html)

Every read of the record goes through `Record`: RUN_DIR owned by the user and not group or
world writable, each path component opened without following a symlink, each file a regular
file, step names from the fixed pattern, nothing unlisted under steps/. Any violation exits 1
before anything is written. On the page every byte from the record is decoded as UTF-8 (an
invalid byte becomes U+FFFD), local paths are replaced (<run>, <repo>, ~), then escaped with
html.escape(quote=True), and only ever placed in element text, never in an attribute.
"""

import html
import json
import os
import re
import stat
import sys
from decimal import Decimal

STEP_RE = re.compile(r"^[0-9]{2}-(solve|build|show|calibrate|serve-[0-9]{2})\Z")
NUM_RE = re.compile(r"^-?[0-9]+(\.[0-9]+)?$")
VARIANT_FILE_RE = re.compile(r"^variants/[0-9]{2}-[a-z0-9-]+\.txt\Z")
# M5/10b2 B3': a span close line of `arc serve --trace info` (D66's fmt layer, FmtSpan::CLOSE)
# and the `equivalence` span's name in its span path. D66 promises no trace format, so only the
# name is matched: the closing span (the last of the span path, after the start, a space or
# `:`, with or without its `{fields}`) right before `: <target>: close time.busy=` (Codex r2a
# 8: not anywhere in the line); an arc-cli test pins the token.
EQUIVALENCE_CLOSE_RE = re.compile(r"(?:^|[\s:])equivalence(?:\{[^{}]*\})?: [A-Za-z_][\w:]*: close time\.busy=")
STREAM_CAP = 1 << 20  # escaped bytes per stream (B4)
READ_CAP = 4 << 20  # raw bytes read per stream; anything past it is counted, not read
RUN_JSON_CAP = 64 << 10
MAX_STEPS = 16
# M5/12 B2d: run.json's demo_dir, relative to the repository (or absolute, replay only)
DEMO_DIR_RE = re.compile(r"[A-Za-z0-9._/-]{1,4096}\Z")
STEP_FILES = ("argv", "stdout", "stderr", "status", "ms")
# M5/12 B3a (fix r3, row 2): an S answer line that is not S's bytes is never the golden. `arc
# solve` prints `answer {escaped_cut(answer, 1024)}` (crates/arc-cli/src/solve.rs): escape.rs
# doubles `\` and writes control characters as `\u{..}`, and a cut answer ends with CUT_MARKER
# (crates/arc-build/src/display.rs). run.json's `golden_refused` holds the key; the sweep reads it
# (scripts/lib/seed_sweep.py) as the seed result `golden refused` with this reason.
CUT_MARKER = "\u2026[cut]"
GOLDEN_REFUSED = {"backslash": "S's answer line holds a backslash (arc solve escaped it), so it is not S's bytes",
                  "cut": "S's answer line ends with arc solve's cut marker (cut at 1024 bytes), so it is not S's bytes"}


class Refused(Exception):
    pass


def open_owned(path):
    """A descriptor of the directory `path` (not followed if a symlink), refused unless it is
    the user's and not group or world writable."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError as e:
        raise Refused(f"cannot open the run directory: {e.strerror}")
    st = os.fstat(fd)
    if st.st_uid != os.getuid() or st.st_mode & 0o022:
        os.close(fd)
        raise Refused("the run directory is not yours or is group or world writable")
    return fd


class Record:
    """Read-only, checked view of RUN_DIR (B4r)."""

    def __init__(self, run_dir, strict=True):
        """`strict` (every reader but resume): nothing unlisted under steps/ (B4r)."""
        self.path = os.path.abspath(run_dir)
        self.fd = open_owned(self.path)
        raw, _ = self.read("run.json", RUN_JSON_CAP + 1)
        if len(raw) > RUN_JSON_CAP:
            raise Refused("run.json is larger than 64 KiB")
        try:
            run = json.loads(raw.decode("utf-8"))
        except ValueError:
            raise Refused("run.json is not valid JSON")
        steps = run.get("steps") if isinstance(run, dict) else None
        if (run.get("format"), run.get("version")) != ("arc-showcase-run", 1) or not isinstance(steps, list):
            raise Refused("run.json is not an arc-showcase-run version 1 record")
        if len(steps) > MAX_STEPS:
            raise Refused(f"run.json lists more than {MAX_STEPS} steps")
        for s in steps:
            if not isinstance(s, str) or not STEP_RE.match(s):
                raise Refused("run.json lists a step name outside the fixed pattern")
        if len(set(steps)) != len(steps):
            raise Refused("run.json lists a step twice")
        self.run, self.steps = run, steps
        if strict and self.unlisted():
            raise Refused("steps/ holds an entry run.json does not list")

    def unlisted(self):
        """The entries of steps/ that run.json does not list, sorted."""
        dfd = self.open_dir("steps")
        try:
            return sorted(n for n in os.listdir(dfd) if n not in self.steps)
        finally:
            os.close(dfd)

    def interrupted(self):
        """The unlisted entries of steps/ that resume may move aside: real directories of a
        calibrate, show or serve step (a step killed before run.json listed it). Anything
        else unlisted is refused."""
        dfd = self.open_dir("steps")
        try:
            names = self.unlisted()
            for n in names:
                m = STEP_RE.match(n)
                st = os.stat(n, dir_fd=dfd, follow_symlinks=False)
                if not m or m.group(1) in ("solve", "build") or not stat.S_ISDIR(st.st_mode):
                    # a fixed message: the name is untrusted (newlines, terminal controls)
                    raise Refused("steps/ holds an unlisted entry that is not an interrupted calibrate, show or serve step")
            return names
        finally:
            os.close(dfd)

    def open_dir(self, rel):
        """A new descriptor of RUN_DIR/rel, no component followed if a symlink; the caller
        closes it (intermediate ones are closed here)."""
        fd = self.fd
        for part in rel.split("/"):
            try:
                nfd = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
            except OSError as e:
                raise Refused(f"cannot open directory {rel}: {e.strerror}")
            finally:
                if fd != self.fd:
                    os.close(fd)
            fd = nfd
        return fd

    def read(self, rel, cap=READ_CAP):
        """(first `cap` bytes, total size) of the regular file RUN_DIR/rel, no symlink followed."""
        head, _, name = rel.rpartition("/")
        dfd = self.open_dir(head) if head else self.fd
        try:
            fd = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=dfd)
        except OSError as e:
            raise Refused(f"cannot open {rel}: {e.strerror}")
        finally:
            if dfd != self.fd:
                os.close(dfd)
        try:
            st = os.fstat(fd)
            if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1:
                raise Refused(f"{rel} is not a regular file with one link")
            chunks, n = [], 0
            while n < cap:
                b = os.read(fd, min(cap - n, 1 << 20))
                if not b:
                    break
                chunks.append(b)
                n += len(b)
            return b"".join(chunks), max(st.st_size, n)
        finally:
            os.close(fd)

    def text(self, rel, cap=READ_CAP):
        return self.read(rel, cap)[0].decode("utf-8", "replace")

    def has(self, rel):
        """Whether RUN_DIR/rel exists (as anything; read() checks what it is)."""
        head, _, name = rel.rpartition("/")
        dfd = self.open_dir(head) if head else self.fd
        try:
            os.stat(name, dir_fd=dfd, follow_symlinks=False)
            return True
        except FileNotFoundError:
            return False
        finally:
            if dfd != self.fd:
                os.close(dfd)

    def variants(self):
        """inputs/variants.tsv rows as dicts keyed by id."""
        rows = {}
        lines = self.text("inputs/variants.tsv", 1 << 20).split("\n")
        head = lines[0].split("\t") if lines else []
        for line in lines[1:]:
            if line:
                row = dict(zip(head, line.split("\t")))
                if not VARIANT_FILE_RE.match(row.get("file", "")):
                    raise Refused("inputs/variants.tsv has a row whose file is not variants/NN-name.txt")
                if not re.fullmatch(r"[0-9]{2}", row.get("id", "")) or row["id"] in rows:  # as check_variants
                    raise Refused("inputs/variants.tsv has a row whose id is not two digits or is repeated")
                rows[row["id"]] = row
        return rows


def answer_of(stdout):
    """(outcome, answer) from `arc serve`'s G2 stdout (08g at fa1eb4a): the first line
    `outcome hit` / `outcome fallback reason=<code>`; `answer <output> = <json>` on a hit,
    `answer <X>` or `answer none` on a fallback."""
    lines = stdout.split("\n")
    outcome = lines[0][len("outcome "):] if lines and lines[0].startswith("outcome ") else "none"
    answer = "none"
    for line in lines:
        if line.startswith("answer "):
            answer = line[len("answer "):]
            if outcome == "hit" and " = " in answer:
                answer = answer.rsplit(" = ", 1)[1]
                try:
                    v = json.loads(answer)
                    answer = v if isinstance(v, str) else answer
                except ValueError:
                    pass
            break
    return outcome, answer


def path_of(stderr, outcome):
    """B3': the serve's path from its `--trace info` stderr: `equivalence` when an `equivalence`
    span closed, else `fast` on a hit and `-` on a fallback."""
    if any(EQUIVALENCE_CLOSE_RE.search(line) for line in stderr.split("\n")):
        return "equivalence"
    return "fast" if outcome == "hit" else "-"


def same_answer(a, b):
    """Decimal compare when both sides are plain decimals (680 == 680.0), else byte for byte."""
    if NUM_RE.match(a) and NUM_RE.match(b):
        return Decimal(a) == Decimal(b)
    return a == b


def summary_lines(rec):
    rows, out = rec.variants(), []
    for step in rec.steps:
        if "-serve-" not in step:
            continue
        vid = step[-2:]
        row = rows.get(vid, {})
        outcome, answer = answer_of(rec.text(f"steps/{step}/stdout", 1 << 20))
        exp, exp_answer = row.get("expected", "?"), row.get("answer", "?")
        # M5/12 B3b: answer `-` (no hand-written answer) compares the outcome and path only; the
        # sweep checks the answer against S's (its B5c)
        checked = exp_answer != "-"
        if not checked:
            why = [] if outcome == exp else [f"expected {exp}"]
        else:
            why = [] if outcome == exp and same_answer(answer, exp_answer) else [f"expected answer {exp_answer}"]
        # B3': the path is compared once the outcome is the expected one (a wrong outcome is
        # already the finding).
        if outcome == exp:
            path, exp_path = path_of(rec.text(f"steps/{step}/stderr", 1 << 20), outcome), row.get("path", "?")
            if path != exp_path:
                why.append(f"expected path {exp_path}, got path {path}")
        shown = answer if len(answer) <= 256 else answer[:256] + " [cut]"
        outcome = outcome if len(outcome) <= 256 else outcome[:256] + " [cut]"
        line = f"variant {vid} {row.get('kind', '?')}: expected {exp}, got {outcome}, answer {shown}"
        if not checked:
            line += " (answer checked by the sweep)"
        out.append((step, f"{line} mismatch ({'; '.join(why)})" if why else line, not why))
    return out


# --- the page -------------------------------------------------------------------------------

ESCAPES = {"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#x27;"}
TABLE = {c: "�" for c in list(range(0, 9)) + list(range(11, 32)) + [127]}
TABLE.update({ord(k): v for k, v in ESCAPES.items()})
TABLE.update({c: "�" for c in range(0xD800, 0xE000)})


class Page:
    def __init__(self, rec):
        self.rec, self.parts = rec, []
        home = os.environ.get("HOME", "")
        repo = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
        subs = [(rec.path, "<run>"), (os.path.realpath(rec.path), "<run>"), (repo, "<repo>")]
        if len(home) > 1:
            subs.append((home.rstrip("/"), "~"))
        self.subs = sorted(set(subs), key=lambda s: -len(s[0]))

    def esc(self, s):
        for path, name in self.subs:
            s = s.replace(path, name)
        return s.translate(TABLE)

    def cut(self, raw, total):
        """The stream's text kept so that its escaped form is at most STREAM_CAP bytes, and
        how many bytes (of the path-rewritten stream) were cut."""
        text = raw.decode("utf-8", "surrogateescape")
        for path, name in self.subs:
            text = text.replace(path, name)
        escaped = text.translate(TABLE).encode("utf-8")
        if len(escaped) <= STREAM_CAP:
            return text, total - len(raw)
        kept = escaped[:STREAM_CAP].decode("utf-8", "ignore")
        amp = kept.rfind("&")
        if amp > kept.rfind(";"):
            kept = kept[:amp]
        k = len(html.unescape(kept))
        rest = len(text[k:].encode("utf-8", "surrogateescape"))
        return text[:k], rest + total - len(raw)

    def add(self, markup):
        self.parts.append(markup)

    def h(self, level, title):
        self.add(f"<h{level}>{self.esc(title)}</h{level}>\n")

    def stream(self, label, rel, show=False):
        """One record file as a labelled block; `show` marks `arc show`'s source lines."""
        raw, total = self.rec.read(rel)
        text, more = self.cut(raw, total)
        self.add(f"<h4>{self.esc(label)}</h4>\n<div class=\"stream\">")
        self.add(render_show(text, self.esc) if show else f"<pre>{self.esc(text)}</pre>")
        if more:
            self.add(f"<p class=\"cut\">cut: {more} more bytes</p>")
        self.add("</div>\n")

    def step(self, step, show=False):
        self.add("<section>\n")
        self.h(3, f"step {step}")
        status = self.esc(self.rec.text(f"steps/{step}/status", 64).strip())
        ms = self.esc(self.rec.text(f"steps/{step}/ms", 64).strip())
        self.add(f"<p>status {status}, {ms} ms</p>\n")
        self.stream("argv", f"steps/{step}/argv")
        self.stream("stdout", f"steps/{step}/stdout", show=show)
        self.stream("stderr (summary and trace)", f"steps/{step}/stderr")
        self.add("</section>\n")


SRC_RE = re.compile(r"^    ([0-9]+) \| ")
SITE_RE = re.compile(r"^    line ([0-9]+) \| ")


def render_show(text, esc):
    """`arc show`'s stdout (10a): each function's source lines as a code block, the lines the
    narration check counted (its `narration sites` list) marked."""
    lines, sites, func = text.split("\n"), {}, None
    for line in lines:
        if line.startswith("function "):
            func = line
        m = SITE_RE.match(line)
        if m and func is not None:
            sites.setdefault(func, set()).add(m.group(1))
    out, in_code, func = ["<pre>"], False, None
    for i, line in enumerate(lines):
        if line.startswith("function "):
            func = line
        m = SRC_RE.match(line)
        if bool(m) != in_code:
            out.append("</pre><pre class=\"code\">" if m else "</pre><pre>")
            in_code = bool(m)
        body = esc(line)
        if m and m.group(1) in sites.get(func, ()):
            body = f"<mark>{body}</mark>"
        out.append(body + ("\n" if i + 1 < len(lines) else ""))
    out.append("</pre>")
    return "".join(out)


CSS = (
    "body{font-family:system-ui,sans-serif;max-width:72rem;margin:1rem auto;padding:0 1rem;"
    "color:#1b1b1b;background:#fff}pre{white-space:pre-wrap;word-break:break-all;background:#f4f4f4;"
    "padding:.5rem;margin:0}pre.code{background:#eef3fb}mark{background:#ffe08a}"
    ".banner{background:#fbe3e3;border-left:4px solid #b3261e;padding:.5rem}"
    ".ok{background:#e3f4e6;border-left:4px solid #1e7d34;padding:.5rem}.cut{font-style:italic}"
    "section{border-top:1px solid #ccc;margin-top:1rem}"
)


def build_page(rec):
    p = Page(rec)
    run = rec.run
    p.add("<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\n"
          "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; "
          "style-src 'unsafe-inline'\">\n<title>arc showcase run</title>\n"
          f"<style>{CSS}</style></head><body>\n<h1>arc showcase run</h1>\n")
    head = [f"mode {run.get('mode')}", f"head {run.get('head')}", f"dirty {run.get('dirty')}",
            f"replay {run.get('replay')}"]
    p.add(f"<pre>{p.esc(chr(10).join(str(x) for x in head))}</pre>\n")
    p.h(2, "Seed")
    p.stream("query", "inputs/query.txt")
    p.stream("transcript (the build's --transcript)", "inputs/transcript.txt")
    if rec.has("inputs/golden.txt"):
        p.stream("golden", "inputs/golden.txt")
    elif rec.run.get("golden_refused") in GOLDEN_REFUSED:  # B3a: S's answer was not lossless
        p.add(f"<p>golden: none ({p.esc(GOLDEN_REFUSED[rec.run['golden_refused']])}; the run stopped before the build)</p>\n")
    else:  # M5/12 B3a: no golden.txt in the seed, and S gave no answer
        p.add("<p>golden: none (the seed has no golden.txt and S gave no answer)</p>\n")
    flagged = {step: (line, ok) for step, line, ok in summary_lines(rec)}
    rows = rec.variants()
    titles = {"solve": "S solves the seed", "build": "The build", "show": "The cache (arc show)",
              "calibrate": "Calibration"}
    for step in rec.steps:
        kind = step[3:]
        if kind in titles:
            p.h(2, titles[kind])
            p.step(step, show=kind == "show")
            continue
        vid = step[-2:]
        row = rows.get(vid, {})
        p.h(2, f"Variant {vid}: {row.get('kind', '?')}")
        if row:  # rec.variants() checked the file column
            p.stream("question", f"inputs/{row['file']}")
        p.add(f"<p>expected: {p.esc(row.get('expected', '?'))}, answer {p.esc(row.get('answer', '?'))}</p>\n")
        line, ok = flagged[step]
        p.add(f"<p class=\"{'ok' if ok else 'banner'}\">{p.esc(line)}</p>\n")
        p.step(step)
    p.add("</body></html>\n")
    return "".join(p.parts)


def write_new(path, data):
    """Writes a new private file next to `path` and renames it over `path`, so an existing
    name (a symlink or a hard link) is replaced, never written through."""
    tmp = f"{path}.tmp-{os.getpid()}"
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(data)
    os.replace(tmp, path)


def main(argv):
    if len(argv) < 2:
        print("usage: showcase_report.py record|owned|steps|meta|unlisted|golden|s-golden|s-golden-check|summary|report RUN_DIR ...", file=sys.stderr)
        return 2
    cmd, run_dir, rest = argv[0], argv[1], argv[2:]
    if cmd == "record":
        mode, head, dirty, replay, demo_dir, refused, steps = rest[0], rest[1], rest[2], rest[3], rest[4], rest[5], rest[6:]
        doc = {"format": "arc-showcase-run", "version": 1, "mode": mode, "head": head,
               "dirty": dirty == "true", "replay": None if replay == "-" else replay, "demo_dir": demo_dir,
               "steps": steps}
        if refused != "-":
            if refused not in GOLDEN_REFUSED:
                raise Refused("record: unknown golden_refused key")
            doc["golden_refused"] = refused
        write_new(os.path.join(run_dir, "run.json"), (json.dumps(doc, indent=1) + "\n").encode())
        return 0
    if cmd == "owned":  # before RUN_DIR/lock is taken: nothing in the directory is read
        os.close(open_owned(os.path.abspath(run_dir)))
        return 0
    rec = Record(run_dir, strict=cmd not in ("steps", "meta", "unlisted", "s-golden-check"))  # the resume readers
    if cmd == "steps":
        print("\n".join(rec.steps))
    elif cmd == "unlisted":
        print("\n".join(rec.interrupted()))
    elif cmd == "meta":
        run = rec.run
        mode, head = str(run.get("mode")), str(run.get("head"))
        if not re.fullmatch(r"replay|live", mode) or not re.fullmatch(r"[0-9a-f]{40}|unknown", head):
            raise Refused("run.json has no valid mode and head")
        demo_dir = run.get("demo_dir", "demo/showcase")  # B2d: a 10b1 record has no field
        if not isinstance(demo_dir, str) or not DEMO_DIR_RE.match(demo_dir) or ".." in demo_dir.split("/"):
            raise Refused("run.json has no valid demo_dir")
        print(mode, head, "true" if run.get("dirty") is True else "false", demo_dir)
    elif cmd == "golden":
        _, answer = answer_of(rec.text(f"steps/{rest[0]}/stdout", 1 << 20))
        return 0 if same_answer(answer, rec.text("inputs/golden.txt", 4096).rstrip("\n")) else 1
    elif cmd == "s-golden":
        _, answer = answer_of(rec.text(f"steps/{rest[0]}/stdout", 1 << 20))
        if answer == "none":
            return 1
        if "\\" in answer:  # arc solve escapes `\\` and control characters (escape.rs): not S's bytes
            print("showcase report: S's answer line holds a backslash (an escaped answer), so it cannot be "
                  "the golden; give the seed a golden.txt", file=sys.stderr)
            return 3
        if answer.endswith(CUT_MARKER):  # escaped_cut cut it: the golden would be a prefix of S's answer
            print("showcase report: S's answer line ends with arc solve's cut marker (a cut answer), so it "
                  "cannot be the golden; give the seed a golden.txt", file=sys.stderr)
            return 4
        write_new(os.path.join(rec.path, "inputs", "golden.txt"), answer.encode("utf-8"))
    elif cmd == "s-golden-check":  # a live resume: inputs/golden.txt is what s-golden wrote
        _, answer = answer_of(rec.text(f"steps/{rest[0]}/stdout", 1 << 20))
        return 0 if answer != "none" and rec.read("inputs/golden.txt", 65536)[0] == answer.encode("utf-8") else 1
    elif cmd == "summary":
        for _, line, _ in summary_lines(rec):
            print(line)
    elif cmd == "report":
        page = build_page(rec).encode("utf-8")
        write_new(rest[0] if rest else os.path.join(rec.path, "report.html"), page)
    else:
        print(f"showcase_report.py: unknown command {cmd}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except Refused as e:
        print(f"showcase report: refused: {e}", file=sys.stderr)
        sys.exit(1)
