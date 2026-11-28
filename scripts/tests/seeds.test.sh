#!/usr/bin/env bash
# gate-weight: 3
# Tests for the sweep's seed set demo/seeds/ (slice M5/12 B1, B1h; 12 to 17 seeds since M5/13c
# C5): the layout of every seed (B1a), the question rules a regular expression can decide
# (B1c), a pronoun in every query (B1d), the seven variants (B1e), the dev set (B1f), the caps
# (B1g), the README rows and the end-of-file-fixer exclusion. The checker runs on the committed seeds, then on throwaway copies
# with one defect each, which it must refuse (so a check that stopped checking fails here).
# Then `scripts/showcase --check --demo-dir demo/seeds/<name>` over every seed (B1h's other half, B2c).
# Run: scripts/tests/seeds.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd -P)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
fails=0
fail() { echo "FAIL $*"; fails=$((fails + 1)); }
ok() { echo "ok   $*"; }

cat >"$t/check.py" <<'EOF'
"""check.py SEEDS_DIR PRECOMMIT: every rule of M5/12 B1 a regular expression can decide.
Prints one line per problem; exit 1 if there is any."""
import os, re, sys

seeds, precommit = sys.argv[1], sys.argv[2]
problems = []
def bad(msg): problems.append(msg)

KINDS = {  # kind -> (expected, path), B1e
    "same": ("hit", "fast"),
    "new numbers": ("hit", "fast"),
    "reworded": ("hit", "equivalence"),
    "both": ("hit", "equivalence"),
    "subject": ("hit", "equivalence"),
    "near miss": ("fallback reason=not-equivalent", "equivalence"),
    "unrelated": ("fallback reason=below-threshold", "-"),
}
CAPS = {"BUILD_CAP_USD": "2", "SERVE_CAP_USD": "0.5", "SOLVE_CAP_USD": "0.5", "SERVE_COUNT": "7",
        "SOLVE_STEP": "solve", "JUDGE_COMMITTEE": "2", "SERVE_RECORD": "off"}
NUMERAL = re.compile(r"[0-9]+(?:\.[0-9]+)?")
SHORTEST = re.compile(r"(0|[1-9][0-9]*)(\.[0-9]*[1-9])?")
NUMBER_WORDS = re.compile(
    r"\b(zero|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|thirteen|fourteen|"
    r"fifteen|sixteen|seventeen|eighteen|nineteen|twenty|thirty|forty|fifty|sixty|seventy|eighty|"
    r"ninety|hundred|hundreds|thousand|thousands|million|millions|twice|thrice|once|half|halves|"
    r"dozen|dozens|pair|pairs|couple|double|doubles|triple|quarter|quarters|single)\b", re.I)
# a numeral glued to a sign, a clock time, a fraction, an ordinal, a separator, a unit glued on
GLUED = re.compile(r"[%$€£¥]|[0-9][:/,][0-9]|[0-9][A-Za-z]")
PRONOUN = re.compile(r"\b(she|he|her|his|him|hers)\b", re.I)
# a free-standing number in a why cell: an answer written by hand (D71 a; Codex 13c r2 #3).
# Project labels (IS1, D3, M5/13c) are removed first, so "17/43" is still caught (Codex 13c r3).
WHY_LABEL = re.compile(r"\b[A-Z][A-Za-z]*[0-9][A-Za-z0-9]*(?:/[0-9][A-Za-z0-9]*)*")
WHY_NUMBER = re.compile(r"\b[0-9]+(?:\.[0-9]+)?\b")

def question_rules(where, text, repeat=True):
    nums = NUMERAL.findall(text)
    if not nums:
        bad(f"{where}: no numeral")
    for n in nums:
        if not SHORTEST.fullmatch(n):
            bad(f"{where}: numeral {n} not in shortest form")
    if repeat and len(set(nums)) != len(nums):
        bad(f"{where}: a numeral repeats")
    m = NUMBER_WORDS.search(text)
    if m:
        bad(f"{where}: number word {m.group(0)!r}")
    m = GLUED.search(text)
    if m:
        bad(f"{where}: {m.group(0)!r} (sign, clock time, fraction, ordinal, separator or glued unit)")
    if "\t" in text or "\n" in text or "\r" in text:
        bad(f"{where}: a tab, newline or CR in the question")
    return nums

def skeleton(text):
    return NUMERAL.sub("#", text)

