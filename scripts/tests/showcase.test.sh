#!/usr/bin/env bash
# gate-weight: 20
# Tests for scripts/showcase and scripts/lib/showcase_report.py (slice M5/10b1: B2, B3, B3q, B3r,
# B4, B4r, B4i, B3t). The script runs from a throwaway copy of the repository (so editing its
# demo/showcase/ is safe) with a stub `arc` on --arc that records its argv, a fixed list of
# environment values and only whether ANTHROPIC_API_KEY is set, and prints canned output. Every
# run is under `env -i` with synthetic values; nothing is sent, no Rust is built.
# Run: scripts/tests/showcase.test.sh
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
sentinel="zq-unrelated-sentinel-7731"
keysent="sk-test-keysentinel-4410"

# --- B2: the seed and the variants, on the real files ------------------------------------------
d="$root/demo/showcase"
b2() {
  python3 -I - "$d" <<'EOF'
import os, re, sys
d = sys.argv[1]
def rd(p): return open(os.path.join(d, p), "rb").read()
q = rd("query.txt")
assert rd("golden.txt") == b"437.5"
caps = dict(l.split("=", 1) for l in rd("caps.env").decode().splitlines() if l and not l.startswith("#"))
assert caps == {"BUILD_CAP_USD": "8", "SERVE_CAP_USD": "0.5", "SOLVE_CAP_USD": "0.5", "SERVE_COUNT": "7",
                "SOLVE_STEP": "solve", "JUDGE_COMMITTEE": "2", "SERVE_RECORD": "fixtures"}, caps
nums = re.findall(rb"[0-9]+(?:\.[0-9]+)?", q)
assert nums == [b"5", b"45", b"1.5", b"20", b"2.5", b"30"], nums
for n in nums:
    assert re.fullmatch(rb"(0|[1-9][0-9]*)(\.[0-9]*[1-9])?", n), n
assert len(set(nums)) == len(nums)
assert b"," not in b"".join(nums)
rows = [l.split("\t") for l in rd("variants.tsv").decode("utf-8").split("\n") if l]
assert rows[0] == ["id", "file", "kind", "expected", "path", "answer", "why"]
rows = rows[1:]
assert len(rows) == int(caps["SERVE_COUNT"]) and len({r[0] for r in rows}) == len(rows)
assert [r[0] for r in rows] == ["01", "02", "03", "04", "05", "06", "07"]
assert [r[3] for r in rows] == ["hit"] * 4 + ["fallback reason=unexplained-number",
    "fallback reason=not-equivalent", "fallback reason=below-threshold"]
assert [r[5] for r in rows] == ["437.5", "680", "437.5", "181.5", "387.5", "587.5", "90"]
assert [r[4] for r in rows] == ["fast", "fast", "equivalence", "equivalence", "-", "equivalence", "-"]
qs = {}
for r in rows:
    b = rd(r[1]); qs[r[0]] = b
    assert len(b) <= 32768 and not b.endswith(b"\n") and b"\r" not in b and b.decode("utf-8"), r[1]
assert qs["01"] == q
assert len(q) <= 32768 and not q.endswith(b"\n") and b"\r" not in q
dev = [l.split("\t") for l in rd("dev.tsv").decode("utf-8").split("\n") if l]
assert dev[0] == ["label", "question"] and len(dev) == 11
assert [r[0] for r in dev[1:]] == ["pass"] * 6 + ["miss"] * 4
assert not {r[1].encode() for r in dev[1:]} & set(qs.values())
for f in ("variants.tsv", "dev.tsv", "caps.env"):
    assert b"\r" not in rd(f)
EOF
}
check "B2 seed, variants, dev set and caps are as specified" b2

# --- a throwaway repository with the script and its inputs -------------------------------------
repo="$t/repo"
mkdir -p "$repo/scripts/lib" "$repo/demo" "$t/home" "$t/tmp" "$t/bin" "$t/ctl" "$t/gemma" "$t/fx"
cp "$root/scripts/showcase" "$repo/scripts/"
cp "$root/scripts/lib/showcase_report.py" "$repo/scripts/lib/"
cp -R "$root/demo/showcase" "$repo/demo/"
printf '/target/\n/runs/\n' >"$repo/.gitignore" # D75 b: the live build's output and run dirs are ignored
git -C "$repo" init -q
git -C "$repo" add -A
git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm init
for f in model.safetensors tokenizer.json dense1.safetensors dense2.safetensors config.json \
  pooling.json dense1.json dense2.json; do : >"$t/gemma/$f"; done
echo '{"format":"test"}' >"$t/fx/calibration.json"
cp "$here/showcase/transcript.txt" "$t/transcript.txt"

# The stub arc. ctl files: rc-<sub> / rc-serve-NN (exit code), <sub>.out / serve-NN.out (stdout),
# serve-NN.err (stderr), kill-<sub> / kill-serve-NN (the stub kills its parent, the script),
# hold-<sub> / hold-serve-NN (once: writes a line to $t/held.fifo, then waits for a line on
# $t/release.fifo; see hold_open),
# no-calibrate (calibrate --help fails), record-fixtures (serve --help
# lists it), help.hook (a one-shot script run by `calibrate --help`: the live refusals, after the
# checks of DIR and before the snapshot), hook-<sub> / hook-serve-NN (a one-shot script run before
# the step's output: D75 b's commit, edit or binary swap mid-run). Each call:
# $t/log/NNN/{argv,env,self} (self: the path the stub ran as, D75 b's private copy).
cat >"$t/bin/arc" <<EOF
#!/bin/bash
T="$t"
EOF
cat >>"$t/bin/arc" <<'EOF'
mkdir -p "$T/log"
n=$(( $(cat "$T/log/n" 2>/dev/null || echo 0) + 1 )); echo "$n" >"$T/log/n"
d="$T/log/$(printf %03d "$n")"; mkdir "$d"
printf '%s\n' "$@" >"$d/argv"
echo "$0" >"$d/self"
for v in ARC_BUDGET_USD ARC_RECORD ARC_FIXTURES_DIR HOME RUSTUP_HOME CARGO_HOME ARC_RUN_ID; do
  if [ -n "${!v+x}" ]; then echo "$v=${!v}"; else echo "$v unset"; fi
done >"$d/env"
if [ -n "${ANTHROPIC_API_KEY+x}" ]; then echo "key set"; else echo "key unset"; fi >>"$d/env"
arg() { local want="$1"; shift; while [ $# -gt 0 ]; do [ "$1" = "$want" ] && { echo "$2"; return; }; shift; done; }
sub="${1:-}"
[ "${2:-}" = --help ] || [ "$sub" = --help ] && {
  [ "$sub" = calibrate ] && mv "$T/ctl/help.hook" "$T/ctl/help.hook.ran" 2>/dev/null && bash "$T/ctl/help.hook.ran"
  [ "$sub" = calibrate ] && [ -e "$T/ctl/no-calibrate" ] && exit 2
  [ "$sub" = serve ] && [ -e "$T/ctl/record-fixtures" ] && echo "  --record-fixtures"
  [ "$sub" = --help ] && [ -e "$T/ctl/arc-broken" ] && exit 1
  exit 0; }
key="$sub"
[ "$sub" = serve ] && key="serve-$(basename "$(arg --question "$@")" | cut -c1-2)"
[ -e "$T/ctl/kill-$key" ] && kill -9 "$PPID" # an interrupted run: the script dies mid-step
if mv "$T/ctl/hook-$key" "$T/ctl/hook-$key.ran" 2>/dev/null; then bash "$T/ctl/hook-$key.ran"; fi
# a step still running: block until the test releases it. One-shot (the mv is atomic): a second
# script that wrongly gets this far runs on and fails the test instead of hanging it.
if mv "$T/ctl/hold-$key" "$T/ctl/held-$key" 2>/dev/null; then
  echo held >"$T/held.fifo"; read -r _ <"$T/release.fifo"
fi
case "$sub" in
  solve) out="$(arg --out "$@")"; cp "$T/transcript.txt" "$out"; echo "answer 437.5" ;;
  build) mkdir -p "$(arg --store "$@")"; echo "build: saved"; echo "trace: info span" >&2 ;;
  show) echo "functions: 1" ;;
  calibrate) echo '{"format":"cal"}' >"$(arg --out "$@")"; echo "calibrated" ;;
  serve) q="$(arg --question "$@")"; key="serve-$(basename "$q" | cut -c1-2)"
         printf 'outcome hit\nanswer profit = 437.5\n' ;;
  container-context) mkdir -p "$2"; echo "image arc-build:test"; echo "label sha256:00" ;;
esac >"$T/stdout.tmp"
if [ -f "$T/ctl/$key.out" ]; then cat "$T/ctl/$key.out"; else cat "$T/stdout.tmp"; fi
rm -f "$T/stdout.tmp"
[ -f "$T/ctl/$key.err" ] && cat "$T/ctl/$key.err" >&2
exit "$(cat "$T/ctl/rc-$key" 2>/dev/null || echo 0)"
EOF
# The stub runtime: `image inspect --format …` prints the inputs label (ctl/image-label, default the
# stub arc's), fails with ctl/no-image, and notes whether it saw the key in $t/rtkey.
cat >"$t/bin/runtime" <<EOF
#!/bin/bash
if [ -n "\${ANTHROPIC_API_KEY+x}" ]; then echo "key set" >>"$t/rtkey"; else echo "key unset" >>"$t/rtkey"; fi
[ -e "$t/ctl/no-image" ] && exit 1
cat "$t/ctl/image-label" 2>/dev/null || echo sha256:00
EOF
chmod +x "$t/bin/arc" "$t/bin/runtime"
# The stub cargo (D75 b: a live run builds its own arc). Each call appends its argv and whether
# it saw the key to $t/cargo.log, then copies the stub arc to <--target-dir>/release/arc. ctl:
# cargo-fail (the build fails), cargo.hook (a one-shot script run after the copy: a commit or an
# edit during the build).
mkdir -p "$t/cbin"
cat >"$t/cbin/cargo" <<EOF
#!/bin/bash
T="$t"
EOF
cat >>"$t/cbin/cargo" <<'EOF'
{ echo "$*"; if [ -n "${ANTHROPIC_API_KEY+x}" ]; then echo "key set"; else echo "key unset"; fi; } >>"$T/cargo.log"
[ -e "$T/ctl/cargo-fail" ] && { echo "error: could not compile" >&2; exit 101; }
td=""; while [ $# -gt 0 ]; do [ "$1" = --target-dir ] && td="$2"; shift; done
# fix r2: ctl/cargo-triple builds under <target-dir>/<triple>/release (a cargo config's
# build.target); the binary is reported on stdout as cargo's compiler-artifact message
out="$td/release"; [ -e "$T/ctl/cargo-triple" ] && out="$td/aarch64-test-triple/release"
mkdir -p "$out" && cp "$T/bin/arc" "$out/arc" || exit 1
echo '{"reason":"compiler-artifact","target":{"name":"arc_cli","kind":["lib"]},"executable":null}'
printf '{"reason":"compiler-artifact","target":{"name":"arc","kind":["bin"]},"executable":"%s"}\n' "$out/arc"
echo '{"reason":"build-finished","success":true}'
env | LC_ALL=C sort >"$T/cargo.env"
if mv "$T/ctl/cargo.hook" "$T/ctl/cargo.hook.ran" 2>/dev/null; then bash "$T/ctl/cargo.hook.ran"; fi
exit 0
EOF
chmod +x "$t/cbin/cargo"

serve_outs() { # canned serve outputs that match variants.tsv (02 as 680.0: a decimal compare)
  printf 'outcome hit\nanswer profit = 680.0\n' >"$t/ctl/serve-02.out"
  printf 'outcome hit\nanswer profit = 181.5\n' >"$t/ctl/serve-04.out"
  printf 'outcome fallback reason=unexplained-number\nanswer 387.5\n' >"$t/ctl/serve-05.out"
  printf 'outcome fallback reason=not-equivalent\nanswer 587.5\n' >"$t/ctl/serve-06.out"
  printf 'outcome fallback reason=below-threshold\nanswer 90\n' >"$t/ctl/serve-07.out"
  # stub `--trace info` stderr (10b2 B3'): the path column of variants.tsv
  local id
  for id in 01 02 05 07; do printf '%s\n' "$fast_trace" >"$t/ctl/serve-$id.err"; done
  for id in 03 04 06; do printf '%s\n' "$eq_trace" >"$t/ctl/serve-$id.err"; done
}
# Stub traces in D66's fmt form (the real token is pinned by arc-cli's e2e_serve_cli): a serve
# without and with an `equivalence` span close line.
fast_trace='2026-11-27T00:00:00.000001Z  INFO serve:check{outcome=ok fast_accept=true ms=0}: arc_serve::flow: close time.busy=10.0µs time.idle=1.00µs
2026-11-27T00:00:00.000002Z  INFO serve{outcome=hit ms=3}: arc_serve::flow: close time.busy=3.00ms time.idle=1.00µs'
eq_trace='2026-11-27T00:00:00.000001Z  INFO serve:equivalence{verdict=same ms=1}: arc_serve::flow: close time.busy=1.00ms time.idle=1.00µs
2026-11-27T00:00:00.000002Z  INFO serve{outcome=hit ms=3}: arc_serve::flow: close time.busy=3.00ms time.idle=1.00µs'
reset() { rm -rf "$t/log" "$t/ctl" "$t/cargo.log" "$t/cargo.env"; mkdir -p "$t/ctl" "$t/runs"; serve_outs; } # run dirs stay: each test names its own
live_env=(ARC_SHOWCASE_LIVE=1 ARC_LIVE=1 "ANTHROPIC_API_KEY=$keysent" "ARC_GEMMA_DIR=$t/gemma"
  "ARC_CONTAINER_RUNTIME=$t/bin/runtime")
# sc [VAR=VALUE...] -- ARGS...: the script under env -i; stdout+stderr in $t/out, status in $rc.
# The stub cargo is first on PATH. --arc is the stub arc unless ARGS hold --live (D75 b: a live
# run builds its own) or their own --arc.
sc() {
  local envs=() arcs=(--arc "$t/bin/arc") a
  while [[ "$1" != -- ]]; do envs+=("$1"); shift; done
  shift
  for a in "$@"; do [[ "$a" == --live || "$a" == --arc ]] && arcs=(); done
  rc=0
  env -i PATH="$t/cbin:$PATH" HOME="$t/home" TMPDIR="$t/tmp" SHOWCASE_UNRELATED="$sentinel" \
    ${envs[@]+"${envs[@]}"} "$repo/scripts/showcase" ${arcs[@]+"${arcs[@]}"} "$@" >"$t/out" 2>&1 || rc=$?
}
calls() { local f; for f in "$t"/log/[0-9]*/argv; do [[ -f "$f" ]] && head -n 1 "$f"; done; }
paid_calls() { # calls that are not --help, container-context or show
  local f; for f in "$t"/log/[0-9]*/argv; do
    [[ -f "$f" ]] || continue
    grep -qx -- --help "$f" && continue
    case "$(head -n 1 "$f")" in container-context|show) ;; *) head -n 1 "$f" ;; esac
  done
}
call_of() { # the log dir of the Nth call whose argv has line $1 first (N = $2, default 1)
  local f n=0; for f in "$t"/log/[0-9]*/argv; do
    [[ -f "$f" && "$(head -n 1 "$f")" == "$1" ]] && ! grep -qx -- --help "$f" || continue
    n=$((n + 1)); ((n == ${2:-1})) && { dirname "$f"; return; }
  done
}
has_arg() { grep -qxF -- "$2" "$1/argv"; }
arg_after() { awk -v k="$2" 'p { print; exit } $0 == k { p = 1 }' "$1/argv"; }
envv() { grep -x -- "$2" "$1/env" >/dev/null; }
# A held step without polling: fd 3 and 4 hold both FIFOs open read-write (so neither side's
# open blocks); hold_wait reads the stub's "held" line (at most 20 s), hold_release sends a line.
hold_open() {
  rm -f "$t/held.fifo" "$t/release.fifo"; mkfifo "$t/held.fifo" "$t/release.fifo"
  exec 3<>"$t/held.fifo" 4<>"$t/release.fifo"
}
hold_wait() { local l; read -t 20 -r l <&3 || true; }
hold_release() { echo go >&4; }
hold_close() { exec 3>&- 4>&-; rm -f "$t/held.fifo" "$t/release.fifo"; }

