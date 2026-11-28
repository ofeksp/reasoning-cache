"""The showcase's run record and report page (M5/10b1 B3r, B4, B4r, B4i). Standard library only,
run as `python3 -I`; no network. Commands (all called by scripts/showcase):

  record RUN_DIR MODE HEAD DIRTY REPLAY DEMO_DIR GOLDEN_REFUSED ARC STEP...
                                                 write RUN_DIR/run.json (REPLAY "-" is null;
                                                 GOLDEN_REFUSED "-" or a GOLDEN_REFUSED key; ARC
                                                 "-" (no field) or REVISION:SHA256, the field
                                                 `arc` {revision, sha256}, D75 b)
  sha256 FILE                                    print FILE's SHA-256 (hex; one read of the file); exit 1 unless a regular file
  cargo-exe FILE                                 print the arc executable cargo JSON messages in FILE report; exit 1
                                                 unless exactly one
  identity RUN_DIR                               print "revision sha256" of run.json's `arc`; exit
                                                 1 if it has none (a run recorded before D75 b)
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

import hashlib
import html
import json
import os
import re
import stat
import sys
import unicodedata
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
# D75 b: run.json's optional `arc` identity (the git revision the binary was built from, its SHA-256)
REVISION_RE = re.compile(r"[0-9a-f]{40}\Z")
SHA256_RE = re.compile(r"[0-9a-f]{64}\Z")
# M5/12 B3a (fix r3, row 2): an S answer line that is not S's bytes is never the golden. `arc
# solve` prints `answer {escaped_cut(answer, 1024)}` (crates/arc-cli/src/solve.rs): escape.rs
# doubles `\` and writes control characters as `\u{..}`, and a cut answer ends with CUT_MARKER
# (crates/arc-build/src/display.rs). run.json's `golden_refused` holds the key; the sweep reads it
# (scripts/lib/seed_sweep.py) as the seed result `golden refused` with this reason.
CUT_MARKER = "\u2026[cut]"
GOLDEN_REFUSED = {"backslash": "S's answer line holds a backslash (arc solve escaped it), so it is not S's bytes",
                  "cut": "S's answer line ends with arc solve's cut marker (cut at 1024 bytes), so it is not S's bytes"}


def json_value(text, decoder=None, object_pairs_hook=None):
    """fix r3 (lead triage r2, the repeated class): the one JSON value `text` holds, for every
    decode of untrusted text (a run directory, the ledger, cargo's output, an answer line). Raises
    ValueError on anything that is not exactly one JSON value, a value nested too deeply for
    Python's decoder (RecursionError) included, so a caller's ValueError path is its only refusal.
    With `decoder` (a JSONDecoder), a prefix decode: (value, end) from `decoder.raw_decode`."""
    try:
        if decoder is not None:
            return decoder.raw_decode(text)
        return json.loads(text, object_pairs_hook=object_pairs_hook)
    except RecursionError:
        raise ValueError("JSON nested too deeply") from None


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
            run = json_value(raw.decode("utf-8"))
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


# M5/15b C1 (D75 c): `arc serve` prints a hit as `answer <output> = <json>`, the whole text after
# `answer ` through `escaped_cut(text, MAX_LINE_BYTES)` (crates/arc-cli/src/serve/output.rs): escape.rs
# `push_escaped` doubles `\` and writes control and format characters as `\u{<hex>}`, and a cut text
# ends with CUT_MARKER. An uncut text is at most MAX_LINE_BYTES bytes of UTF-8.
MAX_LINE_BYTES = 1024
UNICODE_ESCAPE_RE = re.compile(r"\\u\{([0-9a-f]{1,6})\}")


class Unread(str):
    """A hit's answer line whose value could not be recovered (C2): cut by CUT_MARKER (`why` is
    `cut`) or not one complete JSON value after the escaping is reversed (`unparsed`). Its text is
    `[<why>] <the line as printed>`, for the summary; it is never scored as correct or as matching
    an expected answer (every comparison checks for it first)."""

    def __new__(cls, why, body):
        u = super().__new__(cls, f"[{why}] {body}")
        u.why = why
        return u


def unescape_line(text):
    r"""`text` with `escaped_cut`'s escaping reversed (`\\` is `\`, `\u{<hex>}` the character), or
    None when it holds any other backslash sequence or an escape of a surrogate or of a value above
    U+10FFFF (not something arc serve prints). One pass, linear in `text`."""
    out, i = [], 0
    while True:
        j = text.find("\\", i)
        if j < 0:
            out.append(text[i:])
            return "".join(out)
        out.append(text[i:j])
        if text.startswith("\\\\", j):
            out.append("\\")
            i = j + 2
            continue
        m = UNICODE_ESCAPE_RE.match(text, j)
        if not m:
            return None
        cp = int(m.group(1), 16)
        if cp > 0x10FFFF or 0xD800 <= cp < 0xE000:
            return None
        out.append(chr(cp))
        i = m.end()


def printed_text(line):
    """fix r2 (Codex B4): an `escaped_cut` free-text answer line (S's, from `arc solve`) as the
    text it stands for, so it compares with a decoded hit value on equal terms: a cut line is
    `Unread("cut")`, one whose escaping does not reverse `Unread("unparsed")`. Fix r3 (Codex r2
    M2): an `Unread` (`answer_of`'s missing answer line) stays one, never its placeholder text."""
    if isinstance(line, Unread):
        return line
    if line.endswith(CUT_MARKER):
        return Unread("cut", line)
    if len(line.encode("utf-8", "surrogateescape")) > MAX_LINE_BYTES:  # Codex r2 #5: arc solve cuts at 1024
        return Unread("unparsed", line)
    text = unescape_line(line)
    return Unread("unparsed", line) if text is None else text


def _no_constant(name):
    raise ValueError(f"{name} is not JSON arc serve prints")


JSON = json.JSONDecoder(parse_constant=_no_constant)


def hit_value(body):
    r"""C1: the value of a hit's `answer` line (`body`, the text after `answer `): the text after
    the leftmost ` = ` of the printed line (a literal one, never one an escape spells) whose remainder, with `escaped_cut`'s escaping reversed, is one complete
    JSON value (`<output>` is B's free text and may hold ` = ` itself; a JSON text value cannot
    hold an unescaped `"`). A text value is its decoded string; any other value its JSON text.
    C2: a cut line, a line longer than MAX_LINE_BYTES (not one arc serve prints uncut), one whose
    escaping cannot be reversed, and one with no qualifying split (a decode too deeply nested for
    Python counts as not qualifying) are `Unread`. The search is bounded by MAX_LINE_BYTES
    (Bounds): at most one unescape and one JSON decode of at most 1 KiB per ` = `."""
    if body.endswith(CUT_MARKER):
        return Unread("cut", body)
    if len(body.encode("utf-8", "surrogateescape")) > MAX_LINE_BYTES:
        return Unread("unparsed", body)
    if unescape_line(body) is None:
        return Unread("unparsed", body)
    # fix r2 (Codex M5): the delimiter is a literal ` = ` of the printed line (escaped_cut never
    # escapes a space or `=`, so `x\u{20}=\u{20}4` holds none); only the remainder is unescaped.
    k = body.find(" = ")
    while k >= 0:
        rest = unescape_line(body[k + 3:]) or ""
        try:
            value, end = json_value(rest, decoder=JSON)
        except ValueError:  # fix r2 (Codex M3), r3: too deep is a rejected split (json_value)
            value, end = None, -1
        if end == len(rest):
            return value if isinstance(value, str) else rest
        k = body.find(" = ", k + 1)
    return Unread("unparsed", body)


def answer_of(stdout):
    """(outcome, answer) from `arc serve`'s G2 stdout (08g at fa1eb4a): the first line
    `outcome hit` / `outcome fallback reason=<code>`; `answer <output> = <json>` on a hit (its
    value by `hit_value`, an `Unread` when it cannot be recovered: M5/15b C1, C2), `answer <X>`
    or `answer none` on a fallback (returned as printed; compare it with `fallback_matches`).
    Without an outcome line (`arc solve`) the answer line is returned as printed."""
    lines = stdout.split("\n")
    outcome = lines[0][len("outcome "):] if lines and lines[0].startswith("outcome ") else "none"
    # fix r2 (Codex B5): a hit without its answer line is `Unread` (never matches), so the sentinel
    # `none` below never stands for a hit's answer and a decoded `"none"` stays an answer.
    answer = Unread("missing", "(no answer line)") if outcome == "hit" else "none"
    for line in lines:
        if line.startswith("answer "):
            answer = line[len("answer "):]
            if outcome == "hit":
                answer = hit_value(answer)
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


CURRENCY = "$€£¥"


def bare(answer):
    """M5/13 A5: `answer` without at most one trailing `%` and at most one leading currency
    symbol (also after a leading `-`), then trimmed: `54%` is `54`, `-$5` is `-5`. Unit words are
    kept (`54 kg` stays as it is). Report-only: the showcase's golden check (`same_answer`) does
    not use it. (Moved here from sweep_report.py in M5/15b for `fallback_matches`; sweep_report
    imports it.)"""
    if answer.endswith("%"):
        answer = answer[:-1]
    sign = "-" if answer.startswith("-") else ""
    rest = answer[len(sign):]
    if rest[:1] and rest[0] in CURRENCY:
        answer = sign + rest[1:]
    return answer.strip()


# fix r2 (rust m1, Codex M4): unambiguous (one way to split a word run), so the match is linear;
# the "at least one letter" check is done per word after the match.
FALLBACK_RE = re.compile(r"(-?[0-9]+(?:\.[0-9]+)?)((?: [A-Za-z/]+){0,3})\Z")
LETTER_RE = re.compile(r"[A-Za-z]")


def fallback_matches(answer, expected):
    r"""M5/15b D1 (D75 d): whether a fallback's answer (S's free text: the `answer` line as printed,
    `answer_of`'s fallback answer) matches the expected answer of variants.tsv. Used only for
    fallbacks; hits, the golden checks and the sweep's verdicts keep `same_answer`.

    The line must not end with CUT_MARKER, must fit MAX_LINE_BYTES (a longer one is not a line arc
    serve prints; the check also bounds the work on a foreign recording) and its `escaped_cut` escaping must reverse
    (`unescape_line`), else it is a mismatch. Against an expected plain decimal
    (`-?[0-9]+(\.[0-9]+)?`): after `bare` (at most one leading currency symbol, also after a
    leading `-`, at most one trailing `%`, then trimmed) the answer must be exactly a plain decimal
    equal to the expectation by decimal compare, optionally followed by one space and a unit of one
    to three words, each word ASCII letters and `/` with at least one letter (`km/h`, `km per hour`,
    `dollars`). Anything else is a mismatch: a leading word (`about 90`), a second number
    (`90 km/h or 95 km/h`), another number (`900`, `90.5`, `-90`), a non-number. Against any other
    expectation: `same_answer` on the line as printed (as before this rule)."""
    if answer.endswith(CUT_MARKER):
        return False
    if len(answer.encode("utf-8", "surrogateescape")) > MAX_LINE_BYTES:  # fix r2: not arc serve's
        return False
    text = unescape_line(answer)
    if text is None:
        return False
    if not NUM_RE.match(expected):
        return same_answer(answer, expected)
    m = FALLBACK_RE.match(bare(text))
    if not m or not all(LETTER_RE.search(w) for w in m.group(2).split()):
        return False
    return Decimal(m.group(1)) == Decimal(expected)


def terminal_safe(text):
    r"""fix r2 (security M1, Codex B3): `text` for the terminal, with every control character (C0
    including the line breaks, DEL, C1), format character (category Cf, U+2028, U+2029: escape.rs's
    set) and lone surrogate shown as `\u{..}`, so a decoded hit value cannot move the cursor,
    retitle the window or split one summary line into several. Fix r3 (tests n2): `\` itself
    shows as `\\`, so a value holding the text `\u{1b}` never reads as an escaped ESC. Display
    only: scoring keeps the decoded value."""
    return "".join(
        "\\\\" if c == "\\" else
        "\\u{%x}" % ord(c) if ord(c) < 32 or 127 <= ord(c) < 160 or 0xD800 <= ord(c) < 0xE000
        or c in "  " or unicodedata.category(c) == "Cf" else c
        for c in text)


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
        elif isinstance(answer, Unread):  # C2: never correct, shown as cut or unparsed
            why = [f"answer line {answer.why}", f"expected answer {exp_answer}"]
        elif outcome.startswith("fallback"):  # D1: S's free text against the expected answer
            why = [] if outcome == exp and fallback_matches(answer, exp_answer) else [f"expected answer {exp_answer}"]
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
        line = f"{line} mismatch ({'; '.join(why)})" if why else line
        out.append((step, terminal_safe(line), not why))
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


def sha256_regular(path):
    """D75 b: the SHA-256 of the regular file `path` (one read, bounded by its size), or None when
    it is not one or cannot be read. Fix r2 (Codex M2): opened without following a symlink and
    without blocking, and checked with fstat, so a FIFO swapped in for the binary is refused at
    once instead of hanging the check."""
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError:
        return None
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            return None
        h = hashlib.sha256()
        for chunk in iter(lambda: os.read(fd, 1 << 20), b""):
            h.update(chunk)
        return h.hexdigest()
    except OSError:
        return None
    finally:
        os.close(fd)


CARGO_MESSAGES_CAP = 64 << 20


def read_cargo_messages(path):
    """cargo's JSON messages from `path` as text, or None when unreadable or over
    CARGO_MESSAGES_CAP (Codex r2 #4: an `arc` record past a cut could be a second one)."""
    try:
        with open(path, "rb") as f:
            return read_cargo_stream(f)
    except OSError:
        return None


def read_cargo_stream(f):
    data = f.read(CARGO_MESSAGES_CAP + 1)
    return None if len(data) > CARGO_MESSAGES_CAP else data.decode("utf-8", "replace")


def cargo_executable(messages):
    """D75 b, fix r2 (Codex B2): the path of the `arc` binary that `cargo build
    --message-format=json-render-diagnostics` reports (its `compiler-artifact` message for the bin
    target `arc`, `executable`), or None unless exactly one such path is reported (two different
    paths are ambiguous) and it is absolute. Fix r3: records are split on `\n` only (Codex r2 M3:
    `splitlines` also splits at a U+2028 inside a path); a line not starting with `{` is not a
    message and is skipped before decoding (Codex r2 M4); a line starting with `{` that does not
    decode (nested too deeply for Python included, `json_value`) could be a second `arc` record,
    so the output is ambiguous: None (Codex r3 #1)."""
    found = set()
    for line in messages.split("\n"):
        if not line.lstrip(" \t\r").startswith("{"):
            continue
        try:
            m = json_value(line)
        except ValueError:
            return None
        if not isinstance(m, dict) or m.get("reason") != "compiler-artifact":
            continue
        target, exe = m.get("target"), m.get("executable")
        if (isinstance(target, dict) and target.get("name") == "arc" and isinstance(target.get("kind"), list)
                and "bin" in target["kind"] and isinstance(exe, str) and os.path.isabs(exe)):
            found.add(exe)
    return found.pop() if len(found) == 1 else None


def main(argv):
    if len(argv) < 2:
        print("usage: showcase_report.py record|sha256|cargo-exe|identity|owned|steps|meta|unlisted|golden|s-golden|s-golden-check|summary|report RUN_DIR ...", file=sys.stderr)
        return 2
    cmd, run_dir, rest = argv[0], argv[1], argv[2:]
    if cmd == "sha256":  # D75 b: the binary's identity; bounded by the file's size, no network
        sha = sha256_regular(run_dir)
        if sha is None:
            print("showcase report: sha256: not a readable regular file", file=sys.stderr)
            return 1
        print(sha)
        return 0
    if cmd == "cargo-exe":  # D75 b: the arc binary a live build reported (RUN_DIR is cargo's JSON output)
        text = read_cargo_messages(run_dir)
        exe = None if text is None else cargo_executable(text)
        if exe is None:
            return 1
        print(exe)
        return 0
    if cmd == "record":
        mode, head, dirty, replay, demo_dir, refused, arc, steps = (rest[0], rest[1], rest[2], rest[3], rest[4],
                                                                    rest[5], rest[6], rest[7:])
        doc = {"format": "arc-showcase-run", "version": 1, "mode": mode, "head": head,
               "dirty": dirty == "true", "replay": None if replay == "-" else replay, "demo_dir": demo_dir,
               "steps": steps}
        if arc != "-":
            revision, _, sha = arc.partition(":")
            if not (REVISION_RE.match(revision) and SHA256_RE.match(sha)):
                raise Refused("record: the arc identity is not REVISION:SHA256")
            doc["arc"] = {"revision": revision, "sha256": sha}
        if refused != "-":
            if refused not in GOLDEN_REFUSED:
                raise Refused("record: unknown golden_refused key")
            doc["golden_refused"] = refused
        write_new(os.path.join(run_dir, "run.json"), (json.dumps(doc, indent=1) + "\n").encode())
        return 0
    if cmd == "owned":  # before RUN_DIR/lock is taken: nothing in the directory is read
        os.close(open_owned(os.path.abspath(run_dir)))
        return 0
    rec = Record(run_dir, strict=cmd not in ("steps", "meta", "unlisted", "s-golden-check", "identity"))  # the resume readers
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
    elif cmd == "identity":  # D75 b: a live resume needs the identity its run recorded
        arc = rec.run.get("arc")
        if not (isinstance(arc, dict) and isinstance(arc.get("revision"), str) and isinstance(arc.get("sha256"), str)
                and REVISION_RE.match(arc["revision"]) and SHA256_RE.match(arc["sha256"])):
            raise Refused("run.json records no arc identity (a run recorded before D75 b)")
        print(arc["revision"], arc["sha256"])
    elif cmd == "golden":
        _, answer = answer_of(rec.text(f"steps/{rest[0]}/stdout", 1 << 20))
        if isinstance(answer, Unread):  # C2
            return 1
        return 0 if same_answer(answer, rec.text("inputs/golden.txt", 4096).rstrip("\n")) else 1
    elif cmd == "s-golden":
        _, answer = answer_of(rec.text(f"steps/{rest[0]}/stdout", 1 << 20))
        if answer == "none" or isinstance(answer, Unread):  # Codex r2 #6: no answer line is no golden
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
        return 0 if answer != "none" and not isinstance(answer, Unread) and rec.read("inputs/golden.txt", 65536)[0] == answer.encode("utf-8") else 1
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