def question_file(where, path):
    if not os.path.isfile(path) or os.path.islink(path):
        bad(f"{where}: not a regular file"); return None
    raw = open(path, "rb").read()
    if len(raw) > 32768 or raw.endswith(b"\n") or b"\r" in raw or raw != raw.strip():
        bad(f"{where}: over 32 KiB, a trailing newline, a CR or edge whitespace")
    try:
        return raw.decode("utf-8")
    except UnicodeDecodeError:
        bad(f"{where}: not UTF-8"); return None

def tsv(where, path, header):
    raw = open(path, "rb").read()
    if b"\r" in raw or not raw.endswith(b"\n"):
        bad(f"{where}: a CR, or no final newline")
    lines = raw.decode("utf-8").split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    rows = [l.split("\t") for l in lines]
    if not rows or rows[0] != header:
        bad(f"{where}: wrong header"); return []
    for r in rows[1:]:
        if len(r) != len(header):
            bad(f"{where}: a row has {len(r)} fields, not {len(header)}")
    return [r for r in rows[1:] if len(r) == len(header)]

names = sorted(n for n in os.listdir(seeds) if n != "README.md")
if not 12 <= len(names) <= 17:
    bad(f"{len(names)} seeds; B1a wants 12 to 17")
readme = open(os.path.join(seeds, "README.md"), encoding="utf-8").read() \
    if os.path.isfile(os.path.join(seeds, "README.md")) else ""
if not readme:
    bad("demo/seeds/README.md is missing or empty")