# --- replay: default directory and its error ---------------------------------------------------
reset
sc -- --out "$t/runs/r0"
check "replay default: missing crates/arc-cli/tests/fixtures/mvp is exit 2 naming it" \
  test "$rc" = 2 -a -n "$(grep 'crates/arc-cli/tests/fixtures/mvp' "$t/out")" -a ! -e "$t/log" -a ! -e "$t/runs/r0"
mkdir -p "$repo/crates/arc-cli/tests/fixtures/mvp"
cp "$t/fx/calibration.json" "$repo/crates/arc-cli/tests/fixtures/mvp/"
git -C "$repo" add -A
git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm mvp
reset
sc -- --out "$t/runs/r1"
run="$t/runs/r1" mvp="$repo/crates/arc-cli/tests/fixtures/mvp"
check "replay default run exits 0" test "$rc" = 0
check "replay default: steps replay from crates/arc-cli/tests/fixtures/mvp/<step>" \
  test "$(arg_after "$(call_of build)" --replay)" = "$mvp/build" -a "$(arg_after "$(call_of solve)" --replay)" = "$mvp/solve" \
  -a "$(arg_after "$(call_of serve 7)" --replay)" = "$mvp/serve-07"

# --- replay: a full run with an explicit directory ---------------------------------------------
reset
sc RUSTUP_HOME=/opt/rustup "ANTHROPIC_API_KEY=$keysent" ARC_BUDGET_USD=100 ARC_RECORD=1 -- --replay "$t/fx" --out "$t/runs/r2"
run="$t/runs/r2"
check "replay run exits 0" test "$rc" = 0
check "lock: RUN_DIR/lock is gone after a normal finish" test ! -e "$run/lock" -a ! -L "$run/lock"
check "step order: solve, build, show, serves" test "$(calls | tr '\n' ' ')" = \
  "solve build show serve serve serve serve serve serve serve "
s="$(call_of solve)" b="$(call_of build)" sh="$(call_of show)" s1="$(call_of serve 1)" s7="$(call_of serve 7)"
check "solve: the snapshot's query, transcript into RUN_DIR, replay namespace" test \
  "$(cat "$s/argv" | tr '\n' ' ')" = "solve --question $run/inputs/query.txt --out $run/transcript.txt --replay $t/fx/solve "
check "build argv: snapshot inputs, source model, store, trace, print-tests, committee 2, replay" test \
  "$(cat "$b/argv" | tr '\n' ' ')" = "build --query $run/inputs/query.txt --transcript $run/transcript.txt --golden $run/inputs/golden.txt --source-model claude-opus-5-5 --store $run/store --trace info --print-tests --judge-committee 2 --replay $t/fx/build "
check "arc show gets --store alone (no --replay)" test "$(cat "$sh/argv" | tr '\n' ' ')" = "show --store $run/store "
check "serve argv: question, store, calibration, trace, replay namespace" test \
  "$(cat "$s1/argv" | tr '\n' ' ')" = "serve --question $run/inputs/variants/01-same.txt --store $run/store --calibration $run/calibration.json --trace info --replay $t/fx/serve-01 "
check "serve 07 reads variant 07" has_arg "$s7" "$run/inputs/variants/07-unrelated.txt"
check "replay: private HOME, toolchain homes kept, no key, no caps, no recording" bash -c '
  for d in "$@"; do grep -qx "HOME='"$run"'/home" "$d/env" && grep -qx "RUSTUP_HOME=/opt/rustup" "$d/env" &&
    grep -qx "CARGO_HOME='"$t"'/home/.cargo" "$d/env" && grep -qx "key unset" "$d/env" &&
    grep -qx "ARC_BUDGET_USD unset" "$d/env" && grep -qx "ARC_RECORD unset" "$d/env" || exit 1; done' _ "$s" "$b" "$sh" "$s1"
check "replay calibration copies DIR/calibration.json (0600)" bash -c \
  'cmp -s "$1/calibration.json" "$2/calibration.json" &&
   python3 -I -c "import os, stat, sys; sys.exit(stat.S_IMODE(os.stat(sys.argv[1]).st_mode) != 0o600)" "$1/calibration.json"' _ "$run" "$t/fx"
check "run record: run.json and one directory per step with argv, stdout, stderr, status, ms" python3 -I - "$run" <<'EOF'
import json, os, re, sys
r = sys.argv[1]
j = json.load(open(f"{r}/run.json"))
want = ["01-solve", "02-build", "03-show", "04-calibrate"] + [f"{i + 5:02d}-serve-{i + 1:02d}" for i in range(7)]
assert j["format"] == "arc-showcase-run" and j["version"] == 1 and j["mode"] == "replay", j
assert re.fullmatch(r"[0-9a-f]{40}", j["head"]) and j["dirty"] is False and j["replay"].endswith("/fx"), j
assert j["steps"] == want, j["steps"]
assert j["demo_dir"] == "demo/showcase", j  # M5/12 B2d
assert list(j) == ["format", "version", "mode", "head", "dirty", "replay", "demo_dir", "steps"], list(j)
assert sorted(os.listdir(f"{r}/steps")) == want
for s in want:
    assert sorted(os.listdir(f"{r}/steps/{s}")) == ["argv", "ms", "status", "stderr", "stdout"], s
    assert open(f"{r}/steps/{s}/status").read() == "0\n" and re.fullmatch(r"[0-9]+\n", open(f"{r}/steps/{s}/ms").read())
assert os.path.getsize(f"{r}/run.json") <= 65536
for dp, dn, fn in os.walk(r):
    assert os.stat(dp).st_mode & 0o077 == 0, dp
assert os.path.isfile(f"{r}/report.html")
EOF
check "summary: one line per variant, decimal compare (680 = 680.0), no mismatch" bash -c '
  grep -qx "variant 01 same: expected hit, got hit, answer 437.5" "$1" &&
  grep -qx "variant 02 new numbers: expected hit, got hit, answer 680.0" "$1" &&
  grep -qx "variant 07 unrelated: expected fallback reason=below-threshold, got fallback reason=below-threshold, answer 90" "$1" &&
  ! grep -q mismatch "$1" && [[ $(grep -c "^variant " "$1") == 7 ]]' _ "$t/out"

# --- summary mismatches and a failed serve in replay -------------------------------------------
reset
printf 'outcome hit\nanswer profit = 437.5\n' >"$t/ctl/serve-05.out"   # a false hit
printf 'outcome hit\nanswer profit = 437\n' >"$t/ctl/serve-03.out"     # a wrong answer
echo 1 >"$t/ctl/rc-serve-04"
sc -- --replay "$t/fx" --out "$t/runs/r3"
check "summary flags the outcome and the answer mismatches" bash -c '
  grep -qx "variant 05 near miss, extra quantity: expected fallback reason=unexplained-number, got hit, answer 437.5 mismatch (expected answer 387.5)" "$1" &&
  grep -qx "variant 03 reworded: expected hit, got hit, answer 437 mismatch (expected answer 437.5)" "$1" &&
  [[ $(grep -c "^variant .* mismatch" "$1") == 2 ]]' _ "$t/out"
check "replay: a failed serve does not stop the run, exit 1 at the end" test "$rc" = 1 -a "$(calls | grep -c serve)" = 7
check "the report shows a mismatch banner" grep -q 'class="banner">variant 05' "$t/runs/r3/report.html"

# --- 10b2 B3': the path column from each serve's --trace info stderr ---------------------------
reset
printf '%s\n' "$eq_trace" >"$t/ctl/serve-01.err"   # expected fast, an equivalence span closed
printf '%s\n' "$fast_trace" >"$t/ctl/serve-03.err" # expected equivalence, none closed
printf '%s\n' "$eq_trace" >"$t/ctl/serve-07.err"   # expected -, a fallback after an equivalence span
# expected fast: "equivalence" only outside a span name in a close line (an event line, a field
# value, a longer name) is not the span
printf '%s\n' "$fast_trace" \
  '2026-11-27T00:00:00.000003Z  INFO serve:equivalence{verdict=same}: arc_serve::flow: equivalence called' \
  '2026-11-27T00:00:00.000004Z  INFO serve{outcome=equivalence}: arc_serve::flow: close time.busy=1.00ms' \
  '2026-11-27T00:00:00.000005Z  INFO serve:no_equivalence{ms=1}: arc_serve::flow: close time.busy=1.00ms' \
  'embedder: recorded vectors from /r/ equivalence{x}: close time.busy=/embeddings' \
  >"$t/ctl/serve-02.err"
sc -- --replay "$t/fx" --out "$t/runs/rpath"
check "B3' summary compares the path: fast, equivalence and - from stub traces" bash -c '
  grep -qx "variant 01 same: expected hit, got hit, answer 437.5 mismatch (expected path fast, got path equivalence)" "$1" &&
  grep -qx "variant 03 reworded: expected hit, got hit, answer 437.5 mismatch (expected path equivalence, got path fast)" "$1" &&
  grep -qx "variant 07 unrelated: expected fallback reason=below-threshold, got fallback reason=below-threshold, answer 90 mismatch (expected path -, got path equivalence)" "$1" &&
  grep -qx "variant 02 new numbers: expected hit, got hit, answer 680.0" "$1" &&
  grep -qx "variant 06 near miss, changed unknown: expected fallback reason=not-equivalent, got fallback reason=not-equivalent, answer 587.5" "$1" &&
  [[ $(grep -c "^variant .* mismatch" "$1") == 3 ]]' _ "$t/out"
printf 'outcome hit\nanswer profit = 437\n' >"$t/ctl/serve-03.out"
sc -- --replay "$t/fx" --out "$t/runs/rpath2"
check "B3' an answer and a path mismatch on one line" grep -qx \
  "variant 03 reworded: expected hit, got hit, answer 437 mismatch (expected answer 437.5; expected path equivalence, got path fast)" "$t/out"

# --- --transcript and the switches -------------------------------------------------------------
reset
sc -- --replay "$t/fx" --out "$t/runs/r4" --transcript "$t/transcript.txt"
check "--transcript (replay): no solve step, the file is the build's transcript, no source model" bash -c '
  [[ $1 == 0 ]] && ! grep -qx solve <<<"$2" && cmp -s "$3/transcript.txt" "$4" && cmp -s "$3/inputs/transcript.txt" "$4" &&
  ! grep -qx -- --source-model "$5/argv"' _ "$rc" "$(calls)" "$t/runs/r4" "$t/transcript.txt" "$(call_of build)"
# commits the change: live mode refuses an input that differs from HEAD (M5/12 B2b)
set_cap() {
  sed -i.bak "s/^$1=.*/$1=$2/" "$repo/demo/showcase/caps.env" && rm "$repo/demo/showcase/caps.env.bak"
  git -C "$repo" diff --quiet -- demo/showcase/caps.env ||
    git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm caps -- demo/showcase/caps.env
}
set_cap SOLVE_STEP transcript
reset
sc -- --replay "$t/fx" --out "$t/runs/r5"
check "SOLVE_STEP=transcript: --transcript required (exit 2, nothing run)" test "$rc" = 2 -a ! -e "$t/log"
sc -- --replay "$t/fx" --out "$t/runs/r5" --transcript "$t/transcript.txt"
check "SOLVE_STEP=transcript: no solve step in replay" test "$rc" = 0 -a "$(calls | head -n 1)" = build
reset
sc "${live_env[@]}" -- --live --out "$t/runs/r5l"
check "SOLVE_STEP=transcript: --transcript required in live mode too" test "$rc" = 2 -a -z "$(paid_calls)"
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --out "$t/runs/r5m" --transcript "$t/transcript.txt"
check "SOLVE_STEP=transcript live: no solve, the hard bound drops SOLVE_CAP_USD (\$11.50)" bash -c '
  [[ $1 == 0 ]] && [[ "$(head -n 1 <<<"$2")" == build ]] && grep -q "hard bound \$11.50" "$3"' _ "$rc" "$(paid_calls)" "$t/out"
set_cap SOLVE_STEP solve
set_cap JUDGE_COMMITTEE 1
reset
sc -- --replay "$t/fx" --out "$t/runs/r6"
check "JUDGE_COMMITTEE=1: no --judge-committee flag" bash -c '! grep -q judge-committee "$1/argv" && [[ $2 == 0 ]]' _ "$(call_of build)" "$rc"
set_cap JUDGE_COMMITTEE 2
for bad in "SOLVE_STEP=both" "JUDGE_COMMITTEE=3" "SERVE_RECORD=on" "BUILD_CAP_USD=8;touch x" "EXTRA_KEY=1" \
  "SERVE_COUNT=7 " "BUILD_CAP_USD=1e3"; do
  cp "$repo/demo/showcase/caps.env" "$t/caps.keep"
  key="${bad%%=*}"
  if grep -q "^$key=" "$t/caps.keep"; then grep -v "^$key=" "$t/caps.keep" >"$repo/demo/showcase/caps.env"; fi
  printf '%s\n' "$bad" >>"$repo/demo/showcase/caps.env"
  reset
  sc -- --replay "$t/fx" --out "$t/runs/bad"
  check "caps.env line '$bad' refused (exit 2, nothing run)" test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/x" -a ! -e "$t/runs/bad"
  cp "$t/caps.keep" "$repo/demo/showcase/caps.env"
done

# --- live refusals: exit 2, the stub never called ----------------------------------------------
refuse() { # what, then env assignments, then --, then args
  local what="$1"; shift
  reset
  sc "$@"
  check "live refused: $what (exit 2, stub never called)" test "$rc" = 2 -a ! -e "$t/log"
}
refuse "no ARC_SHOWCASE_LIVE" ARC_LIVE=1 "ANTHROPIC_API_KEY=$keysent" -- --live --out "$t/runs/l"
refuse "no ARC_LIVE" ARC_SHOWCASE_LIVE=1 "ANTHROPIC_API_KEY=$keysent" -- --live --out "$t/runs/l"
refuse "no ANTHROPIC_API_KEY" ARC_SHOWCASE_LIVE=1 ARC_LIVE=1 -- --live --out "$t/runs/l"
mkdir -p "$t/exists"
refuse "an existing --out" "${live_env[@]}" -- --live --out "$t/exists"
refuse "no --out" "${live_env[@]}" -- --live
for v in ANTHROPIC_BASE_URL=https://example.invalid ARC_MODEL_SOURCE=x ARC_EFFORT_JUDGE=low \
  ARC_MAX_TOKENS_BUILDER=1 ARC_RECORD=1 ARC_FIXTURES_DIR=/tmp/x ARC_RECORD=; do
  refuse "$v in the environment" "${live_env[@]}" "$v" -- --live --out "$t/runs/l"
done
for cap in 9 0 abc 8.0000001 ""; do
  refuse "ARC_SHOWCASE_BUILD_CAP=$cap" "${live_env[@]}" "ARC_SHOWCASE_BUILD_CAP=$cap" -- --live --out "$t/runs/l"
done
refuse "--transcript while SOLVE_STEP=solve" "${live_env[@]}" -- --live --out "$t/runs/l" --transcript "$t/transcript.txt"
cp "$repo/demo/showcase/variants.tsv" "$t/variants.keep"
printf '08\tvariants/07-unrelated.txt\textra\thit\t-\t1\tan eighth row\n' >>"$repo/demo/showcase/variants.tsv"
refuse "an eighth variant" "${live_env[@]}" -- --live --out "$t/runs/l"
cp "$t/variants.keep" "$repo/demo/showcase/variants.tsv"
printf '01\tvariants/07-unrelated.txt\tdup\thit\t-\t1\tx\n' >"$t/v.tsv"
{ head -n 7 "$t/variants.keep"; cat "$t/v.tsv"; } >"$repo/demo/showcase/variants.tsv"
refuse "a repeated variant id" "${live_env[@]}" -- --live --out "$t/runs/l"
cp "$t/variants.keep" "$repo/demo/showcase/variants.tsv"
reset
touch "$t/ctl/no-calibrate"
sc "${live_env[@]}" -- --live --out "$t/runs/l"
check "live refused while arc calibrate --help fails (exit 2, nothing paid)" test "$rc" = 2 -a -z "$(paid_calls)" -a ! -e "$t/runs/l"

# --- live preflight: exit 1, nothing paid ------------------------------------------------------
preflight_fails() { # what, the diagnostic it must print, then sc's arguments
  local what="$1" diag="$2"; shift 2
  sc "$@"
  check "live preflight refuses: $what (exit 1, nothing paid, says so)" bash -c \
    '[[ $1 == 1 && -z $2 ]] && grep -qF -- "$3" "$4"' _ "$rc" "$(paid_calls)" "$diag" "$t/out"
}
rf() { reset; touch "$t/ctl/record-fixtures"; } # every preflight check but the one under test passes
rf
preflight_fails "no Gemma weights" "Gemma weights missing" ARC_SHOWCASE_LIVE=1 ARC_LIVE=1 "ANTHROPIC_API_KEY=$keysent" \
  "ARC_GEMMA_DIR=$t/nogemma" "ARC_CONTAINER_RUNTIME=$t/bin/runtime" -- --live --out "$t/runs/p1"
rf; touch "$t/ctl/no-image"
preflight_fails "no build image" "build image is missing or stale" "${live_env[@]}" -- --live --out "$t/runs/p2"
rf; echo sha256:11 >"$t/ctl/image-label"
preflight_fails "a stale build image (inputs label differs)" "build image is missing or stale" "${live_env[@]}" -- --live --out "$t/runs/p2b"
rf; touch "$t/ctl/arc-broken"
preflight_fails "arc does not run" "does not run" "${live_env[@]}" -- --live --out "$t/runs/p3"
rf; mkdir -p "$t/gw" && chmod 777 "$t/gw"
preflight_fails "a group or world writable RUN_DIR parent" "group or world writable" "${live_env[@]}" -- --live --out "$t/gw/run"
reset # the committed caps.env: SERVE_RECORD=fixtures (Q1 a)
preflight_fails "the default SERVE_RECORD=fixtures while arc serve --help lacks --record-fixtures" \
  "needs \`arc serve --record-fixtures\`" "${live_env[@]}" -- --live --out "$t/runs/p4"

# --- live runs (stub): caps, recording, HOME, stop rule ----------------------------------------
reset
touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --out "$t/runs/lf"
run="$t/runs/lf"
v3="$(call_of serve 3)"
check "SERVE_RECORD=fixtures: each serve records into its own namespace with --record-fixtures" bash -c '
  [[ $1 == 0 ]] && grep -qx -- --record-fixtures "$2/argv" && grep -qx "ARC_RECORD=1" "$2/env" &&
  grep -qx "ARC_FIXTURES_DIR=$3/fixtures/serve-03" "$2/env" && grep -qx "$3/fixtures/serve-03/embeddings" "$2/argv" &&
  grep -qx "ARC_BUDGET_USD=0.5" "$2/env"' _ "$rc" "$v3" "$run"
set_cap SERVE_RECORD skip
reset
sc "${live_env[@]}" -- --live --out "$t/runs/ls"
check "SERVE_RECORD=skip: no live serve, calibration runs, summary says skipped, bound \$8.50" bash -c '
  [[ $1 == 0 ]] && [[ "$(tr "\n" " " <<<"$2")" == "solve build calibrate " ]] && grep -q "serves skipped" "$3" &&
  grep -q "hard bound \$8.50" "$3"' _ "$rc" "$(paid_calls)" "$t/out"
set_cap SERVE_RECORD off
reset
sc "${live_env[@]}" ARC_BUDGET_USD=100 RUSTUP_HOME=/opt/rustup -- --live --out "$t/runs/lv"
run="$t/runs/lv"
s="$(call_of solve)" b="$(call_of build)" c="$(call_of calibrate)" v1="$(call_of serve 1)" v7="$(call_of serve 7)"
check "live run exits 0 and prints the hard bound \$12.00 first" bash -c \
  '[[ $1 == 0 ]] && [[ "$(grep -n "hard bound \$12.00" "$2" | cut -d: -f1)" == 1 ]]' _ "$rc" "$t/out"
check "live order: solve, build, show, calibrate, 7 serves" test "$(calls | grep -vx -- --help | grep -v container-context | tr '\n' ' ')" = \
  "calibrate solve build show calibrate serve serve serve serve serve serve serve "
check "live solve: cap 0.5 from caps.env, its own fixture namespace, the key set, HOME kept" bash -c '
  grep -qx "ARC_BUDGET_USD=0.5" "$1/env" && grep -qx "ARC_RECORD=1" "$1/env" && grep -qx "ARC_FIXTURES_DIR=$2/fixtures/solve" "$1/env" &&
  grep -qx "key set" "$1/env" && grep -qx "HOME=$3/home" "$1/env" && grep -qx -- --max-cost "$1/argv" && grep -qx 0.5 "$1/argv" &&
  ! grep -qx -- --replay "$1/argv"' _ "$s" "$run" "$t"
check "live build: ARC_BUDGET_USD=8 whatever the caller exported, recording, embeddings, no replay" bash -c '
  grep -qx "ARC_BUDGET_USD=8" "$1/env" && grep -qx "ARC_FIXTURES_DIR=$2/fixtures/build" "$1/env" &&
  grep -qx "$2/fixtures/build/embeddings" "$1/argv" && grep -qx -- --record-embeddings "$1/argv" &&
  grep -qx "HOME=$3/home" "$1/env" && grep -qx "RUSTUP_HOME=/opt/rustup" "$1/env" && ! grep -qx -- --replay "$1/argv" &&
  grep -qx -- --judge-committee "$1/argv" && grep -qx -- --print-tests "$1/argv"' _ "$b" "$run" "$t"
check "live calibrate: gemma, records embeddings in its own namespace, writes RUN_DIR/calibration.json" test \
  "$(cat "$c/argv" | tr '\n' ' ')" = "calibrate --store $run/store --dev $run/inputs/dev.tsv --out $run/calibration.json --embedder gemma --record-embeddings $run/fixtures/calibrate/embeddings "
check "live serves (SERVE_RECORD=off): cap 0.5 and --max-serve-cost 0.5, no recording variable or flag" bash -c '
  for d in "$1" "$2"; do grep -qx "ARC_BUDGET_USD=0.5" "$d/env" && grep -qx "ARC_RECORD unset" "$d/env" &&
    grep -qx "ARC_FIXTURES_DIR unset" "$d/env" && grep -qx -- --max-serve-cost "$d/argv" && grep -qx 0.5 "$d/argv" &&
    ! grep -q record "$d/argv" && grep -qx -- --trace "$d/argv" || exit 1; done' _ "$v1" "$v7"
check "live run record says mode live, replay null" python3 -I -c '
import json, sys; j = json.load(open(sys.argv[1])); assert j["mode"] == "live" and j["replay"] is None' "$run/run.json"
reset
rm -f "$t/rtkey"
sc "${live_env[@]}" ARC_SHOWCASE_BUILD_CAP=5.254 -- --live --out "$t/runs/lc"
check "ARC_SHOWCASE_BUILD_CAP=5.254 is the build's ARC_BUDGET_USD; the bound rounds up (\$9.26)" bash -c '
  [[ $1 == 0 ]] && grep -qx "ARC_BUDGET_USD=5.254" "$2/env" && grep -q "hard bound \$9.26" "$3"' _ "$rc" "$(call_of build)" "$t/out"
# Codex B1: tracing goes off at entry, whatever the caller turned on (bash -x, SHELLOPTS, BASH_XTRACEFD)
reset; touch "$t/ctl/record-fixtures"
rc=0
env -i PATH="$t/cbin:$PATH" HOME="$t/home" TMPDIR="$t/tmp" SHOWCASE_UNRELATED="$sentinel" "${live_env[@]}" \
  SHELLOPTS=xtrace BASH_XTRACEFD=1 bash -x "$repo/scripts/showcase" --live --out "$t/runs/xt" \
  >"$t/xt.stdout" 2>"$t/xt.stderr" || rc=$?
check "bash -x scripts/showcase (SHELLOPTS=xtrace, BASH_XTRACEFD=1): tracing off at entry, key in neither stream" bash -c '
  [[ $1 == 0 ]] && grep -q "set +x" "$2" "$3" && ! grep -qF "$4" "$2" "$3" && grep -q "hard bound" "$2"' _ "$rc" "$t/xt.stdout" "$t/xt.stderr" "$keysent"
for step in solve build serve-02; do
  reset
  echo 3 >"$t/ctl/rc-$step"
  sc "${live_env[@]}" -- --live --out "$t/runs/stop-$step"
  case "$step" in
    solve) want="solve" ;; build) want="solve build" ;; serve-02) want="solve build calibrate serve serve" ;;
  esac
  check "live stop rule: a failing $step ends the run (exit 1, no later paid step)" \
    test "$rc" = 1 -a "$(paid_calls | tr '\n' ' ')" = "$want "
done
reset; touch "$t/ctl/record-fixtures"; echo 143 >"$t/ctl/rc-show"
sc "${live_env[@]}" -- --live --out "$t/runs/stop-show"
check "a show ended by a signal (143) ends the live run: exit 1, no calibrate or serve (fix r2 row 5)" \
  test "$rc" = 1 -a "$(paid_calls | tr '\n' ' ')" = "solve build " -a -n "$(calls | grep -x show)"
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" show_rc=143 -- --live --out "$t/runs/show-env"
check "an inherited show_rc does not end a run whose show passed (Codex r2 M7)" test "$rc" = 0 -a -n "$(calls | grep -x calibrate)"
reset
echo 1 >"$t/ctl/rc-build"
sc -- --replay "$t/fx" --out "$t/runs/fb"
check "a failed build stops the run after its record (no show, no serve; report written)" bash -c '
  [[ $1 == 1 ]] && [[ "$(tr "\n" " " <<<"$2")" == "solve build " ]] && [[ -f "$3/steps/02-build/status" ]] &&
  [[ "$(cat "$3/steps/02-build/status")" == 1 ]] && [[ -f "$3/report.html" ]] &&
  grep -q "\"02-build\"" "$3/run.json"' _ "$rc" "$(calls)" "$t/runs/fb"
check "lock: RUN_DIR/lock is gone after a failed step" test ! -e "$t/runs/fb/lock" -a ! -L "$t/runs/fb/lock"
reset
echo "answer 436" >"$t/ctl/solve.out"
sc -- --replay "$t/fx" --out "$t/runs/fg"
check "S's answer differing from golden.txt stops before the build" test "$rc" = 1 -a "$(calls | tr '\n' ' ')" = "solve "
reset
rm "$t/fx/calibration.json"
sc -- --replay "$t/fx" --out "$t/runs/fc"
check "a failed calibration ends the run before any serve" test "$rc" = 1 -a -z "$(calls | grep serve || true)"
reset # Codex M2: the check's message is never used as a path
printf '{"planted":1}' >"$t/fx/calibration.json: not a regular file of at most 64 KiB"
sc -- --replay "$t/fx" --out "$t/runs/fm"
check "a failed replay calibration check is a failed step (exit 1, nothing copied, no serve)" bash -c '
  [[ $1 == 1 ]] && [[ ! -e "$2/calibration.json" ]] && ! grep -q serve <<<"$3" &&
  [[ "$(cat "$2/steps/04-calibrate/status")" == 1 ]] && grep -q "not a regular file" "$2/steps/04-calibrate/stderr" &&
  grep -q "\"04-calibrate\"" "$2/run.json" && [[ -f "$2/report.html" ]]' _ "$rc" "$t/runs/fm" "$(calls)"
rm "$t/fx/calibration.json: not a regular file of at most 64 KiB"
echo '{"format":"test"}' >"$t/fx/calibration.json"

# --- --serves-only ------------------------------------------------------------------------------
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/r2"
check "--serves-only: calibration and serves only, appended; old ones moved to superseded/1" python3 -I - "$t/runs/r2" "$rc" "$(calls | tr '\n' ' ')" <<'EOF'
import json, os, sys
r, rc, calls = sys.argv[1:]
assert rc == "0" and calls == "serve " * 7, (rc, calls)
j = json.load(open(f"{r}/run.json"))
assert j["steps"] == ["01-solve", "02-build", "03-show", "04-calibrate"] + [f"{i + 5:02d}-serve-{i + 1:02d}" for i in range(7)], j
assert len(os.listdir(f"{r}/superseded/1")) == 9 and os.path.isfile(f"{r}/superseded/1/calibration.json")
EOF
sc -- --replay "$t/fx" --serves-only "$t/runs/fg"
check "--serves-only refuses a run with no saved store" test "$rc" = 2
set_cap SERVE_RECORD fixtures # r2 and lf ran with the committed caps.env: the snapshot matches
reset
sc "${live_env[@]}" -- --live --serves-only "$t/runs/r2"
check "--serves-only refuses a replay run in live mode (exit 2, nothing paid, the mode diagnostic; lock released)" bash -c '
  [[ $1 == 2 && -z $2 ]] && grep -q "is a replay run; resume it in that mode" "$3" && [[ ! -e "$4/lock" ]]' \
  _ "$rc" "$(paid_calls)" "$t/out" "$t/runs/r2"