for name in names:
    d = os.path.join(seeds, name)
    if not re.fullmatch(r"[a-z0-9-]+", name) or not os.path.isdir(d) or os.path.islink(d):
        bad(f"{name!r}: not a directory named [a-z0-9-]+"); continue
    if not re.search(rf"^\| `{re.escape(name)}` \|", readme, re.M):
        bad(f"{name}: no row in README.md")
    top = sorted(os.listdir(d))
    if top != ["caps.env", "dev.tsv", "query.txt", "variants", "variants.tsv"]:
        bad(f"{name}: top-level files are {top} (no golden.txt, nothing else)")
    query = question_file(f"{name}/query.txt", os.path.join(d, "query.txt"))
    if query is None:
        continue
    qnums = question_rules(f"{name}/query.txt", query)
    if not PRONOUN.search(query):
        bad(f"{name}/query.txt: no pronoun for the subject variant (B1d)")
    caps_lines = [l for l in open(os.path.join(d, "caps.env"), encoding="utf-8").read().split("\n")
                  if l and not l.startswith("#")]
    caps = dict(l.split("=", 1) for l in caps_lines if "=" in l)
    if caps != CAPS or len(caps_lines) != len(CAPS):
        bad(f"{name}/caps.env: {caps}")
    rows = tsv(f"{name}/variants.tsv", os.path.join(d, "variants.tsv"),
               ["id", "file", "kind", "expected", "path", "answer", "why"])
    if [r[0] for r in rows] != [f"{i:02d}" for i in range(1, len(rows) + 1)] or len(rows) != 7:
        bad(f"{name}/variants.tsv: ids are not 01..07 in order")
    if sorted(r[2] for r in rows) != sorted(KINDS):
        bad(f"{name}/variants.tsv: not one variant of each kind")
    texts, listed = {}, set()
    for vid, f, kind, exp, path, ans, why in rows:
        w = f"{name}/variants.tsv row {vid}"
        if not re.fullmatch(rf"variants/{vid}-[a-z0-9-]+\.txt", f):
            bad(f"{w}: file {f!r} is not variants/{vid}-<name>.txt")
            continue
        listed.add(f.split("/", 1)[1])
        if KINDS.get(kind) != (exp, path):
            bad(f"{w}: kind {kind!r} with expected {exp!r} and path {path!r}")
        if ans != "-":
            bad(f"{w}: answer {ans!r}; no hand-written answer (B1e)")
        if not why.strip():
            bad(f"{w}: no why")
        m = WHY_NUMBER.search(WHY_LABEL.sub("", why))
        if m:
            bad(f"{w}: why carries the number {m.group(0)!r}; no hand-written answer (D71 a)")
        text = question_file(w, os.path.join(d, f))
        if text is None:
            continue
        texts[kind] = text
        question_rules(w, text)
    vdir = os.path.join(d, "variants")
    if os.path.isdir(vdir) and sorted(os.listdir(vdir)) != sorted(listed):
        bad(f"{name}/variants/: files other than those variants.tsv lists")
    if len(texts) == 7:
        same = lambda k: NUMERAL.findall(texts[k]) == qnums
        if texts["same"] != query:
            bad(f"{name}: the same variant is not byte-equal to query.txt")
        for k in ("new numbers", "reworded", "both", "subject", "near miss", "unrelated"):
            if texts[k] == query:
                bad(f"{name}: the {k} variant equals query.txt")
        if skeleton(texts["new numbers"]) != skeleton(query) or set(NUMERAL.findall(texts["new numbers"])) & set(qnums):
            bad(f"{name}: new numbers is not the query's wording with every number changed")
        for k in ("reworded", "subject", "near miss"):
            if sorted(NUMERAL.findall(texts[k])) != sorted(qnums):
                bad(f"{name}: the {k} variant does not keep the query's numbers")
        if not same("subject") or len(texts["subject"].split()) != len(query.split()):
            bad(f"{name}: the subject variant changes more than words in place")
        if set(NUMERAL.findall(texts["both"])) & set(qnums) or skeleton(texts["both"]) == skeleton(query):
            bad(f"{name}: both does not change every number and the wording")
        if skeleton(texts["reworded"]) == skeleton(query):
            bad(f"{name}: reworded keeps the wording")
        # M5/13c C5 (review r1): in lunch-payment only the pronouns say who gives. The subject
        # variant renames both people with their genders swapped and keeps who gives (the man
        # gives the woman asked about); the near miss keeps the names and swaps the pronouns, so
        # the gift is reversed; both ask the seed's unknown (the payee's balance). The giver's
        # money is never stated (review r2, Codex r2 #2: a stated giver balance makes "both
        # gifts fit" a condition Phase 3 may leave unchecked). One check per condition, each
        # with its own negative case below.
        if name == "lunch-payment":
            if query != ("Leo and Mia meet for lunch. Leo has 30 dollars. She gives him 8 dollars "
                         "for lunch and 5 dollars for a drink. How many dollars does Leo have now?"):
                bad(f"{name}: the seed no longer states only the payee's money")
            if not texts["subject"].startswith("Rosa and Omar meet for lunch. Rosa has 30 dollars. He gives her "):
                bad(f"{name}: the subject variant no longer keeps who gives")
            if not texts["subject"].endswith("How many dollars does Rosa have now?"):
                bad(f"{name}: the subject variant asks another unknown")
            if not texts["near miss"].startswith("Leo and Mia meet for lunch. Leo has 30 dollars. He gives her "):
                bad(f"{name}: the near miss no longer reverses who gives through the pronouns alone")
            if not texts["near miss"].endswith("How many dollars does Leo have now?"):
                bad(f"{name}: the near miss asks another unknown")
            # and nothing else changes: each is the seed with only those words substituted
            # (Codex 13c r2 #2)
            swapped = query.replace("She gives him", "He gives her")
            if texts["subject"] != swapped.replace("Leo", "Rosa").replace("Mia", "Omar"):
                bad(f"{name}: the subject variant changes more than the names and pronouns")
            if texts["near miss"] != swapped:
                bad(f"{name}: the near miss changes more than the pronouns")
    dev = tsv(f"{name}/dev.tsv", os.path.join(d, "dev.tsv"), ["label", "question"])
    labels = [r[0] for r in dev]
    if len(dev) != 10 or labels.count("pass") != 6 or labels.count("miss") != 4:
        bad(f"{name}/dev.tsv: {labels.count('pass')} pass and {labels.count('miss')} miss of {len(dev)} rows")
    for i, (label, q) in enumerate(dev, 2):
        question_rules(f"{name}/dev.tsv line {i}", q)
        if q in texts.values() or q == query:
            bad(f"{name}/dev.tsv line {i}: equals a variant (B1f)")
    if len({q for _, q in dev}) != len(dev):
        bad(f"{name}/dev.tsv: a question twice")
pc = open(precommit, encoding="utf-8").read()
m = re.search(r"- id: end-of-file-fixer\n(?:\s*#.*\n)*\s*exclude: (\S+)", pc)
if not m or "demo/seeds/" not in m.group(1):
    bad(".pre-commit-config.yaml: end-of-file-fixer does not exclude demo/seeds/")
for p in problems:
    print(p)
sys.exit(1 if problems else 0)
EOF

run_check() { python3 -I "$t/check.py" "$1" "$2" >"$t/out" 2>&1; }
if run_check "$root/demo/seeds" "$root/.pre-commit-config.yaml"; then
  ok "B1 the committed seeds pass every regex-decidable rule"
else
  fail "B1 the committed seeds:"; sed 's/^/     /' "$t/out"
fi

# --- the checker refuses each defect (one throwaway copy per case) -------------------------------
first="$(cd "$root/demo/seeds" && ls -d */ | head -n 1)" first="${first%/}"
refuses() { # NAME EXPECTED-OUTPUT-REGEX COMMAND...: COMMAND edits $c/<first seed>; check must fail
  local name="$1" want="$2"
  shift 2
  c="$t/case" s="$t/case/$first"
  rm -rf "$c" && cp -R "$root/demo/seeds" "$c" && cp "$root/.pre-commit-config.yaml" "$t/pc.yaml"
  "$@"
  if run_check "$c" "$t/pc.yaml"; then
    fail "the checker accepts: $name"
  elif ! grep -Eq -- "$want" "$t/out"; then
    fail "the checker refuses $name but not for the expected reason:"; sed 's/^/     /' "$t/out"
  else
    ok "the checker refuses: $name"
  fi
}
q() { cat "$root/demo/seeds/$first/query.txt"; }
setq() { printf '%s' "$1" >"$s/query.txt" && printf '%s' "$1" >"$s/variants/01-same.txt"; }
first_num() { grep -oE '[0-9]+(\.[0-9]+)?' "$root/demo/seeds/$first/query.txt" | head -n 1; }
refuses "a trailing fractional zero" "not in shortest form" setq "$(q) It costs 2.50 more."
refuses "a leading zero" "not in shortest form" setq "$(q) It costs 07 more."
refuses "a percent sign" "sign, clock time" setq "$(q) Add 13%."
refuses "a dollar sign" "sign, clock time" setq "$(q) Add \$13."
refuses "a clock time" "sign, clock time" setq "$(q) Start at 9:15."
refuses "a fraction" "sign, clock time" setq "$(q) Use 1/2."
refuses "an ordinal" "sign, clock time" setq "$(q) On the 3rd go."
refuses "a thousands separator" "sign, clock time" setq "$(q) Add 1,250."
refuses "a number word" "number word" setq "$(q) Do it twice."
refuses "a dozen" "number word" setq "$(q) Add a dozen."
refuses "a repeated numeral" "a numeral repeats" setq "$(q) Add $(first_num)."
refuses "a query without a pronoun" "no pronoun" setq "A shop sells 3 cups at 2 dollars. What is the total?"
refuses "a golden.txt" "no golden.txt" eval 'printf 5 >"$s/golden.txt"'
refuses "a hand-written answer" "no hand-written answer" eval \
  'perl -i -pe "s/\t-\t([^\t]*)\$/\t437.5\t\$1/ if \$. == 2" "$s/variants.tsv"'
refuses "a wrong expected code" "kind 'unrelated' with expected" eval \
  'perl -i -pe "s/fallback reason=below-threshold/hit/" "$s/variants.tsv"'
refuses "a same variant that differs" "not byte-equal" eval 'printf " x" >>"$s/variants/01-same.txt"'
refuses "a trailing newline" "trailing newline" eval 'printf "\n" >>"$s/variants/07-unrelated.txt"'
refuses "a new-numbers variant that keeps a number" "every number changed" eval \
  'cp "$s/query.txt" "$s/variants/02-new-numbers.txt"'
refuses "a dev question equal to a variant" "equals a variant" eval \
  'printf "pass\t%s\n" "$(cat "$s/variants/03-reworded.txt")" >"$t/row" && perl -i -ne "print unless \$. == 2" "$s/dev.tsv" && cat "$t/row" >>"$s/dev.tsv"'
refuses "five pass rows" "5 pass and 5 miss" eval \
  'perl -i -pe "s/^pass/miss/ if \$. == 2" "$s/dev.tsv"'
refuses "a caps value" "caps.env" eval \
  'perl -i -pe "s/^BUILD_CAP_USD=2\$/BUILD_CAP_USD=8/" "$s/caps.env"'
refuses "an eighth variant" "ids are not 01..07" eval \
  'printf "08\tvariants/08-extra.txt\tsame\thit\tfast\t-\textra\n" >>"$s/variants.tsv" && cp "$s/query.txt" "$s/variants/08-extra.txt"'
refuses "a seed without its README row" "no row in README.md" eval \
  'grep -v "^| \`$first\` |" "$c/README.md" >"$t/r" && cp "$t/r" "$c/README.md"'
refuses "a seed name outside [a-z0-9-]" "not a directory named" eval 'mv "$s" "$c/Bad_Name"'
refuses "the end-of-file-fixer without demo/seeds/" "does not exclude demo/seeds/" eval \
  'perl -i -pe "s#demo/seeds/\|##" "$t/pc.yaml"'
refuses "a number in a why cell" "why carries the number '17'" eval \
  'perl -i -pe "s/\t([^\t\n]*)\$/\t\$1 (17, not 43)/ if \$. == 7" "$s/variants.tsv"'