# security M1: live --serves-only takes caps and variants from demo/showcase, never the snapshot
for f in caps.env variants.tsv dev.tsv variants/03-reworded.txt query.txt golden.txt; do # fix r2 row 2: query, golden
  rm -rf "$t/runs/lfx"; cp -R "$t/runs/lf" "$t/runs/lfx"
  if [[ $f == caps.env ]]; then
    sed -i.bak 's/^SERVE_CAP_USD=.*/SERVE_CAP_USD=500/' "$t/runs/lfx/inputs/caps.env" && rm "$t/runs/lfx/inputs/caps.env.bak"
  else
    printf 'x' >>"$t/runs/lfx/inputs/$f"
  fi
  reset; touch "$t/ctl/record-fixtures"
  sc "${live_env[@]}" -- --live --serves-only "$t/runs/lfx"
  check "live --serves-only refuses a snapshot whose $f differs from demo/showcase (exit 2, nothing run)" \
    test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/lfx/superseded"
done
rm -rf "$t/runs/lfx"; cp -R "$t/runs/lf" "$t/runs/lfx"; rm "$t/runs/lfx/inputs/dev.tsv"
ln -s "$repo/demo/showcase/dev.tsv" "$t/runs/lfx/inputs/dev.tsv"
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --serves-only "$t/runs/lfx"
check "live --serves-only refuses a symlinked snapshot file (exit 2, nothing run)" test "$rc" = 2 -a ! -e "$t/log"
rm -rf "$t/runs/lfx"; cp -R "$t/runs/r2" "$t/runs/rx"
sed -i.bak 's/^SERVE_COUNT=.*/SERVE_COUNT=6/' "$t/runs/rx/inputs/caps.env" && rm "$t/runs/rx/inputs/caps.env.bak"
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/rx"
check "replay --serves-only still reads the run's snapshot (its edited SERVE_COUNT is checked)" test "$rc" = 2 -a ! -e "$t/log"
rm -rf "$t/runs/rx"
reset
touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --out "$t/runs/lf2" # at the current HEAD: a live resume needs it (D75 b, B4)
reset
touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --serves-only "$t/runs/lf2"
check "live --serves-only: old recordings move aside, calibration records into a fresh namespace" bash -c '
  [[ $1 == 0 ]] && [[ -d "$2/superseded/1/fixtures/calibrate" ]] && [[ -d "$2/superseded/1/fixtures/serve-01" ]] &&
  [[ -d "$2/fixtures/calibrate/embeddings" ]] &&
  [[ "$(python3 -I -c "import json,sys; print(json.load(open(sys.argv[1]))[\"mode\"])" "$2/run.json")" == live ]]' _ "$rc" "$t/runs/lf2"
check "preflight commands never see the key (runtime saw it unset)" bash -c '[[ -s "$1" ]] && ! grep -q "key set" "$1"' _ "$t/rtkey"
set_cap SERVE_RECORD off

# --- the snapshot and the variant list ---------------------------------------------------------
reset
printf 'ANTHROPIC_API_KEY=%s\n' "$keysent" >"$repo/demo/showcase/.env"
printf 'stray' >"$repo/demo/showcase/variants/99-stray.txt"
head -c "$(($(wc -c <"$repo/demo/showcase/variants.tsv") - 1))" "$repo/demo/showcase/variants.tsv" >"$t/v.nonl"
cp "$t/v.nonl" "$repo/demo/showcase/variants.tsv"
sc -- --replay "$t/fx" --out "$t/runs/snap"
check "the snapshot holds the named inputs only; a last row without newline still serves" bash -c '
  [[ $1 == 0 ]] && [[ ! -e "$2/inputs/.env" && ! -e "$2/inputs/variants/99-stray.txt" ]] &&
  [[ "$(ls "$2/inputs" | tr "\n" " ")" == "caps.env dev.tsv golden.txt query.txt transcript.txt variants variants.tsv " ]] &&
  [[ $(grep -c "^serve" <<<"$3") == 7 ]]' _ "$rc" "$t/runs/snap" "$(calls)"
rm -f "$repo/demo/showcase/.env" "$repo/demo/showcase/variants/99-stray.txt"
git -C "$repo" checkout -q -- demo

# --- python3 missing ----------------------------------------------------------------------------
reset; mkdir -p "$t/nopy"
for tool in bash dirname env; do ln -s "$(command -v "$tool")" "$t/nopy/$tool"; done
rc=0
env -i PATH="$t/nopy" HOME="$t/home" "$repo/scripts/showcase" --arc "$t/bin/arc" >"$t/out" 2>&1 || rc=$?
check "no python3: exit 2 before any step" bash -c '[[ $1 == 2 ]] && grep -q python3 "$2" && [[ ! -e "$3/log" ]]' _ "$rc" "$t/out" "$t"

# --- the report: escaping, cuts, paths (B4) ----------------------------------------------------
reset
python3 -I - "$t/ctl" "$repo" "$t/home" <<'EOF'
import sys
ctl, repo, home = sys.argv[1:]
hostile = (b"functions: 1\nfunction 1:\n  source: 3 lines\n    1 | fn run() {\n    2 |   narrate(\"<script>alert(1)</script>\");\n"
           b"    3 | }\n  narration sites: 1\n    line 2 |   narrate(...)\n"
           b"x\"><img src=x onerror=alert(1)> &amp; nul:\x00: bad:\xff\xfe: " + repo.encode() + b"/a " + home.encode() + b"/b\n")
open(f"{ctl}/show.out", "wb").write(hostile)
open(f"{ctl}/serve-02.out", "wb").write(b"a" * (5 << 20))
open(f"{ctl}/serve-03.err", "wb").write(b"&" * (2 << 20))
EOF
run="$t/runs/rep"
printf '%s\n' "$run/steps" >"$t/ctl/build.err"
sc -- --replay "$t/fx" --out "$run"
check "hostile run exits 0 (mismatches are findings)" test "$rc" = 0
check "report: only the fixed tags and attributes, escaped, cut, paths rewritten, CSP" python3 -I - "$run/report.html" "$run" "$repo" "$t/home" <<'EOF'
import html.parser, re, sys
page_path, run, repo, home = sys.argv[1:]
raw = open(page_path, "rb").read()
page = raw.decode("utf-8")  # strict: the page is valid UTF-8
allowed = {"html": {"lang"}, "head": set(), "meta": {"charset", "http-equiv", "content"}, "title": set(),
           "style": set(), "body": set(), "h1": set(), "h2": set(), "h3": set(), "h4": set(), "section": set(),
           "pre": {"class"}, "p": {"class"}, "div": {"class"}, "mark": set()}
classes = {"stream", "code", "cut", "banner", "ok"}
seen = set()
class P(html.parser.HTMLParser):
    def handle_starttag(self, tag, attrs):
        assert tag in allowed, tag
        for k, v in attrs:
            assert k in allowed[tag], (tag, k)
            if k == "class":
                assert v in classes, v
            seen.add((tag, k, v if k != "content" else "csp"))
        seen.add((tag, None, None))
    handle_startendtag = handle_starttag
P().feed(page)
assert ("meta", "http-equiv", "Content-Security-Policy") in seen
assert "content=\"default-src 'none'; style-src 'unsafe-inline'\"" in page
for t in ("mark", "section", "pre", "div"):
    assert (t, None, None) in seen, t
assert "\x00" not in page and "�" in page
assert "&lt;script&gt;alert(1)&lt;/script&gt;" in page and "&quot;&gt;&lt;img src=x onerror=alert(1)&gt;" in page
assert "&amp;amp;" in page
assert run not in page and repo not in page and home not in page, "local path on the page"
assert "&lt;repo&gt;/a" in page and "~/b" in page
assert "<mark>    2 |   narrate(" in page
assert "cut: 4194304 more bytes" in page, "5 MiB stream"
assert "cut: 1887437 more bytes" in page, "all-& stream"
for block in re.findall(r'<div class="stream">(.*?)</div>', page, re.S):
    body = re.sub(r'<p class="cut">[^<]*</p>|</?pre( class="code")?>|</?mark>', "", block)
    assert len(body.encode()) <= 1 << 20, len(body.encode())
assert len(raw) < 6 << 20
EOF
check "nothing from a stream reaches the page unescaped (no <script or <img anywhere)" bash -c \
  '! grep -q "<script\|<img" "$1"' _ "$run/report.html"
cp "$run/report.html" "$t/report.before"
printf 'edited' >"$repo/demo/showcase/query.txt"
printf 'edited' >"$repo/demo/showcase/variants/03-reworded.txt"
rc=0; env -i PATH="$PATH" HOME="$t/home" "$repo/scripts/showcase" report "$run" "$t/report.after" >"$t/out" 2>&1 || rc=$?
check "editing demo/showcase after a run does not change its report" bash -c '[[ $1 == 0 ]] && cmp -s "$2" "$3"' _ "$rc" "$t/report.before" "$t/report.after"
git -C "$repo" checkout -q -- demo

# --- the report's read rules (B4r): refused before any output ----------------------------------
report_refused() { # what; the run dir is $1 after the mutation
  local what="$1" r="$2"
  rm -f "$t/r.html"
  rc=0; env -i PATH="$PATH" HOME="$t/home" "$repo/scripts/showcase" report "$r" "$t/r.html" >"$t/out" 2>&1 || rc=$?
  check "report refuses $what (exit 1, no output written)" test "$rc" = 1 -a ! -e "$t/r.html"
}
fresh() { rm -rf "$t/runs/rr"; cp -R "$t/runs/r2" "$t/runs/rr"; chmod 700 "$t/runs/rr"; }
echo "secret-file-content" >"$t/elsewhere"
fresh; rm "$t/runs/rr/steps/03-show/stdout"; ln -s "$t/elsewhere" "$t/runs/rr/steps/03-show/stdout"
report_refused "a symlinked stream" "$t/runs/rr"
fresh; python3 -I -c 'import json,sys; p=sys.argv[1]; j=json.load(open(p)); j["steps"] = []; json.dump(j, open(p,"w"))' "$t/runs/rr/run.json"
report_refused "an empty step list with step directories" "$t/runs/rr"
fresh; rm "$t/runs/rr/steps/03-show/stdout"; ln "$t/elsewhere" "$t/runs/rr/steps/03-show/stdout"
report_refused "a hard-linked stream" "$t/runs/rr"
fresh; rm "$t/runs/rr/report.html"; ln "$t/elsewhere" "$t/runs/rr/report.html"
rc=0; env -i PATH="$PATH" HOME="$t/home" "$repo/scripts/showcase" report "$t/runs/rr" >"$t/out" 2>&1 || rc=$?
check "a hard-linked report.html is replaced, not written through" bash -c '
  [[ $1 == 0 ]] && [[ "$(cat "$2")" == secret-file-content ]] && grep -q "<html" "$3/report.html"' _ "$rc" "$t/elsewhere" "$t/runs/rr"
fresh; mkdir "$t/runs/rr/steps/12-serve-08"
report_refused "an unlisted step directory" "$t/runs/rr"
fresh; python3 -I -c 'import json,sys; p=sys.argv[1]; j=json.load(open(p)); j["steps"].append("../../etc"); json.dump(j, open(p,"w"))' "$t/runs/rr/run.json"
report_refused "a step name outside the pattern" "$t/runs/rr"
fresh; mv "$t/runs/rr/steps/03-show" "$t/runs/rr/show-real"; ln -s "$t/runs/rr/show-real" "$t/runs/rr/steps/03-show"
report_refused "a symlinked step directory" "$t/runs/rr"
fresh; rm "$t/runs/rr/inputs/query.txt"; ln -s "$t/elsewhere" "$t/runs/rr/inputs/query.txt"
report_refused "a symlinked input" "$t/runs/rr"
fresh; chmod 770 "$t/runs/rr"
report_refused "a group-writable run directory" "$t/runs/rr"
fresh; python3 -I -c 'import json,sys; p=sys.argv[1]; j=json.load(open(p)); j["steps"] += ["%02d-serve-%02d" % (i, i) for i in range(20, 26)]; json.dump(j, open(p,"w"))' "$t/runs/rr/run.json"
report_refused "more than 16 steps" "$t/runs/rr"
fresh; rm "$t/runs/rr/steps/05-serve-01/stderr"; mkfifo "$t/runs/rr/steps/05-serve-01/stderr"
report_refused "a stream that is not a regular file" "$t/runs/rr"

# --- reviewer-tests additions ------------------------------------------------------------------
# R1: every per-step cap comes from caps.env (distinct values, so a swapped or hard-coded cap fails)
set_cap SERVE_RECORD off; set_cap SOLVE_CAP_USD 0.3; set_cap SERVE_CAP_USD 0.2; set_cap BUILD_CAP_USD 6
reset
sc "${live_env[@]}" -- --live --out "$t/runs/xcaps"
s="$(call_of solve)" b="$(call_of build)" v1="$(call_of serve 1)" v7="$(call_of serve 7)"
check "R1 caps.env values reach each step (solve 0.3, build 6, serves 0.2) and the bound is \$7.70" bash -c '
  [[ $1 == 0 ]] && grep -qx "ARC_BUDGET_USD=0.3" "$2/env" && [[ "$(awk "p{print;exit} \$0==\"--max-cost\"{p=1}" "$2/argv")" == 0.3 ]] &&
  grep -qx "ARC_BUDGET_USD=6" "$3/env" &&
  for d in "$4" "$5"; do grep -qx "ARC_BUDGET_USD=0.2" "$d/env" && [[ "$(awk "p{print;exit} \$0==\"--max-serve-cost\"{p=1}" "$d/argv")" == 0.2 ]] || exit 1; done &&
  grep -q "hard bound \$7.70" "$6"' _ "$rc" "$s" "$b" "$v1" "$v7" "$t/out"
refuse "R1 ARC_SHOWCASE_BUILD_CAP=7 above caps.env BUILD_CAP_USD=6" "${live_env[@]}" ARC_SHOWCASE_BUILD_CAP=7 -- --live --out "$t/runs/xl"
set_cap SERVE_RECORD fixtures
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --out "$t/runs/xcapsf"
check "R1 SERVE_RECORD=fixtures serves get caps.env's SERVE_CAP_USD (0.2)" bash -c '
  [[ $1 == 0 ]] && grep -qx "ARC_BUDGET_USD=0.2" "$2/env" &&
  [[ "$(awk "p{print;exit} \$0==\"--max-serve-cost\"{p=1}" "$2/argv")" == 0.2 ]]' _ "$rc" "$(call_of serve 3)"
# R2: the stop rule with SERVE_RECORD=fixtures
reset; touch "$t/ctl/record-fixtures"; echo 3 >"$t/ctl/rc-serve-02"
sc "${live_env[@]}" -- --live --out "$t/runs/xstopf"
check "R2 live stop rule (SERVE_RECORD=fixtures): a failing serve-02 ends the run" \
  test "$rc" = 1 -a "$(paid_calls | tr '\n' ' ')" = "solve build calibrate serve serve "
set_cap SERVE_RECORD off
set_cap SOLVE_CAP_USD 0.5; set_cap SERVE_CAP_USD 0.5; set_cap BUILD_CAP_USD 8
# R3: a failed live calibration ends the run before any paid serve
reset; echo 1 >"$t/ctl/rc-calibrate"
sc "${live_env[@]}" -- --live --out "$t/runs/xcal"
check "R3 live: a failed calibrate ends the run before any serve" \
  test "$rc" = 1 -a "$(paid_calls | tr '\n' ' ')" = "solve build calibrate "
# R4: fewer rows than SERVE_COUNT refused
cp "$repo/demo/showcase/variants.tsv" "$t/variants.keep"
head -n 7 "$t/variants.keep" >"$repo/demo/showcase/variants.tsv"
refuse "R4 six variants while SERVE_COUNT=7" "${live_env[@]}" -- --live --out "$t/runs/xl"
cp "$t/variants.keep" "$repo/demo/showcase/variants.tsv"
# R5: the summary flags an outcome mismatch whose answer still matches
reset
printf 'outcome fallback reason=value-not-in-question\nanswer 387.5\n' >"$t/ctl/serve-05.out"
sc -- --replay "$t/fx" --out "$t/runs/xsum"
check "R5 summary flags a wrong reason code with the right answer" grep -qx \
  "variant 05 near miss, extra quantity: expected fallback reason=unexplained-number, got fallback reason=value-not-in-question, answer 387.5 mismatch (expected answer 387.5)" "$t/out"
# R6: report escapes the apostrophe too
reset
printf "functions: 1\nit's <b>\n" >"$t/ctl/show.out"
sc -- --replay "$t/fx" --out "$t/runs/xapos"
check "R6 report escapes ' as &#x27;" bash -c '[[ $1 == 0 ]] && grep -qF "it&#x27;s &lt;b&gt;" "$2" && ! grep -qF "it'"'"'s" "$2"' _ "$rc" "$t/runs/xapos/report.html"
# R7: the record's step list rules, on real directories (so a refusal is not just a missing file)
fresh; mv "$t/runs/rr/steps/05-serve-01" "$t/runs/rr/steps/05-a-serve-01"
python3 -I -c 'import json,sys; p=sys.argv[1]; j=json.load(open(p)); j["steps"][4] = "05-a-serve-01"; json.dump(j, open(p,"w"))' "$t/runs/rr/run.json"
report_refused "R7 an existing step directory whose name is outside the pattern" "$t/runs/rr"
fresh
for i in 12 13 14 15 16 17; do cp -R "$t/runs/rr/steps/05-serve-01" "$t/runs/rr/steps/$i-serve-$i"; done
python3 -I -c 'import json,sys; p=sys.argv[1]; j=json.load(open(p)); j["steps"] += ["%02d-serve-%02d" % (i, i) for i in range(12, 18)]; json.dump(j, open(p,"w"))' "$t/runs/rr/run.json"
report_refused "R7 17 existing step directories" "$t/runs/rr"
fresh; python3 -I -c 'import json,sys; p=sys.argv[1]; j=json.load(open(p)); j["steps"].append("05-serve-01"); json.dump(j, open(p,"w"))' "$t/runs/rr/run.json"
report_refused "R7 a step listed twice" "$t/runs/rr"
# R8: a tampered variants.tsv cannot pull a file from outside inputs/ into the page
echo "outside-secret-5521" >"$t/runs/secret.txt"
fresh; python3 -I - "$t/runs/rr/inputs/variants.tsv" <<'PY'
import sys; p = sys.argv[1]; L = open(p).read().split("\n"); f = L[1].split("\t"); f[1] = "../../secret.txt"; L[1] = "\t".join(f); open(p, "w").write("\n".join(L))
PY
report_refused "R8 a variants.tsv row whose file is outside inputs/variants/ (B4r: the row is refused)" "$t/runs/rr"
check "R8 the file outside inputs/ never reaches a page" bash -c '! grep -q outside-secret-5521 "$1"/*.html "$2" 2>/dev/null' _ "$t/runs/rr" "$t/r.html"
# R9: a hit whose answer is a JSON string compares by its value
reset
printf 'outcome hit\nanswer profit = "437.5"\n' >"$t/ctl/serve-01.out"
sc -- --replay "$t/fx" --out "$t/runs/xjs"
check "R9 hit answer as a JSON string is unquoted before the compare" grep -qx "variant 01 same: expected hit, got hit, answer 437.5" "$t/out"

# --- Codex M3: an interrupted step does not force a second build -----------------------------------
reset; touch "$t/ctl/kill-serve-03"
{ sc -- --replay "$t/fx" --out "$t/runs/ki"; } 2>/dev/null # quiet the shell's "Killed" note
check "a run killed during serve-03 leaves 07-serve-03 unlisted" bash -c '
  [[ $1 != 0 ]] && [[ -d "$2/steps/07-serve-03" ]] && ! grep -q "07-serve-03" "$2/run.json" &&
  grep -q "06-serve-02" "$2/run.json"' _ "$rc" "$t/runs/ki"
report_refused "the interrupted run (B4r: an unlisted step directory)" "$t/runs/ki"
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/ki"
check "lock: a killed run leaves RUN_DIR/lock; resume is refused (exit 2, the remedy named, nothing run or moved)" bash -c '
  [[ $1 == 2 && -d "$2/lock" ]] && grep -qF "if no scripts/showcase is running, remove $2/lock" "$3" &&
  [[ ! -e "$4" && ! -e "$2/superseded" ]]' _ "$rc" "$t/runs/ki" "$t/out" "$t/log"
rmdir "$t/runs/ki/lock" 2>/dev/null || true # the documented remedy
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/ki"
check "--serves-only resumes it: no build, every serve again, the unlisted dir in superseded/1, report written" python3 -I - "$t/runs/ki" "$rc" "$(calls | tr '\n' ' ')" <<'EOF'
import json, os, sys
r, rc, calls = sys.argv[1:]
assert rc == "0" and calls == "serve " * 7, (rc, calls)
j = json.load(open(f"{r}/run.json"))
assert j["steps"] == ["01-solve", "02-build", "03-show", "04-calibrate"] + [f"{i + 5:02d}-serve-{i + 1:02d}" for i in range(7)], j
assert sorted(os.listdir(f"{r}/superseded/1")) == ["04-calibrate", "05-serve-01", "06-serve-02", "07-serve-03", "calibration.json"]
assert os.path.isfile(f"{r}/report.html")
EOF
reset; touch "$t/ctl/kill-build"
{ sc -- --replay "$t/fx" --out "$t/runs/kb"; } 2>/dev/null
mkdir -p "$t/runs/kb/store" # as if the build had saved before it was killed
rmdir "$t/runs/kb/lock" 2>/dev/null || true
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/kb"
check "--serves-only refuses a run whose build was interrupted (exit 2, nothing run)" test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/kb/superseded"
# Codex r2 #3: an interrupted show is re-run (free), so the page keeps the cache
reset; touch "$t/ctl/kill-show"
{ sc -- --replay "$t/fx" --out "$t/runs/ks"; } 2>/dev/null
rmdir "$t/runs/ks/lock" 2>/dev/null || true
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/ks"
check "--serves-only after an interrupted show: show again (no build), then calibrate and the serves; the page has the cache" bash -c '
  [[ $1 == 0 ]] && [[ "$2" == "show $(printf "serve %.0s" 1 2 3 4 5 6 7)" ]] && [[ -f "$3/steps/03-show/status" ]] &&
  grep -q "\"04-calibrate\"" "$3/run.json" && grep -q "functions: 1" "$3/report.html"' _ "$rc" "$(calls | tr '\n' ' ')" "$t/runs/ks"
# fix r3 row 5 (reviewer-tests M1): a show ended by a signal on resume ends the run before the paid steps
reset; touch "$t/ctl/kill-show"
{ sc -- --replay "$t/fx" --out "$t/runs/ks2"; } 2>/dev/null
rmdir "$t/runs/ks2/lock" 2>/dev/null || true
reset; echo 143 >"$t/ctl/rc-show"
sc -- --replay "$t/fx" --serves-only "$t/runs/ks2"
check "--serves-only: a show ended by a signal (143) on resume ends the run (exit 1, no calibrate or serve; fix r3 row 5)" \
  test "$rc" = 1 -a "$(calls | tr '\n' ' ')" = "show "
# Codex r2 #1: an unlisted name is never printed (newline, terminal control)
rm -rf "$t/runs/kn"; cp -R "$t/runs/r2" "$t/runs/kn"; mkdir "$t/runs/kn/steps/09-x"$'\n\e[31m'"FORGED"
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/kn"
check "--serves-only refuses a hostile unlisted name without printing it (exit 2, no control byte)" bash -c '
  [[ $1 == 2 ]] && ! grep -q FORGED "$2" && ! LC_ALL=C grep -qF "$4" "$2" && [[ ! -e "$3/superseded/2" ]]' _ "$rc" "$t/out" "$t/runs/kn" "$(printf '\033')"
# Codex r2 #2 / round-2 triage rows 1-2: RUN_DIR/lock (an atomic mkdir) owns the run
# A new run whose serve is still running: a resume is refused, nothing moved or started.
reset; touch "$t/ctl/hold-serve-03"; hold_open
env -i PATH="$PATH" HOME="$t/home" TMPDIR="$t/tmp" "$repo/scripts/showcase" --arc "$t/bin/arc" \
  --replay "$t/fx" --out "$t/runs/kh" >"$t/kh.out" 2>&1 &
kh=$! # this test's own child
hold_wait
n0="$(cat "$t/log/n")"
sc -- --replay "$t/fx" --serves-only "$t/runs/kh"
rc2="$rc" n1="$(cat "$t/log/n")" moved="$([[ -e "$t/runs/kh/superseded" ]] && echo yes || echo no)"
hold_release
rc=0; wait "$kh" || rc=$?
hold_close
check "lock: --serves-only refuses a run whose serve is still running (exit 2, nothing moved or started); the first run completes" bash -c '
  [[ $1 == 2 && $2 == "$3" && $4 == no && $5 == 0 ]] && grep -q "remove $7/lock" "$6" &&
  grep -q "\"11-serve-07\"" "$7/run.json" && [[ ! -e "$7/lock" ]]' _ "$rc2" "$n0" "$n1" "$moved" "$rc" "$t/out" "$t/runs/kh"
# Two resumes of one run at once: exactly one runs (one set of serves), the other exits 2.
rm -rf "$t/runs/kc"; cp -R "$t/runs/r2" "$t/runs/kc"
reset; touch "$t/ctl/hold-serve-03"; hold_open
env -i PATH="$PATH" HOME="$t/home" TMPDIR="$t/tmp" "$repo/scripts/showcase" --arc "$t/bin/arc" \
  --replay "$t/fx" --serves-only "$t/runs/kc" >"$t/kc.out" 2>&1 &
kc=$!
hold_wait
sc -- --replay "$t/fx" --serves-only "$t/runs/kc"
rc2="$rc"
hold_release
rc=0; wait "$kc" || rc=$?
hold_close
check "lock: two concurrent resumes, exactly one runs (the other exit 2; one set of serves, one superseded/)" bash -c '
  [[ $1 == 2 && $2 == 0 && $3 == "$(printf "serve %.0s" 1 2 3 4 5 6 7)" ]] && grep -q "remove $5/lock" "$4" &&
  [[ -d "$5/superseded/2" && ! -e "$5/superseded/3" && ! -e "$5/lock" ]]' _ "$rc2" "$rc" "$(calls | tr '\n' ' ')" "$t/out" "$t/runs/kc"
# A symlink planted at the lock name is refused; neither it nor its target is touched.
rm -rf "$t/runs/kl"; cp -R "$t/runs/r2" "$t/runs/kl"; mkdir "$t/victim"; echo keep-me >"$t/victim/file"
ln -s "$t/victim" "$t/runs/kl/lock"
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/kl"
check "lock: a symlink at RUN_DIR/lock is refused (exit 2, nothing run or moved); the link and its target stay" bash -c '
  [[ $1 == 2 && ! -e "$2" && ! -e "$3/superseded/2" && -L "$3/lock" ]] &&
  [[ "$(ls -A "$4")" == file && "$(cat "$4/file")" == keep-me ]]' _ "$rc" "$t/log" "$t/runs/kl" "$t/victim"
# The lock is taken only after the owner and mode check: a group-writable run with a stale lock
# is refused by that check (exit 1), not by the lock (exit 2).
rm -rf "$t/runs/kg"; cp -R "$t/runs/r2" "$t/runs/kg"; mkdir "$t/runs/kg/lock"; chmod g+w "$t/runs/kg"
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/kg"
check "lock: taken after the run directory's owner/mode check (group-writable: exit 1, not the lock's 2)" bash -c '
  [[ $1 == 1 && ! -e "$2" ]] && grep -q "not yours or is group or world writable" "$3" && [[ -d "$4/lock" ]]' \
  _ "$rc" "$t/log" "$t/out" "$t/runs/kg"
chmod g-w "$t/runs/kg"

# --- reviewer-tests round 2 additions ---------------------------------------------------------
# R10: an unlisted steps/ entry with a step name but not a directory is refused (Record.interrupted S_ISDIR)
rm -rf "$t/runs/kf"; cp -R "$t/runs/r2" "$t/runs/kf"; : >"$t/runs/kf/steps/12-serve-07"
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/kf"
check "R10 --serves-only refuses an unlisted regular file named like a serve step (exit 2, nothing moved)" \
  test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/kf/superseded/2"
# R11: a step-like name with a trailing newline is refused before anything moves (STEP_RE \Z)
rm -rf "$t/runs/kz"; cp -R "$t/runs/r2" "$t/runs/kz"; mkdir "$t/runs/kz/steps/12-serve-07"$'\n'
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/kz"
check "R11 --serves-only refuses an unlisted '12-serve-07<LF>' directory (exit 2, nothing moved)" \
  test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/kz/superseded/2"

# --- M5/12 B2, B3: --demo-dir, --check, demo_dir, S's answer as the golden, per-step run ids ------
commit_all() { git -C "$repo" add -A && git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm "$1"; }
set_alt_cap() {
  sed -i.bak "s/^$1=.*/$1=$2/" "$repo/demo/alt/caps.env" && rm "$repo/demo/alt/caps.env.bak"
  git -C "$repo" diff --quiet -- demo/alt/caps.env || commit_all "alt caps"
}
# demo/alt: another seed, no golden.txt, every answer `-`, a different query and variant 03
rm -rf "$repo/demo/alt"; cp -R "$repo/demo/showcase" "$repo/demo/alt"; rm "$repo/demo/alt/golden.txt"
printf 'Alt seed: 7 crates of 11 pears. How many?' >"$repo/demo/alt/query.txt"
cp "$repo/demo/alt/query.txt" "$repo/demo/alt/variants/01-same.txt"
printf 'Alt reworded: 7 crates, 11 pears each.' >"$repo/demo/alt/variants/03-reworded.txt"
awk -F'\t' 'BEGIN { OFS = "\t" } NR > 1 { $6 = "-" } { print }' "$repo/demo/showcase/variants.tsv" >"$repo/demo/alt/variants.tsv"
commit_all alt
set_cap SERVE_RECORD fixtures; set_alt_cap SERVE_RECORD fixtures
reset
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt1"
run="$t/runs/alt1"
check "B2a --demo-dir: the snapshot is DIR's files (query, variants), not demo/showcase's" bash -c '
  [[ $1 == 0 ]] && cmp -s "$2/inputs/query.txt" "$3/demo/alt/query.txt" &&
  cmp -s "$2/inputs/variants/03-reworded.txt" "$3/demo/alt/variants/03-reworded.txt" &&
  cmp -s "$2/inputs/variants.tsv" "$3/demo/alt/variants.tsv" && ! cmp -s "$2/inputs/query.txt" "$3/demo/showcase/query.txt"' \
  _ "$rc" "$run" "$repo"
check "B2d run.json records demo_dir (relative to the repository)" python3 -I -c '
import json, sys; j = json.load(open(sys.argv[1])); assert j["demo_dir"] == "demo/alt", j' "$run/run.json"
check "B3a no golden.txt: S's answer is written to inputs/golden.txt and the build gets it as --golden" bash -c '
  [[ "$(cat "$1/inputs/golden.txt")" == 437.5 ]] && [[ "$(awk "p{print;exit} \$0==\"--golden\"{p=1}" "$2/argv")" == "$1/inputs/golden.txt" ]]' \
  _ "$run" "$(call_of build)"
check "B3b answer - is compared on outcome and path only: no mismatch, the line says the sweep checks it" bash -c '
  ! grep -q mismatch "$1" && [[ $(grep -c "^variant .*(answer checked by the sweep)$" "$1") == 7 ]] &&
  grep -qx "variant 02 new numbers: expected hit, got hit, answer 680.0 (answer checked by the sweep)" "$1"' _ "$t/out"
printf '%s\n' "$eq_trace" >"$t/ctl/serve-01.err"
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt1p"
check "B3b answer -: a path mismatch is still flagged" grep -qx \
  "variant 01 same: expected hit, got hit, answer 437.5 (answer checked by the sweep) mismatch (expected path fast, got path equivalence)" "$t/out"
reset; echo "answer none" >"$t/ctl/solve.out"
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt2"
check "B3a no golden.txt and S answers none: the run stops before the build (exit 1)" bash -c '
  [[ $1 == 1 ]] && [[ "$(tr "\n" " " <<<"$2")" == "solve " ]] && [[ ! -e "$3/inputs/golden.txt" ]] && [[ -f "$3/report.html" ]]' \
  _ "$rc" "$(calls)" "$t/runs/alt2"
reset; printf 'answer $\\\\boxed{36}$\n' >"$t/ctl/solve.out" # arc solve escaped S's `\`: the line holds `\\`
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt2e"
check "B3a no golden.txt and an escaped answer (a backslash): the run stops before the build (fix r2 row 7)" bash -c '
  [[ $1 == 1 ]] && [[ "$(tr "\n" " " <<<"$2")" == "solve " ]] && [[ ! -e "$3/inputs/golden.txt" ]] && grep -q "holds a backslash" "$4"' \
  _ "$rc" "$(calls)" "$t/runs/alt2e" "$t/out"
golden_refused() { python3 -I -c 'import json, sys; sys.exit(json.load(open(sys.argv[1])).get("golden_refused") != sys.argv[2])' "$1/run.json" "$2"; }
check "B3a an escaped answer: run.json records golden_refused backslash (fix r3 row 2)" golden_refused "$t/runs/alt2e" backslash
reset; printf 'answer %s\xe2\x80\xa6[cut]\n' "$(head -c 1020 /dev/zero | tr '\0' 7)" >"$t/ctl/solve.out" # arc solve cut it at 1024 bytes
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt2cut"
check "B3a no golden.txt and a cut answer (arc's cut marker): the run stops before the build, no altered golden (fix r3 row 2)" bash -c '
  [[ $1 == 1 ]] && [[ "$(tr "\n" " " <<<"$2")" == "solve " ]] && [[ ! -e "$3/inputs/golden.txt" ]] && grep -q "cut marker" "$4"' \
  _ "$rc" "$(calls)" "$t/runs/alt2cut" "$t/out"
check "B3a a cut answer: run.json records golden_refused cut (fix r3 row 2)" golden_refused "$t/runs/alt2cut" cut
reset; echo "answer none" >"$t/ctl/solve.out"
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt2n"
check "B3a S answers none: no golden_refused in run.json (a stop, not a result)" python3 -I -c '
import json, sys; sys.exit("golden_refused" in json.load(open(sys.argv[1])))' "$t/runs/alt2n/run.json"
reset; printf 'S thinks\n' >"$t/ctl/solve.out"
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt2b"
check "B3a no golden.txt and no answer line: the run stops before the build (exit 1)" test "$rc" = 1 -a "$(calls | tr '\n' ' ')" = "solve "
set_alt_cap SOLVE_STEP transcript
reset
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt3" --transcript "$t/transcript.txt"
check "B3a no golden.txt and SOLVE_STEP=transcript is refused (exit 2, nothing run or created)" \
  test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/alt3"
set_alt_cap SOLVE_STEP solve
sc -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/alt3b" --transcript "$t/transcript.txt"
check "B3a no golden.txt and --transcript (no solve step) is refused (exit 2, nothing run)" test "$rc" = 2 -a ! -e "$t/log"
reset
sc -- --replay "$t/fx" --demo-dir "$t/nodir" --out "$t/runs/alt4"
check "B2a a --demo-dir that is not a directory is exit 2" test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/alt4"
rm -rf "$t/outside"; cp -R "$repo/demo/alt" "$t/outside"
sc -- --replay "$t/fx" --demo-dir "$t/outside" --out "$t/runs/alt5"
check "B2b replay accepts a DIR outside the repository (recorded by its absolute path)" bash -c '
  [[ $1 == 0 ]] && python3 -I -c "import json, sys; assert json.load(open(sys.argv[1]))[\"demo_dir\"] == sys.argv[2]" "$2/run.json" "$3"' \
  _ "$rc" "$t/runs/alt5" "$t/outside"
# B2c --check: the input checks only, nothing created, the stub never called
reset
before="$(find "$t" -path "$t/log" -prune -o -print | sort)"
sc -- --check --demo-dir demo/alt
check "B2c --check on a good DIR: exit 0, nothing run or created" bash -c '[[ $1 == 0 && ! -e "$2/log" ]] &&
  [[ "$(find "$2" -path "$2/log" -prune -o -print | grep -vx "$2/out" | sort)" == "$(grep -vx "$2/out" <<<"$3")" ]]' _ "$rc" "$t" "$before"
sc -- --check
check "B2c --check on the default demo/showcase: exit 0" test "$rc" = 0 -a ! -e "$t/log"
sc -- --check --live --demo-dir demo/alt
check "B2c --check --live on a committed DIR, no live environment: exit 0 (no key needed)" test "$rc" = 0 -a ! -e "$t/log"
printf '08\tvariants/07-unrelated.txt\textra\thit\t-\t-\tx\n' >>"$repo/demo/alt/variants.tsv"
sc -- --check --demo-dir demo/alt
check "B2c --check refuses a bad variants.tsv (exit 2)" test "$rc" = 2 -a ! -e "$t/log"
git -C "$repo" checkout -q -- demo
sc -- --check --demo-dir demo/alt --out "$t/runs/x"
check "B2c --check takes no --out" test "$rc" = 2 -a ! -e "$t/runs/x"
# B2b live refusals for DIR: untracked, modified, staged, outside the repository
live_refused() { # what; files must be in their bad state; args after --
  local what="$1"; shift
  reset; touch "$t/ctl/record-fixtures"
  sc "${live_env[@]}" -- --live "$@" --out "$t/runs/lr"
  check "B2b live refuses $what (exit 2, nothing run, nothing created)" test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/lr"
  sc -- --check --live "$@"
  check "B2c --check --live refuses $what too (exit 2)" test "$rc" = 2 -a ! -e "$t/log"
}
printf 'x' >"$repo/demo/alt/variants/99-untracked.txt"
live_refused "an untracked file under DIR" --demo-dir demo/alt
rm "$repo/demo/alt/variants/99-untracked.txt"
printf ' ' >>"$repo/demo/alt/query.txt"
live_refused "a modified input (query.txt)" --demo-dir demo/alt
git -C "$repo" add demo/alt/query.txt
live_refused "a staged input (query.txt)" --demo-dir demo/alt
git -C "$repo" reset -q -- demo; git -C "$repo" checkout -q -- demo
printf ' ' >>"$repo/demo/showcase/dev.tsv"
live_refused "a modified input of the default demo/showcase (dev.tsv)"
git -C "$repo" checkout -q -- demo
live_refused "a DIR outside the repository" --demo-dir "$t/outside"
mkdir -p "$repo/demo/ignored"; cp -R "$repo/demo/alt/." "$repo/demo/ignored/"; echo "demo/ignored/" >"$repo/.git/info/exclude"
live_refused "a DIR whose files are not tracked (ignored by git)" --demo-dir demo/ignored
rm -rf "$repo/demo/ignored"; : >"$repo/.git/info/exclude"
mv "$repo/demo/alt/query.txt" "$t/query.keep"; mkfifo "$repo/demo/alt/query.txt"
reset; sc -- --check --live --demo-dir demo/alt & fpid=$!
i=0; while kill -0 "$fpid" 2>/dev/null && ((i < 100)); do sleep 0.1; i=$((i + 1)); done
if kill -0 "$fpid" 2>/dev/null; then kill "$fpid"; : >"$repo/demo/alt/query.txt"; fail "B2b --check --live hangs on a FIFO query.txt (Codex r2 M5)"
else wait "$fpid" || true; check "B2b --check --live refuses a FIFO query.txt promptly (Codex r2 M5)" grep -q 'not a regular file' "$t/out"; fi
rm "$repo/demo/alt/query.txt"; mv "$t/query.keep" "$repo/demo/alt/query.txt"
for flag in skip-worktree assume-unchanged; do # fix r2 row 1: git status cannot see these changes
  git -C "$repo" update-index "--$flag" demo/alt/caps.env
  sed -i.bak 's/^BUILD_CAP_USD=.*/BUILD_CAP_USD=10/' "$repo/demo/alt/caps.env" && rm "$repo/demo/alt/caps.env.bak"
  [[ -z "$(git -C "$repo" status --porcelain -- demo/alt)" ]] || fail "the $flag setup is not hidden from git status"
  live_refused "a $flag caps.env whose bytes differ from HEAD" --demo-dir demo/alt
  git -C "$repo" update-index "--no-$flag" demo/alt/caps.env; git -C "$repo" checkout -q -- demo
done
# B2b absolute ceilings, live (one over is refused; exactly at the ceiling passes --check --live)
for c in BUILD_CAP_USD=10.000001:8 SOLVE_CAP_USD=0.500001:0.5 SERVE_CAP_USD=0.500001:0.5; do
  kv="${c%%:*}"
  set_alt_cap "${kv%%=*}" "${kv#*=}"
  live_refused "the ceiling: $kv" --demo-dir demo/alt
  set_alt_cap "${kv%%=*}" "${c#*:}"
done
for c in BUILD_CAP_USD=10 SOLVE_CAP_USD=0.5 SERVE_CAP_USD=0.5; do
  set_alt_cap "${c%%=*}" "${c#*=}"
  reset; sc -- --check --live --demo-dir demo/alt
  check "B2b exactly at the ceiling $c passes --check --live" test "$rc" = 0
done
set_alt_cap BUILD_CAP_USD 8
# fix r3 row 1 (security MJ1): live judges the run's own snapshot (after the copy, before any paid
# step), not only DIR read earlier; help.hook changes DIR between the two
snap_refused() { # WHAT GREP: after the hook is set, a live run of demo/alt
  sc "${live_env[@]}" -- --live --demo-dir demo/alt --out "$t/runs/r3snap"
  check "B2b live (fix r3 row 1): $1: refused (exit 2), no paid step" \
    test "$rc" = 2 -a -z "$(paid_calls)" -a -n "$(grep -F -- "$2" "$t/out")" -a ! -e "$t/ctl/help.hook"
  rm -rf "$t/runs/r3snap"
}
alt_commit="git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qam window"
reset; touch "$t/ctl/record-fixtures"; printf '%s\n' "printf ' ' >>'$repo/demo/alt/query.txt'" >"$t/ctl/help.hook"
snap_refused "query.txt changed after DIR's checks, before the snapshot" "inputs/query.txt differs"
git -C "$repo" checkout -q -- demo
reset; touch "$t/ctl/record-fixtures"; printf '%s\n' "perl -pi -e 's/^SERVE_CAP_USD=.*/SERVE_CAP_USD=0.4/' '$repo/demo/alt/caps.env'" >"$t/ctl/help.hook"
snap_refused "caps.env changed (within the ceilings) after DIR's checks" "inputs/caps.env differs"
git -C "$repo" checkout -q -- demo
reset; touch "$t/ctl/record-fixtures"; printf '%s\n' "perl -pi -e 's/^BUILD_CAP_USD=.*/BUILD_CAP_USD=11/' '$repo/demo/alt/caps.env' && $alt_commit" >"$t/ctl/help.hook"
snap_refused "BUILD_CAP_USD raised over its ceiling and committed after DIR's checks" "over the ceilings"
git -C "$repo" reset -q --hard HEAD~1
reset; touch "$t/ctl/record-fixtures"; printf '%s\n' "perl -pi -e 's/^SOLVE_CAP_USD=.*/SOLVE_CAP_USD=0.6/' '$repo/demo/alt/caps.env' && $alt_commit" >"$t/ctl/help.hook"
snap_refused "SOLVE_CAP_USD raised over its ceiling and committed after DIR's checks" "over the ceilings"
git -C "$repo" reset -q --hard HEAD~1
reset; touch "$t/ctl/record-fixtures"; printf '%s\n' "true" >"$t/ctl/help.hook"
sc "${live_env[@]}" -- --live --demo-dir demo/alt --out "$t/runs/snapok"
check "B2b live (fix r3 row 1) control: the hook ran, DIR unchanged: every step runs" \
  test "$rc" = 0 -a -n "$(paid_calls | grep -x build)" -a ! -e "$t/ctl/help.hook"
# B3c per-step ARC_RUN_ID (live): distinct, saved in the step dir, never the inherited one
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" ARC_RUN_ID=inherited-run-1 -- --live --demo-dir demo/alt --out "$t/runs/rid"
check "B3c live: every step has its own ARC_RUN_ID, saved in its step dir, never the inherited one" python3 -I - "$t" "$t/runs/rid" "$rc" <<'EOF'
import os, re, sys
t, run, rc = sys.argv[1:]
assert rc == "0", rc
seen = {}
for d in sorted(os.listdir(f"{t}/log")):
    if not d.isdigit(): continue
    argv = open(f"{t}/log/{d}/argv").read().split("\n")
    if "--help" in argv or argv[0] == "container-context": continue
    env = dict(l.split("=", 1) for l in open(f"{t}/log/{d}/env").read().split("\n") if "=" in l)
    rid = env.get("ARC_RUN_ID")
    assert rid and rid != "inherited-run-1" and not rid.startswith("live-lite-") and re.fullmatch(r"[A-Za-z0-9._-]{1,128}", rid), (argv[0], rid)
    seen[rid] = argv[0]
steps = sorted(os.listdir(f"{run}/steps"))
ids = {open(f"{run}/steps/{s}/run_id").read().strip() for s in steps}
assert len(seen) == len(steps) == len(ids) and set(seen) == ids, (seen, ids)
EOF
first_ids="$(cat "$t/runs/rid"/steps/*/run_id | sort)"
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" ARC_RUN_ID=inherited-run-1 -- --live --serves-only "$t/runs/rid"
check "B3c a live resume gives new ids (unique per run)" bash -c '
  [[ $1 == 0 ]] && [[ -z "$(comm -12 <(printf "%s\n" "$2") <(cat "$3"/steps/*-serve-*/run_id | sort))" ]]' _ "$rc" "$first_ids" "$t/runs/rid"
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" ARC_SHOWCASE_RUN_ID=sw-20261127-01- -- --live --demo-dir demo/alt --out "$t/runs/ridp"
check "B3c ARC_SHOWCASE_RUN_ID is the prefix of every step's id" bash -c '
  [[ $1 == 0 ]] && for f in "$2"/steps/*/run_id; do [[ "$(cat "$f")" == sw-20261127-01-?* ]] || exit 1; done' _ "$rc" "$t/runs/ridp"
for p in "a b" "live-lite-x" "x/y" "$(printf 'p%.0s' {1..65})" ""; do
  reset
  sc "ARC_SHOWCASE_RUN_ID=$p" -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/ridbad"
  check "B3c ARC_SHOWCASE_RUN_ID='${p:0:12}' is refused (exit 2, nothing run)" test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/ridbad"
done
reset
sc ARC_RUN_ID=inherited-run-1 -- --replay "$t/fx" --demo-dir demo/alt --out "$t/runs/ridr"
check "B3c replay: an inherited ARC_RUN_ID never reaches a step" bash -c '
  [[ $1 == 0 ]] && ! grep -q "ARC_RUN_ID=" "$2"/log/*/env' _ "$rc" "$t"
reset; touch "$t/ctl/record-fixtures" "$t/ctl/kill-build"
{ sc "${live_env[@]}" -- --live --demo-dir demo/alt --out "$t/runs/ridk"; } 2>/dev/null
check "B3c the id is saved before the step starts (a killed build's dir has it)" bash -c '
  [[ -s "$1/steps/02-build/run_id" ]] && grep -qx "ARC_RUN_ID=$(cat "$1/steps/02-build/run_id")" "$2/env"' _ "$t/runs/ridk" "$(call_of build)"
# B2d resume: --demo-dir must name the recorded DIR; a record without the field is demo/showcase
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/alt1" --demo-dir demo/showcase
check "B2d --serves-only refuses a --demo-dir other than the run's (exit 2, nothing run or moved)" \
  test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/alt1/superseded"
sc -- --replay "$t/fx" --serves-only "$t/runs/alt1" --demo-dir demo/alt
check "B2d --serves-only with the run's own --demo-dir resumes" test "$rc" = 0
rm -rf "$t/runs/old"; cp -R "$t/runs/r2" "$t/runs/old"
python3 -I -c 'import json,sys; p=sys.argv[1]; j=json.load(open(p)); del j["demo_dir"]; json.dump(j, open(p,"w"))' "$t/runs/old/run.json"
reset
sc -- --replay "$t/fx" --serves-only "$t/runs/old" --demo-dir demo/alt
check "B2d a record without demo_dir (10b1) resumes as demo/showcase: demo/alt refused" test "$rc" = 2 -a ! -e "$t/log"
sc -- --replay "$t/fx" --serves-only "$t/runs/old" --demo-dir demo/showcase
check "B2d a record without demo_dir resumes with --demo-dir demo/showcase" test "$rc" = 0
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --serves-only "$t/runs/ridp"
check "B2d live resume of a demo/alt run compares with demo/alt (exit 0)" test "$rc" = 0
for f in query.txt golden.txt; do # fix r2 row 2: the query, and S's golden against the run's solve
  rm -rf "$t/runs/ridq"; cp -R "$t/runs/ridp" "$t/runs/ridq"; chmod 700 "$t/runs/ridq"
  printf 'x' >>"$t/runs/ridq/inputs/$f"
  reset; touch "$t/ctl/record-fixtures"
  sc "${live_env[@]}" -- --live --serves-only "$t/runs/ridq"
  check "B2d live resume refuses a snapshot $f that is not the committed one or S's answer (exit 2, nothing run)" \
    test "$rc" = 2 -a ! -e "$t/log" -a ! -e "$t/runs/ridq/superseded/2"
done
printf ' ' >>"$repo/demo/alt/variants/03-reworded.txt"; commit_all "alt edited"
reset; touch "$t/ctl/record-fixtures"
sc "${live_env[@]}" -- --live --serves-only "$t/runs/ridp"
check "B2d live resume refuses when the recorded DIR's committed file differs from the snapshot (exit 2)" \
  test "$rc" = 2 -a ! -e "$t/log"
set_cap SERVE_RECORD off

# --- D75 b: a live recording names and verifies its binary (M5/15b B1-B5, B6) -------------------
sha_of() { python3 -I -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$1"; }
headrev() { git -C "$repo" rev-parse HEAD; }
gcommit() { git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -q "$@"; }
stub_sha="$(sha_of "$t/bin/arc")"
ident() { python3 -I -c 'import json, sys; a = json.load(open(sys.argv[1])).get("arc"); print("none" if a is None else a["revision"] + " " + a["sha256"])' "$1/run.json"; }
selfs() { # the paths arc ran as (every call: fix r2 runs the capability check from the run's copy)
  local d; for d in "$t"/log/[0-9]*; do
    [[ -f "$d/self" ]] || continue
    cat "$d/self"
  done | sort -u
}
cargo_ok() { # the one build: release, locked, arc-cli, the repository's target dir, no key
  [[ "$(cat "$t/cargo.log")" == "build --release --locked -p arc-cli --target-dir $repo/target --message-format=json-render-diagnostics"$'\n'"key unset" ]]
}
clean() { [[ -z "$(git -C "$repo" status --porcelain --untracked-files=all)" ]]; }
check "D75 b the test repository is clean before the live identity tests" clean
reset
sc "${live_env[@]}" -- --live --out "$t/runs/b1"
run="$t/runs/b1"
check "B1 a fresh live run builds arc itself and passes" test "$rc" = 0
check "B1 the build ran once with the fixed arguments and without the key" cargo_ok
check "B2 every arc command of the run (preflight and the calibrate --help check included) ran the run's private copy" \
  test "$(selfs)" = "$run/arc"
check "B2 the private copy is a regular owner-only file holding the built bytes" bash -c '
  [[ -f "$1/arc" && ! -L "$1/arc" ]] && cmp -s "$1/arc" "$2" &&
  python3 -I -c "import os, stat, sys; sys.exit(stat.S_IMODE(os.lstat(sys.argv[1]).st_mode) != 0o700)" "$1/arc"' _ "$run" "$t/bin/arc"
check "B3 run.json records the identity (HEAD, the copy's SHA-256), head = that revision, dirty false" bash -c '
  [[ "$(cat)" == "$2 $3" ]] && python3 -I -c "
import json, sys
j = json.load(open(sys.argv[1]))
assert j[\"head\"] == sys.argv[2] and j[\"dirty\"] is False and set(j[\"arc\"]) == {\"revision\", \"sha256\"}, j" "$1/run.json" "$2"' \
  _ "$run" "$(headrev)" "$stub_sha" <<<"$(ident "$run")"
check "B3 the summary and the report read a run.json with the identity" bash -c \
  '[[ -s "$1/report.html" ]] && "$2/scripts/showcase" report "$1" "$3" >/dev/null 2>&1' _ "$run" "$repo" "$t/b1.html"
check "B1 a live run leaves the tree clean (target/ and its own files are ignored or outside)" clean

# B1 refusals: exit 2 before anything is built or run, the reason named
live_refused() { # what, the message, then sc's arguments after the live environment
  local what="$1" msg="$2"; shift 2
  sc "${live_env[@]}" -- "$@"
  check "B1 live refused: $what (exit 2, no build, no arc command, says so)" bash -c \
    '[[ $1 == 2 && ! -e "$2/log" && ! -e "$2/cargo.log" ]] && grep -qF -- "$3" "$4"' _ "$rc" "$t" "$msg" "$t/out"
}
reset; echo note >"$repo/notes.txt"
live_refused "an untracked file outside the demo dir" "modified, staged or untracked" --live --out "$t/runs/bd1"
check "B1 nothing was created for the refused run" test ! -e "$t/runs/bd1"
rm "$repo/notes.txt"
reset; echo '{}' >>"$repo/crates/arc-cli/tests/fixtures/mvp/calibration.json"
live_refused "a modified tracked file" "modified, staged or untracked" --live --out "$t/runs/bd2"
git -C "$repo" checkout -q -- crates/arc-cli/tests/fixtures/mvp/calibration.json
reset; echo staged >"$repo/staged.txt"; git -C "$repo" add staged.txt
live_refused "a staged file" "modified, staged or untracked" --live --out "$t/runs/bd3"
git -C "$repo" rm -q --cached staged.txt; rm "$repo/staged.txt"
reset
live_refused "an explicit --arc" "--arc is replay-only" --live --arc "$t/bin/arc" --out "$t/runs/bd4"
reset
live_refused "a run directory inside the tracked tree" "inside the tracked tree" --live --out "$repo/demo/run-x"
reset
live_refused "a run directory that leaves an ignored path with .." "inside the tracked tree" --live --out "$repo/runs/../demo/run-y"
reset
sc "${live_env[@]}" ARC_SHOWCASE_ARC_REVISION="$(headrev)" -- --live --arc "$t/bin/arc" --out "$t/runs/bd5"
check "B1 live refused: a handed revision without its SHA-256 (exit 2, nothing built or run)" bash -c \
  '[[ $1 == 2 && ! -e "$2/log" && ! -e "$2/cargo.log" ]] && grep -qF "must both be set" "$3"' _ "$rc" "$t" "$t/out"
check "D75 b the refusals left the tree clean" clean
reset
sc "${live_env[@]}" -- --live --out "$repo/runs/inside"
check "B1 a run directory under an ignored path (runs/) is allowed and leaves the tree clean" bash -c \
  '[[ $1 == 0 ]] && [[ -z "$(git -C "$2" status --porcelain --untracked-files=all)" ]] && [[ -f "$2/runs/inside/arc" ]]' _ "$rc" "$repo"

# B1: the build's own failures and races
built_refused() { # what, the message, the run dir
  check "B1 live refused: $1 (exit 2, no arc command, says so, no run dir)" bash -c \
    '[[ $1 == 2 && ! -e "$2/log" && ! -e "$5" ]] && grep -qF -- "$3" "$4"' _ "$rc" "$t" "$2" "$t/out" "$3"
}
reset; touch "$t/ctl/cargo-fail"
sc "${live_env[@]}" -- --live --out "$t/runs/bf1"
built_refused "a failed build" "release build failed" "$t/runs/bf1"
reset; printf '%s\n' "git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m during-build" >"$t/ctl/cargo.hook"
sc "${live_env[@]}" -- --live --out "$t/runs/bf2"
built_refused "a commit during the build (binary of unknown revision)" "binary of unknown revision" "$t/runs/bf2"
reset; printf '%s\n' "echo x >'$repo/during.txt'" >"$t/ctl/cargo.hook"
sc "${live_env[@]}" -- --live --out "$t/runs/bf3"
built_refused "an edit during the build (binary of unknown revision)" "binary of unknown revision" "$t/runs/bf3"
rm -f "$repo/during.txt"
# the tree is checked again right before the first paid step (after the build and the --help checks)
reset; printf '%s\n' "echo x >'$repo/late.txt'" >"$t/ctl/help.hook"
sc "${live_env[@]}" -- --live --out "$t/runs/bf4"
check "B1 a tree made dirty after the build is refused right before the first paid step (exit 2, nothing paid)" bash -c \
  '[[ $1 == 2 && -z $2 ]] && grep -qF "before the first paid step" "$3"' _ "$rc" "$(paid_calls)" "$t/out"
rm -f "$repo/late.txt"

# B2: the copy is checked before every paid step
reset; printf '%s\n' "printf '\\n# swapped\\n' >>'$t/runs/bs1/arc'" >"$t/ctl/hook-solve"
sc "${live_env[@]}" -- --live --out "$t/runs/bs1"
check "B2 a binary swapped after verification stops the run before the next step (exit 2, no build step)" bash -c \
  '[[ $1 == 2 && "$(tr "\n" " " <<<"$2")" == "solve " ]] && grep -qF "SHA-256" "$3"' _ "$rc" "$(paid_calls)" "$t/out"
reset; printf '%s\n' "printf '\\n# swapped\\n' >>'$t/runs/bs2/arc'" >"$t/ctl/hook-serve-03"
sc "${live_env[@]}" -- --live --out "$t/runs/bs2"
check "B2 a swap during serve-03 stops the run before serve-04" bash -c \
  '[[ $1 == 2 && $(grep -c serve <<<"$2") == 3 ]] && grep -qF "SHA-256" "$3"' _ "$rc" "$(paid_calls)" "$t/out"
reset; printf '%s\n' "git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m mid-run" >"$t/ctl/hook-solve"
sc "${live_env[@]}" -- --live --out "$t/runs/bs3"
check "B2 HEAD moved during the run stops it before the next step (exit 2, no build step)" bash -c \
  '[[ $1 == 2 && "$(tr "\n" " " <<<"$2")" == "solve " ]] && grep -qF "HEAD moved" "$3"' _ "$rc" "$(paid_calls)" "$t/out"

# B4: a live resume uses the run's own copy and refuses another revision, a dirty tree, a changed copy
reset
sc "${live_env[@]}" -- --live --out "$t/runs/b4"
reset
sc "${live_env[@]}" -- --live --serves-only "$t/runs/b4"
check "B4 a live resume builds nothing and runs the run's own copy for every command" bash -c \
  '[[ $1 == 0 && $2 == "$3/arc" ]] && [[ ! -e "$4/cargo.log" ]] && [[ "$(cat)" == "$5 $6" ]]' \
  _ "$rc" "$(selfs)" "$t/runs/b4" "$t" "$(headrev)" "$stub_sha" <<<"$(ident "$t/runs/b4")"
# Codex r1a M2: a resume's first step (calibrate) is free; the tree check waits for the first paid serve
rm -rf "$t/runs/b4m"; cp -R "$t/runs/b4" "$t/runs/b4m"
reset; printf '%s\n' "echo x >'$repo/late2.txt'" >"$t/ctl/hook-calibrate"
sc "${live_env[@]}" -- --live --serves-only "$t/runs/b4m"
check "B1 a live resume: a tree dirtied during the free calibration stops it before the first paid serve (exit 2)" bash -c \
  '[[ $1 == 2 && -z "$(grep serve <<<"$2")" ]] && grep -qF "before the first paid step" "$3"' _ "$rc" "$(paid_calls)" "$t/out"
rm -f "$repo/late2.txt"
resume_refused() { # what, the message, the run dir
  reset
  sc "${live_env[@]}" -- --live --serves-only "$3"
  check "B4 live resume refused: $1 (exit 2, no build, no arc command, nothing moved)" bash -c \
    '[[ $1 == 2 && ! -e "$2/log" && ! -e "$2/cargo.log" && ! -e "$5/superseded/2" && ! -e "$5/lock" ]] && grep -qF -- "$3" "$4"' \
    _ "$rc" "$t" "$2" "$t/out" "$3"
}
echo x >"$repo/notes.txt"
resume_refused "a dirty tree" "modified, staged or untracked" "$t/runs/b4"
rm "$repo/notes.txt"
rm -rf "$t/runs/b4c"; cp -R "$t/runs/b4" "$t/runs/b4c"; printf '\n# other\n' >>"$t/runs/b4c/arc"
resume_refused "a copy whose SHA-256 differs from the recorded one" "SHA-256" "$t/runs/b4c"
rm -rf "$t/runs/b4l"; cp -R "$t/runs/b4" "$t/runs/b4l"; rm "$t/runs/b4l/arc"; ln -s "$t/bin/arc" "$t/runs/b4l/arc"
resume_refused "a symlink in place of the copy" "not a regular file" "$t/runs/b4l"
rm -rf "$t/runs/b4o"; cp -R "$t/runs/b4" "$t/runs/b4o"
python3 -I -c 'import json, sys; p = sys.argv[1]; j = json.load(open(p)); del j["arc"]; json.dump(j, open(p, "w"))' "$t/runs/b4o/run.json"
resume_refused "a run recorded before D75 (no identity)" "recorded before D75" "$t/runs/b4o"
reset
sc "${live_env[@]}" -- --live --arc "$t/bin/arc" --serves-only "$t/runs/b4"
check "B4 live resume refused: an explicit --arc (exit 2, nothing run)" bash -c \
  '[[ $1 == 2 && ! -e "$2/log" && ! -e "$2/cargo.log" ]] && grep -qF -- "--arc is replay-only" "$3"' _ "$rc" "$t" "$t/out"
gcommit --allow-empty -m moved
resume_refused "HEAD moved since the run (binary of another revision)" "binary of another revision" "$t/runs/b4"

# B5's showcase side: a handed binary and identity (scripts/seed-sweep's interface)
reset
sc "${live_env[@]}" ARC_SHOWCASE_ARC_REVISION="$(headrev)" ARC_SHOWCASE_ARC_SHA256="$stub_sha" -- \
  --live --arc "$t/bin/arc" --out "$t/runs/bh"
check "B5 a handed binary: no build, the run copies it and records the handed identity" bash -c \
  '[[ $1 == 0 && $2 == "$3/arc" ]] && [[ ! -e "$4/cargo.log" ]] && [[ "$(cat)" == "$5 $6" ]]' \
  _ "$rc" "$(selfs)" "$t/runs/bh" "$t" "$(headrev)" "$stub_sha" <<<"$(ident "$t/runs/bh")"
handed_refused() { # what, the message, the revision, the hash, then extra args
  local what="$1" msg="$2" r="$3" h="$4"; shift 4
  reset
  sc "${live_env[@]}" ARC_SHOWCASE_ARC_REVISION="$r" ARC_SHOWCASE_ARC_SHA256="$h" -- --live "$@" --out "$t/runs/bhx"
  check "B5 a handed binary refused: $what (exit 2, no build, no arc command)" bash -c \
    '[[ $1 == 2 && ! -e "$2/log" && ! -e "$2/cargo.log" && ! -e "$2/runs/bhx" ]] && grep -qF -- "$3" "$4"' _ "$rc" "$t" "$msg" "$t/out"
}
handed_refused "of another revision" "binary of another revision" "$(printf 'a%.0s' {1..40})" "$stub_sha" --arc "$t/bin/arc"
handed_refused "whose SHA-256 differs" "SHA-256" "$(headrev)" "$(printf '0%.0s' {1..64})" --arc "$t/bin/arc"
handed_refused "without --arc" "needs --arc" "$(headrev)" "$stub_sha"
echo x >"$repo/notes.txt"
handed_refused "with a dirty tree" "modified, staged or untracked" "$(headrev)" "$stub_sha" --arc "$t/bin/arc"
rm "$repo/notes.txt"

# --- M5/15b fix r2 ----------------------------------------------------------------------------
# row 2 (Codex B2): cargo puts the new binary under target/<triple>/ (a cargo config's build.target)
# while an older target/release/arc is still there: the run copies and records the one cargo built
reset; mkdir -p "$repo/target/release"; { cat "$t/bin/arc"; printf '\n# an older build\n'; } >"$repo/target/release/arc"
touch "$t/ctl/cargo-triple"
sc "${live_env[@]}" -- --live --out "$t/runs/r2t"
check "r2 a build.target build: the binary cargo reported is the one copied and recorded, not a stale target/release/arc" bash -c \
  '[[ $1 == 0 ]] && cmp -s "$2/arc" "$3" && [[ "$(cat)" == "$4 $5" ]]' _ "$rc" "$t/runs/r2t" "$t/bin/arc" "$(headrev)" "$stub_sha" \
  <<<"$(ident "$t/runs/r2t")"
rm -rf "$repo/target/aarch64-test-triple" "$repo/target/release/arc"
# row 2: a build that reports no arc executable is refused
reset; printf '%s\n' '#!/bin/bash' 'exit 0' >"$t/cbin/cargo.quiet"; chmod +x "$t/cbin/cargo.quiet"
mv "$t/cbin/cargo" "$t/cbin/cargo.real"; mv "$t/cbin/cargo.quiet" "$t/cbin/cargo"
sc "${live_env[@]}" -- --live --out "$t/runs/r2q"
mv "$t/cbin/cargo.real" "$t/cbin/cargo"
check "r2 a build that reports no arc executable is refused (exit 2, no arc command, no run dir)" bash -c \
  '[[ $1 == 2 && ! -e "$2/log" && ! -e "$3" ]] && grep -qF "no single arc executable" "$4"' _ "$rc" "$t" "$t/runs/r2q" "$t/out"
# row 5 (Codex M1): a tracked file marked assume-unchanged or skip-worktree hides its edit from git status
for flag in assume-unchanged skip-worktree; do
  git -C "$repo" update-index --"$flag" -- demo/showcase/query.txt
  reset
  live_refused "a tracked file marked $flag" "assume-unchanged or skip-worktree" --live --out "$t/runs/r2-$flag"
  git -C "$repo" update-index --no-"$flag" -- demo/showcase/query.txt
done
# row 5 (security m3): the build sees only PATH, HOME, RUSTUP_HOME, CARGO_HOME and TMPDIR
reset
sc "${live_env[@]}" RUSTFLAGS=-Cbad CARGO_ENCODED_RUSTFLAGS=-Cbad RUSTC_WRAPPER=/bin/echo CARGO_PROFILE_RELEASE_LTO=off \
  CARGO_TARGET_DIR="$t/elsewhere" CARGO_BUILD_RUSTFLAGS=-Cbad RUSTUP_HOME="$t/rustup" -- --live --out "$t/runs/r2e"
check "r2 the build environment is an allowlist (no RUSTFLAGS, RUSTC_WRAPPER, CARGO_PROFILE_*, CARGO_TARGET_*, CARGO_BUILD_*, key)" bash -c \
  '[[ $1 == 0 ]] && [[ "$(sed "s/=.*//" "$2" | grep -vxE "PWD|OLDPWD|SHLVL|_" | tr "\n" " ")" == "HOME PATH RUSTUP_HOME TMPDIR " ]]' _ "$rc" "$t/cargo.env"
# row 6 (Codex M2): a FIFO in place of the run's copy is refused at once, not waited on
# fix r3 row 10 (tests n1, Codex r2 minor 1): under a watchdog, so a blocking open fails the case
# instead of hanging the suite. On the deadline the FIFO is opened read-write (a reader stuck in
# open() then goes on) and only the PID this test started is ever killed, never by name.
sc_watched() { # SECS FIFO, then sc's arguments (live, own --out); sets rc and late (1: the deadline passed)
  local secs="$1" fifo="$2" envs=() p i=0; shift 2
  while [[ "$1" != -- ]]; do envs+=("$1"); shift; done
  shift
  late=0
  # Codex r3 #4: $p is the script itself (env execs it), not a wrapper subshell
  env -i PATH="$t/cbin:$PATH" HOME="$t/home" TMPDIR="$t/tmp" SHOWCASE_UNRELATED="$sentinel" \
    ${envs[@]+"${envs[@]}"} "$repo/scripts/showcase" "$@" >"$t/out" 2>&1 & p=$!
  while kill -0 "$p" 2>/dev/null && ((i < secs * 10)); do sleep 0.1; i=$((i + 1)); done
  if kill -0 "$p" 2>/dev/null; then
    late=1
    if [[ -p "$fifo" ]]; then exec 5<>"$fifo"; exec 5>&-; fi
    i=0; while kill -0 "$p" 2>/dev/null && ((i < 50)); do sleep 0.1; i=$((i + 1)); done
    kill "$p" 2>/dev/null || true
    i=0; while kill -0 "$p" 2>/dev/null && ((i < 50)); do sleep 0.1; i=$((i + 1)); done
    kill -KILL "$p" 2>/dev/null || true
  fi
  rc=0; wait "$p" 2>/dev/null || rc=$?
}
reset; printf '%s\n' "rm -f '$t/runs/r2f/arc'; mkfifo '$t/runs/r2f/arc'" >"$t/ctl/hook-solve"
sc_watched 20 "$t/runs/r2f/arc" "${live_env[@]}" -- --live --out "$t/runs/r2f"
check "r2 a FIFO swapped in for the copy stops the run before the next step, without hanging (exit 2, within 20 s)" bash -c \
  '[[ $1 == 2 && $2 == 0 && "$(tr "\n" " " <<<"$3")" == "solve " ]] && grep -qF "SHA-256" "$4"' _ "$rc" "$late" "$(paid_calls)" "$t/out"
# fix r3 row 1 (Codex r2 B1): a failed capability check never removes a run directory by a
# pathname whose parent may have been renamed meanwhile. The failing check (help.hook) swaps the
# parent for one holding a run directory of the same name with an arc and a lock of its own.
reset; mkdir -p "$t/sw3/p"; touch "$t/ctl/no-calibrate"
printf '%s\n' "mv '$t/sw3/p' '$t/sw3/p.moved'; mkdir -p '$t/sw3/p/r3c/lock'; echo other >'$t/sw3/p/r3c/arc'" >"$t/ctl/help.hook"
sc "${live_env[@]}" -- --live --out "$t/sw3/p/r3c"
check "r3 a parent swapped during the failed capability check: the replacement run directory is untouched (exit 2, named)" bash -c \
  '[[ $1 == 2 && "$(cat "$2/arc")" == other && -d "$2/lock" && -z "$4" ]] && grep -qF "left in place" "$3"' \
  _ "$rc" "$t/sw3/p/r3c" "$t/out" "$(paid_calls)"
reset; touch "$t/ctl/no-calibrate"
printf '%s\n' "echo extra >'$t/runs/r3x/extra'" >"$t/ctl/help.hook"
sc "${live_env[@]}" -- --live --out "$t/runs/r3x"
check "r3 a run directory holding more than its arc and lock is left whole, and named (exit 2)" bash -c \
  '[[ $1 == 2 && -f "$2/extra" && -f "$2/arc" ]] && grep -qF "left in place" "$3"' _ "$rc" "$t/runs/r3x" "$t/out"
# Codex r3 #3: a file inside the lock: nothing is removed (the arc copy is not unlinked first)
reset; touch "$t/ctl/no-calibrate"
printf '%s\n' "echo keep >'$t/runs/r3k/lock/keep'" >"$t/ctl/help.hook"
sc "${live_env[@]}" -- --live --out "$t/runs/r3k"
check "r3 a run directory whose lock is not empty is left whole, its arc copy kept, and named (exit 2)" bash -c \
  '[[ $1 == 2 && -f "$2/lock/keep" && -f "$2/arc" ]] && grep -qF "left in place" "$3"' _ "$rc" "$t/runs/r3k" "$t/out"
# fix r3 row 6 (security m1): an --out inside the repository typed in another case (a
# case-insensitive filesystem) is refused like the exact path
upper="$(dirname "$repo")/$(basename "$repo" | tr '[:lower:]' '[:upper:]')"
if [[ "$upper" != "$repo" && -d "$upper" ]]; then
  reset
  live_refused "a run directory inside the tracked tree, typed in another case" "inside the tracked tree" --live --out "$upper/demo/run-case"
  check "r3 nothing was created in the tree for the case-variant path" test ! -e "$repo/demo/run-case"
else
  ok "r3 case-variant run directory: skipped (case-sensitive filesystem)"
fi
# fix r3 row 2 (Codex r2 M2): a new name that git would read as pathspec magic is a plain name
reset
live_refused "a run directory whose first new name is git pathspec magic (:(top)runs)" "inside the tracked tree" \
  --live --out "$repo/demo/:(top)runs/probe"
check "r3 nothing was created for the pathspec-magic path" test ! -e "$repo/demo/:(top)runs"
# row 10 (Codex B1, ordering): the run directory's parent is checked before any arc of the run runs
reset; mkdir -p "$t/gw"; chmod 777 "$t/gw"
sc "${live_env[@]}" -- --live --out "$t/gw/r2p"
check "r2 a fresh run under a group/world-writable parent: refused before any arc command (exit 1, no run dir)" bash -c \
  '[[ $1 == 1 && ! -e "$2/log" && ! -e "$3" ]] && grep -qF "group or world writable" "$4"' _ "$rc" "$t" "$t/gw/r2p" "$t/out"
chmod 700 "$t/gw"
reset
sc "${live_env[@]}" -- --live --out "$t/gw/r2r"
chmod 777 "$t/gw"; reset
sc "${live_env[@]}" -- --live --serves-only "$t/gw/r2r"
check "r2 a resume whose run directory's parent is group/world writable: refused before any arc command (exit 1)" bash -c \
  '[[ $1 == 1 && ! -e "$2/log" ]] && grep -qF "group or world writable" "$3"' _ "$rc" "$t" "$t/out"
chmod 700 "$t/gw"

# B6: replay is unchanged: any --arc, no build, no clean tree, no identity recorded
reset; echo x >"$repo/notes.txt"
sc ARC_SHOWCASE_ARC_REVISION=junk -- --replay "$t/fx" --out "$t/runs/b6"
check "B6 replay runs any --arc on a dirty tree: no build, no copy, no identity in run.json" bash -c \
  '[[ $1 == 0 && $2 == "$3/bin/arc" ]] && [[ ! -e "$3/cargo.log" && ! -e "$4/arc" ]] && [[ "$(cat)" == none ]]' \
  _ "$rc" "$(selfs)" "$t" "$t/runs/b6" <<<"$(ident "$t/runs/b6")"
rm "$repo/notes.txt"

# --- B3t: the sentinel and the key never reach an artifact ---------------------------------------
check "no test artifact holds the unrelated sentinel or the key" bash -c \
  '! grep -rqaF -D skip -e "$2" -e "$3" "$1"' _ "$t" "$sentinel" "$keysent"

if ((fails)); then echo "showcase.test.sh: $fails failure(s)"; exit 1; fi
echo "showcase.test.sh: all passed"