refuses "a slash-separated number in a why cell" "why carries the number '17'" eval \
  'perl -i -pe "s#\t([^\t\n]*)\$#\t\$1; M5/13c balances are 17/43 dollars# if \$. == 7" "$s/variants.tsv"'
lp="$root/demo/seeds/lunch-payment/variants"
lq="$root/demo/seeds/lunch-payment/query.txt"
refuses "a lunch-payment seed that states the giver's money" "seed no longer states only the payee" eval \
  'perl -pe "s/Leo has 30 dollars\./Leo has 30 dollars and Mia has 20 dollars./" "$lq" >"$c/lunch-payment/query.txt" && cp "$c/lunch-payment/query.txt" "$c/lunch-payment/variants/01-same.txt"'
refuses "a lunch-payment seed that states the giver's money after the gift" "seed no longer states only the payee" eval \
  'perl -pe "s/a drink\./a drink. Mia started with 20 dollars./" "$lq" >"$c/lunch-payment/query.txt" && cp "$c/lunch-payment/query.txt" "$c/lunch-payment/variants/01-same.txt"'
# each case breaks one condition and keeps the other (Codex 13c r1 m7)
refuses "a lunch-payment subject variant that reverses who gives" "subject variant no longer keeps who gives" eval \
  'perl -pe "s/He gives her/She gives him/" "$lp/05-subject.txt" >"$c/lunch-payment/variants/05-subject.txt"'
refuses "a lunch-payment subject variant that asks another unknown" "subject variant asks another unknown" eval \
  'perl -pe "s/does Rosa have now/does Omar have now/" "$lp/05-subject.txt" >"$c/lunch-payment/variants/05-subject.txt"'
refuses "a lunch-payment near miss that keeps who gives" "near miss no longer reverses who gives" eval \
  'perl -pe "s/He gives her/She gives him/" "$lp/06-near-miss.txt" >"$c/lunch-payment/variants/06-near-miss.txt"'
refuses "a lunch-payment near miss that asks another unknown" "near miss asks another unknown" eval \
  'perl -pe "s/does Leo have now/does Mia have now/" "$lp/06-near-miss.txt" >"$c/lunch-payment/variants/06-near-miss.txt"'
refuses "a lunch-payment subject variant changed in the middle" "subject variant changes more than the names" eval \
  'perl -pe "s/for lunch and/but takes back/" "$lp/05-subject.txt" >"$c/lunch-payment/variants/05-subject.txt"'
refuses "a lunch-payment near miss changed in the middle" "near miss changes more than the pronouns" eval \
  'perl -pe "s/for lunch and/but takes back/" "$lp/06-near-miss.txt" >"$c/lunch-payment/variants/06-near-miss.txt"'
refuses "too few seeds" "1 seeds; B1a wants 12 to 17" eval \
  'for d in "$c"/*/; do [[ "$d" == "$s/" ]] || rm -rf "$d"; done'
refuses "too many seeds" "18 seeds; B1a wants 12 to 17" eval \
  'cp -R "$s" "$c/zz-extra" && printf "| \`zz-extra\` | x | x | x |\n" >>"$c/README.md"'

# --- B1h's other half: every committed seed passes scripts/showcase's input check (B2c) -------
n=0
for d in "$root"/demo/seeds/*/; do
  name="$(basename "$d")" n=$((n + 1))
  if env -i PATH="/usr/bin:/bin:$(dirname "$(command -v python3)")" HOME="$t" "$root/scripts/showcase" --check \
    --demo-dir "demo/seeds/$name" >"$t/check.out" 2>&1; then ok "showcase --check passes demo/seeds/$name"; else
    fail "showcase --check refuses demo/seeds/$name: $(cat "$t/check.out")"; fi
done
((n >= 12)) || fail "the --check loop saw $n seeds"
# the loop is binding: a seed with a bad variants.tsv is refused by the same check
cp -R "$root/demo/seeds/$name" "$t/badseed" && printf '08\tvariants/01-same.txt\textra\thit\tfast\t-\tx\n' >>"$t/badseed/variants.tsv"
if env -i PATH="/usr/bin:/bin:$(dirname "$(command -v python3)")" HOME="$t" "$root/scripts/showcase" --check \
  --demo-dir "$t/badseed" >"$t/check.out" 2>&1; then fail "showcase --check accepts an eighth variant row"; else
  ok "showcase --check refuses an eighth variant row (SERVE_COUNT=7)"; fi

echo "seeds tests: $fails failed"
((fails == 0))
