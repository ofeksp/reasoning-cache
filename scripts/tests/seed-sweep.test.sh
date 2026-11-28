#!/usr/bin/env bash
# gate-weight: 60
# Tests for scripts/seed-sweep and scripts/lib/seed_sweep.py (slice M5/12 B4, B5a/B6a wrappers):
# usage and live refusals, the pre-check (B4b), variant solves (B4c), the stop rules and the two
# results (B4d), spend from the ledger and the budget rule (B4e), the record (B4f) and Ctrl-C
# (B4g). The sweep runs from a throwaway copy of the repository with two committed seeds, under
# `env -i` with a throwaway HOME, and a stub `arc` (keyed by seed and step) that writes canned
# output, appends ledger lines when it has an ARC_RUN_ID and exits as told. Nothing is sent.
# Run: scripts/tests/seed-sweep.test.sh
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
keysent="sk-test-keysentinel-5521"
A=bike-rental B=coffee-blend

# --- a throwaway repository: the scripts and two committed seeds --------------------------------
repo="$t/repo"
mkdir -p "$repo/scripts/lib" "$repo/demo/seeds" "$t/home" "$t/tmp" "$t/bin" "$t/ctl" "$t/gemma" "$t/sw" "$t/rp"
cp "$root/scripts/showcase" "$root/scripts/seed-sweep" "$repo/scripts/"
cp "$root/scripts/lib/showcase_report.py" "$root/scripts/lib/sweep_report.py" "$root/scripts/lib/seed_sweep.py" "$repo/scripts/lib/"
cp -R "$root/demo/seeds/$A" "$root/demo/seeds/$B" "$repo/demo/seeds/"
printf '/target/\n/runs/\n' >"$repo/.gitignore" # D75 b: the live build's output and run dirs are ignored
commit() { git -C "$repo" add -A && git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm "$1"; }
git -C "$repo" init -q
commit init
for f in model.safetensors tokenizer.json dense1.safetensors dense2.safetensors config.json \
  pooling.json dense1.json dense2.json; do : >"$t/gemma/$f"; done
for s in "$A" "$B"; do mkdir -p "$t/rp/$s" && echo '{"min_score":0.5}' >"$t/rp/$s/calibration.json"; done
if [[ "$(uname)" == Darwin ]]; then ledger="$t/home/Library/Application Support/reasoning-cache/ledger.jsonl"
else ledger="$t/home/.local/state/reasoning-cache/ledger.jsonl"; fi

# The stub arc. Key: <seed>.<step>, step one of solve, build, show, calibrate, serve-NN (the seed
# from the run's path) and vsolve-NN (a variant solve, from its --out). ctl files: <key>.rc (exit
# code), <key>.out / <key>.err (stdout / stderr instead of the default), <key>.ledger (ledger
# lines instead of reserve+settle at $0.001000; RUNID replaced by ARC_RUN_ID; written first),
# <key>.hold (write
# held.pid and held.pgid, then wait for ctl/release, at most 30 s), <key>.badid (a build spoils its
# saved run id), <key>.noid (a build removes it), <key>.sigparent (SIGINT to the caller, then the
# step ends: a variant solve's caller is the sweep), help.hook (a one-shot script run on the first
# `--help` call: the showcase's live refusals, before its snapshot), <key>.hook (a one-shot script
# run before the step's output: D75 b's binary swap or commit). <key>.err replaces the default
# stderr. Each call: log/NNN/{argv,env,self} (self: the path the stub ran as).
cat >"$t/bin/arc" <<EOF
#!/bin/bash
T="$t" LEDGER="$ledger"
EOF
cat >>"$t/bin/arc" <<'EOF'
mkdir -p "$T/log"
n=$(( $(cat "$T/log/n" 2>/dev/null || echo 0) + 1 )); echo "$n" >"$T/log/n"
d="$T/log/$(printf %03d "$n")"; mkdir "$d"
printf '%s\n' "$@" >"$d/argv"
echo "$0" >"$d/self"
for v in ARC_BUDGET_USD ARC_RECORD ARC_FIXTURES_DIR HOME ARC_RUN_ID; do
  if [ -n "${!v+x}" ]; then echo "$v=${!v}"; else echo "$v unset"; fi
done >"$d/env"
if [ -n "${ANTHROPIC_API_KEY+x}" ]; then echo "key set"; else echo "key unset"; fi >>"$d/env"
arg() { local want="$1"; shift; while [ $# -gt 0 ]; do [ "$1" = "$want" ] && { echo "$2"; return; }; shift; done; }
sub="${1:-}"
if [ "${2:-}" = --help ] || [ "$sub" = --help ]; then
  mv "$T/ctl/help.hook" "$T/ctl/help.hook.ran" 2>/dev/null && bash "$T/ctl/help.hook.ran"
  exit 0
fi
case "$sub" in
  container-context) mkdir -p "$2"; echo "image arc-build:test"; echo "label sha256:00"; exit 0 ;;
  solve) o="$(arg --out "$@")"; seed="$(basename "$(dirname "$(dirname "$o")")")"
         case "$o" in */run/transcript.txt) step=solve ;; *) step="v$(basename "$(dirname "$o")")" ;; esac ;;
  *) seed="$(basename "$(dirname "$(dirname "$(arg --store "$@")")")")" step="$sub"
     [ "$sub" = serve ] && step="serve-$(basename "$(arg --question "$@")" | cut -c1-2)" ;;
esac
key="$seed.$step"; echo "$key" >"$d/key"
if mv "$T/ctl/$key.hook" "$T/ctl/$key.hook.ran" 2>/dev/null; then bash "$T/ctl/$key.hook.ran"; fi
if [ -e "$T/ctl/$key.badid" ]; then # spoil this build step's saved run id
  for f in "$(dirname "$(arg --store "$@")")"/steps/*-build/run_id; do echo 'bad id!' >"$f"; done
fi
if [ -e "$T/ctl/$key.noid" ]; then rm -f "$(dirname "$(arg --store "$@")")"/steps/*-build/run_id; fi
if [ -n "${ARC_RUN_ID:-}" ]; then
  mkdir -p "$(dirname "$LEDGER")"
  if [ -f "$T/ctl/$key.ledger" ]; then sed "s/RUNID/$ARC_RUN_ID/g" "$T/ctl/$key.ledger"
  else
    r="r$n-$RANDOM"
    printf '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"reserve","reservation_id":"%s","run_id":"%s","role":"S","model":"m","estimate_micro_usd":2000}\n' "$r" "$ARC_RUN_ID"
    printf '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"settle","reservation_id":"%s","run_id":"%s","role":"S","model":"m","cost_micro_usd":1000,"by_model":{"m":1000}}\n' "$r" "$ARC_RUN_ID"
  fi >>"$LEDGER"
fi
if [ -e "$T/ctl/$key.hold" ]; then
  echo $$ >"$T/held.pid"; ps -o pgid= -p $$ | tr -d ' ' >"$T/held.pgid"
  i=0; while [ ! -e "$T/ctl/release" ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i + 1)); done
fi
[ "$step" = build ] && printf 'build summary (D66):\n  function: attempt 1 total accepted after 1 try [accepted] in 5 ms\n  attempt 1: 50 ms; root validation passed at stage 1 in 2 ms\n  total: 60 ms\n  stop rule: continue (limits: x)\n' >"$d/stderr.default"
case "$step" in
  solve|vsolve-*) echo "S transcript" >"$(arg --out "$@")"; echo "answer 42" ;;
  build) mkdir -p "$(arg --store "$@")"; echo "function: total" ;;
  show) echo "functions: 1" ;;
  calibrate) echo '{"min_score":0.5}' >"$(arg --out "$@")"; printf 'pass 0.9 q\nmiss 0.2 q\nmin_score 0.5\n' ;;
  serve-06) printf 'outcome fallback reason=not-equivalent\nscores best=0.8 second=0.1\nanswer 42\ncost total=$0.000100 target=$0.000000\n' ;;
  serve-07) printf 'outcome fallback reason=below-threshold\nscores best=0.1 second=0.0\nanswer 42\ncost total=$0.000100 target=$0.000000\n' ;;
  serve-*) printf 'outcome hit\nscores best=0.9 second=0.1\nanswer total = 42\ncost total=$0.000100 target=$0.000100\n' ;;
esac >"$d/stdout.default"
if [ -f "$T/ctl/$key.out" ]; then cat "$T/ctl/$key.out"; else cat "$d/stdout.default"; fi
if [ -f "$T/ctl/$key.err" ]; then cat "$T/ctl/$key.err" >&2; elif [ -f "$d/stderr.default" ]; then cat "$d/stderr.default" >&2; fi
[ -e "$T/ctl/$key.sigparent" ] && kill -INT "$PPID"
exit "$(cat "$T/ctl/$key.rc" 2>/dev/null || echo 0)"
EOF
cat >"$t/bin/runtime" <<'EOF'
#!/bin/bash
echo sha256:00
EOF
chmod +x "$t/bin/arc" "$t/bin/runtime"
# The stub cargo (D75 b: a live sweep builds its own arc): appends its argv and whether it saw the
# key to $t/cargo.log, copies the stub arc to <--target-dir>/release/arc; ctl/cargo-fail fails it,
# ctl/cargo.hook is a one-shot script run after the copy (a commit during the build).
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
# fix r3 row 5: ctl/cargo-deep first prints a line (an array, not a message) nested too deeply for
# Python's decoder; ctl/cargo-deep-object an object line nested that deeply (Codex r3 #1)
[ -e "$T/ctl/cargo-deep" ] && python3 -I -c 'print("[" * 1000000 + "]" * 1000000)'
[ -e "$T/ctl/cargo-deep-object" ] && python3 -I -c 'print("{\"a\":" * 1000000 + "1" + "}" * 1000000)'
echo '{"reason":"compiler-artifact","target":{"name":"arc_cli","kind":["lib"]},"executable":null}'
printf '{"reason":"compiler-artifact","target":{"name":"arc","kind":["bin"]},"executable":"%s"}\n' "$out/arc"
echo '{"reason":"build-finished","success":true}'
env | LC_ALL=C sort >"$T/cargo.env"
echo "cwd $(pwd -P) target ${CARGO_BUILD_TARGET+set}${CARGO_BUILD_TARGET-unset}" >>"$T/cargo.log"
if mv "$T/ctl/cargo.hook" "$T/ctl/cargo.hook.ran" 2>/dev/null; then bash "$T/ctl/cargo.hook.ran"; fi
exit 0
EOF
chmod +x "$t/cbin/cargo"

live_env=(ARC_SHOWCASE_LIVE=1 ARC_LIVE=1 "ANTHROPIC_API_KEY=$keysent" "ARC_GEMMA_DIR=$t/gemma"
  "ARC_CONTAINER_RUNTIME=$t/bin/runtime")
reset() { rm -rf "$t/log" "$t/ctl" "$t/held.pid" "$t/held.pgid" "$t/cargo.log" "$t/cargo.env" "$(dirname "$ledger")"; mkdir -p "$t/ctl"; }
n=0
# sweep [VAR=VALUE...] -- ARGS...: the sweep under env -i in $sw (a new --out); output $t/out, status $rc.
# The stub cargo is first on PATH; --arc is the stub arc unless ARGS hold --live (D75 b: a live
# sweep builds its own) or their own --arc.
sweep() {
  local envs=() arcs=(--arc "$t/bin/arc") a
  while [[ "$1" != -- ]]; do envs+=("$1"); shift; done
  shift
  for a in "$@"; do [[ "$a" == --live || "$a" == --arc ]] && arcs=(); done
  n=$((n + 1)) sw="$t/sw/$n" rc=0
  env -i PATH="$t/cbin:$PATH" HOME="$t/home" TMPDIR="$t/tmp" ${envs[@]+"${envs[@]}"} \
    "$repo/scripts/seed-sweep" ${arcs[@]+"${arcs[@]}"} "$@" >"$t/out" 2>&1 || rc=$?
}
live() { sweep "${live_env[@]}" -- --live --out "$t/sw/$((n + 1))" "$@"; }
bg_live() { # a live sweep in the background; $pid is the sweep itself (env and the wrapper exec)
  env -i PATH="$t/cbin:$PATH" HOME="$t/home" TMPDIR="$t/tmp" "${live_env[@]}" \
    "$repo/scripts/seed-sweep" --live --out "$t/sw/$((n + 1))" "$@" >"$t/out" 2>&1 &
  pid=$!
}
seeds=("$repo/demo/seeds/$A" "$repo/demo/seeds/$B")
# st NAME: "state|reason" of seed NAME in $sw/sweep.json; js EXPR: a Python expression over doc
st() { python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); s=[x for x in d["seeds"] if x["name"]==sys.argv[2]][0]; print(s["state"]+"|"+(s["reason"] or ""))' "$sw/sweep.json" "$1"; }
js() { python3 -I -c 'import json,sys; doc=json.load(open(sys.argv[1])); print(eval(sys.argv[2]))' "$sw/sweep.json" "$1"; }
sj() { python3 -I -c 'import json,sys; doc=json.load(open(sys.argv[1])); print(eval(sys.argv[2]))' "$sw/summary.json" "$1"; }
keys() { local f; for f in "$t"/log/[0-9]*/key; do [[ -f "$f" ]] && cat "$f"; done; }
called() { keys | grep -x -- "$1" >/dev/null; } # not -q: an early exit would SIGPIPE keys (pipefail)
summary() { [[ -f "$sw/summary.md" && -f "$sw/summary.json" && ! -e "$sw/lock" ]]; }
solves() { (cd "$sw/$1" && ls -d solve-* 2>/dev/null | tr '\n' ' '); }
logdir() { local f; for f in "$t"/log/[0-9]*/key; do [[ "$(cat "$f")" == "$1" ]] && { dirname "$f"; return; }; done; }
d66() { # D66 summary lines (stderr of a failed build): $1 function outcome, $2 root result
  printf 'build summary (D66):\n  function: attempt 1 total %s after 3 tries [stage 1, stage 1, stage 1] in 5 ms\n  attempt 1: 50 ms; phase 1 5 ms; root validation %s at stage 2 round 1 in 2 ms\n  total: 60 ms\n  stop rule: continue (limits: x)\n' "$1" "$2"
}
monthly='Error: monthly cap $200.000000 would be exceeded: spent $199.990000 + estimate $0.020000'
runcap='Error: run cap $2.000000 would be exceeded: spent $1.990000 + estimate $0.020000'
cal1='arc calibrate: the scores do not separate the labels: the lowest pass score 0.41 (of 6 pass) and the highest miss score 0.52 (of 4 miss); the lowest pass must be above the highest miss; nothing was written'
cal2="arc calibrate: the threshold 0.5 does not separate the labels by serve's rule (its tolerance included): the lowest pass score 0.5 (of 6 pass) and the highest miss score 0.5 (of 4 miss); nothing was written"

# --- B6a/B5a wrappers ---------------------------------------------------------------------------
reset
out="$("$repo/scripts/seed-sweep" cost "$repo/demo/seeds/$A")" || true
check "B6a cost: E = 1 gives \$9.00" grep -q "^worst case $A \$9.00 " <<<"$out"
mkdir -p "$t/e0" && cp -R "$repo/demo/seeds/$A" "$t/e0/" && printf 'other' >"$t/e0/$A/variants/01-same.txt"
out="$("$repo/scripts/seed-sweep" cost "$t/e0/$A")" || true
check "B6a cost: E = 0 gives \$9.50" grep -q "^worst case $A \$9.50 " <<<"$out"

# --- B4a usage and live refusals: exit 2, nothing created, no arc call ------------------------
refuse() { # WHAT [VAR=VALUE...] -- ARGS...
  local what="$1"; shift
  reset; sweep "$@"
  check "B4a refuses $what (exit 2, nothing created, no arc call)" test "$rc" = 2 -a ! -e "$sw" -a ! -e "$t/log"
}
refuse "no --out" -- "${seeds[@]}"
mkdir -p "$t/exists"
refuse "an existing --out" -- --replay "$t/rp" --out "$t/exists" "${seeds[@]}"
refuse "--live without --budget" "${live_env[@]}" -- --live --out "$t/sw/x1" "${seeds[@]}"
for b in 0 200.01 abc -1 1e2; do
  refuse "--budget $b" "${live_env[@]}" -- --live --budget "$b" --out "$t/sw/x2" "${seeds[@]}"
done
refuse "--live without ANTHROPIC_API_KEY" ARC_SHOWCASE_LIVE=1 ARC_LIVE=1 -- --live --budget 50 --out "$t/sw/x3" "${seeds[@]}"
refuse "ARC_RECORD in the live environment" "${live_env[@]}" ARC_RECORD=1 -- --live --budget 50 --out "$t/sw/x4" "${seeds[@]}"
refuse "a seed named twice" -- --replay "$t/rp" --out "$t/sw/x5" "${seeds[0]}" "${seeds[0]}"
refuse "--live with --replay" "${live_env[@]}" -- --live --replay "$t/rp" --budget 50 --out "$t/sw/x6" "${seeds[@]}"
refuse "a replay seed without its replay directory" -- --replay "$t/home" --out "$t/sw/x7" "${seeds[@]}"
refuse "a replay sweep without --replay (no committed seed fixtures; fix r2 row 15)" -- --out "$t/sw/x8" "${seeds[@]}"
check "B4a the replay refusal names --replay DIR, not a missing default fixture directory" grep -q 'replay needs --replay DIR' "$t/out"
# fix r3 row 4: a relative HOME would make the sweep read another ledger than the showcase's steps write
refuse "a relative HOME in live mode (fix r3 row 4)" "${live_env[@]}" HOME=relhome -- --live --budget 50 --out "$t/sw/x9" "${seeds[@]}"
check "B4a the relative-HOME refusal names it" grep -q 'absolute HOME' "$t/out"

# --- B4b: one bad seed refuses before any step --------------------------------------------------
cp -R "$repo/demo/seeds/$A" "$repo/demo/seeds/bad-seed"
echo "SERVE_COUNT=8" >>"$repo/demo/seeds/bad-seed/caps.env"
commit bad
reset; live --budget 50 "${seeds[@]}" "$repo/demo/seeds/bad-seed"
check "B4b a bad seed (caps.env) is exit 2 before any step, --out not created" \
  test "$rc" = 2 -a ! -e "$sw" -a ! -e "$t/log" -a -n "$(grep bad-seed "$t/out")"
git -C "$repo" rm -rqf demo/seeds/bad-seed && commit unbad
cp -R "$repo/demo/seeds/$A" "$repo/demo/seeds/zero-cap"
perl -pi -e 's/^SERVE_CAP_USD=.*/SERVE_CAP_USD=0/' "$repo/demo/seeds/zero-cap/caps.env"
commit zero
reset; live --budget 50 "${seeds[@]}" "$repo/demo/seeds/zero-cap"
check "B4b a seed with a zero cap (refused by arc) is exit 2 before any step" \
  test "$rc" = 2 -a ! -e "$sw" -a ! -e "$t/log" -a -n "$(grep zero-cap "$t/out")"
git -C "$repo" rm -rqf demo/seeds/zero-cap && commit unzero
printf ' ' >>"$repo/demo/seeds/$B/dev.tsv"
reset; live --budget 50 "${seeds[@]}"
check "B4b live: a modified seed file is exit 2 before any step" test "$rc" = 2 -a ! -e "$sw" -a ! -e "$t/log"
git -C "$repo" checkout -q -- "demo/seeds/$B/dev.tsv"

# --- a full live sweep --------------------------------------------------------------------------
reset; live --budget 50 "${seeds[@]}"
check "B4f live sweep: exit 0, both seeds done, summary written, lock gone" \
  test "$rc" = 0 -a "$(st $A)" = "done|" -a "$(st $B)" = "done|" -a -n "$(summary && echo y)"
check "B4b the worst cases and the budget are printed" grep -q 'worst case \$18.00, budget \$50' "$t/out"
check "B4c variant solves only on hits, none for the same variant" test "$(solves $A)" = "solve-02 solve-03 solve-04 solve-05 "
check "B4c no variant solve on a fallback or for the same variant (stub calls)" \
  test -z "$(keys | grep -E "vsolve-0[167]")" -a -n "$(called "$B.vsolve-05" && echo y)"
v="$(logdir "$A.vsolve-03")"
check "B4c a variant solve: the run's snapshot, --max-cost and ARC_BUDGET_USD the seed's SOLVE_CAP_USD" \
  test "$(sed -n 3p "$v/argv")" = "$sw/$A/run/inputs/variants/03-reworded.txt" -a -n "$(grep -x -- --max-cost "$v/argv")" \
  -a -n "$(grep -x 'ARC_BUDGET_USD=0.5' "$v/env")" -a "$(awk 'p{print;exit} $0=="--max-cost"{p=1}' "$v/argv")" = 0.5
check "B4c a variant solve records into its own fixtures namespace" \
  grep -qx "ARC_FIXTURES_DIR=$sw/$A/fixtures/solve-03" "$v/env"
rid="$(sed -n 's/^ARC_RUN_ID=//p' "$v/env")"
check "B4c a variant solve has its own ledger id, saved in its directory" \
  test -n "$rid" -a "$rid" = "$(cat "$sw/$A/solve-03/run_id")" -a "${rid%vsolve-03}" != "$rid"
ids="$(for f in "$t"/log/[0-9]*/env; do sed -n 's/^ARC_RUN_ID=//p' "$f"; done | sort)"
check "B4c every paid step's ledger id is distinct (showcase steps and variant solves)" \
  test "$(wc -l <<<"$ids")" -gt 20 -a "$(uniq <<<"$ids" | wc -l)" = "$(wc -l <<<"$ids")"
check "B4c the solve record: argv, stdout, stderr, status, ms" \
  test -s "$sw/$A/solve-03/argv" -a -f "$sw/$A/solve-03/stderr" -a "$(cat "$sw/$A/solve-03/status")" = 0 \
  -a -n "$(grep -x 'answer 42' "$sw/$A/solve-03/stdout")" -a -s "$sw/$A/solve-03/ms"
check "B4e spend from the ledger" test "$(js 'doc["spend"]["source"]')" = ledger -a "$(js 'doc["spend"]["usd"]')" != 0.000000
check "B5a the summary has the variant verdicts" grep -q '"verdict": "correct"' "$sw/summary.json"

# --- a replay sweep -----------------------------------------------------------------------------
reset; sweep -- --replay "$t/rp" --out "$t/sw/r1" "${seeds[@]}"
sw="$t/sw/r1"
v="$(logdir "$A.vsolve-02")"
check "B4a replay sweep: exit 0, both seeds done, summary written" \
  test "$rc" = 0 -a "$(st $A)" = "done|" -a "$(st $B)" = "done|" -a -n "$(summary && echo y)"
check "B4c replay variant solve: --replay DIR/<name>/solve-<id>, no key, a private HOME, no ledger id" \
  test "$(awk 'p{print;exit} $0=="--replay"{p=1}' "$v/argv")" = "$t/rp/$A/solve-02" -a -n "$(grep -x 'key unset' "$v/env")" \
  -a -z "$(grep -x "HOME=$t/home" "$v/env")" -a -n "$(grep -x 'ARC_RUN_ID unset' "$v/env")"
check "B4e replay reads no ledger and writes none" test ! -e "$ledger" -a "$(js 'doc["spend"]["usd"]')" = 0.000000

# --- B4d: results (the seed is recorded, its serves not run, the sweep goes on) -----------------
result() { # WHAT STATE STEP: after the ctl files are set, a live sweep over both seeds
  local what="$1" state="$2" step="$3"
  live --budget 50 "${seeds[@]}"
  check "B4d $what is '$state', the sweep goes on (exit 0, $B done)" \
    test "$rc" = 0 -a "$(st $A | cut -d'|' -f1)" = "$state" -a "$(st $B)" = "done|"
  check "B4d $what: no serve and no variant solve of $A" noserve "$step"
}
noserve() { [[ -z "$(keys | grep -E "^$A\.(serve|vsolve)")" && -z "$(solves $A)" ]] && called "$A.$1"; }
reset; echo 1 >"$t/ctl/$A.build.rc"; d66 accepted failed >"$t/ctl/$A.build.err"
result "a build whose root validation failed" "build failed" build
reset; echo 1 >"$t/ctl/$A.build.rc"; d66 failed passed >"$t/ctl/$A.build.err"
result "a build with a failed function" "build failed" build
reset; echo 1 >"$t/ctl/$A.build.rc"; echo "$runcap" >"$t/ctl/$A.build.err"
result "a build refused by its run cap" "build failed" build
reset; echo 3 >"$t/ctl/$A.build.rc"
result "a build that exited 3 (D66 stop verdict)" "build failed" build
reset; echo 1 >"$t/ctl/$A.calibrate.rc"; echo "$cal1" >"$t/ctl/$A.calibrate.err"; : >"$t/ctl/$A.calibrate.out"
result "a calibration refused for non-separating scores" "calibration refused" calibrate
check "B5e the refused calibration's two scores reach the summary" grep -q '"lowest_pass": "0.41"' "$sw/summary.json"
reset; echo 1 >"$t/ctl/$A.calibrate.rc"; echo "$cal2" >"$t/ctl/$A.calibrate.err"; : >"$t/ctl/$A.calibrate.out"
result "a calibration refused by serve's rule" "calibration refused" calibrate

# --- B4d: stops (exit 1, the seed stopped, the rest not run, record and summary written) -------
stops() { # WHAT STEP: after the ctl files are set, a live sweep over both seeds
  live --budget 50 "${seeds[@]}"
  check "B4d $1 stops the sweep (exit 1, $A stopped, $B not run, nothing of $B called)" \
    test "$rc" = 1 -a "$(st $A | cut -d'|' -f1)" = stopped -a "$(st $B)" = "not run|" -a -z "$(keys | grep "^$B\.")" \
    -a -n "$(called "$A.$2" && echo y)" -a -n "$(summary && echo y)" -a "$(js 'doc["stop"]["exit"]')" = 1
}
reset; echo 1 >"$t/ctl/$A.build.rc"; { echo "$monthly"; d66 accepted ended; } >"$t/ctl/$A.build.err"
stops "a build with root validation ended and a monthly-cap refusal" build
reset; echo 1 >"$t/ctl/$A.build.rc"; { echo "$monthly"; d66 accepted failed; } >"$t/ctl/$A.build.err"
stops "a build whose root failed but that names a monthly-cap refusal" build
reset; echo 1 >"$t/ctl/$A.build.rc"; d66 failed ended >"$t/ctl/$A.build.err"
stops "a build with root validation ended (a transport error), a function failed" build
reset; echo 1 >"$t/ctl/$A.build.rc"; { d66 accepted failed; echo "arc build: root validation failed"; echo "also: the recording is incomplete: x"; } >"$t/ctl/$A.build.err"
stops "a build whose root failed and whose recording is incomplete" build
reset; echo 1 >"$t/ctl/$A.build.rc"; { echo "$runcap"; echo "also: the recording is incomplete: x"; } >"$t/ctl/$A.build.err"
stops "a build refused by its run cap whose recording is incomplete (fix r2 row 6)" build
reset; echo 143 >"$t/ctl/$A.show.rc"
stops "a show ended by a signal" show
reset; echo 1 >"$t/ctl/$A.build.rc"; echo "Error: transport" >"$t/ctl/$A.build.err"
stops "a build with no summary" build
check "B4d the no-summary build's stderr has no D66 block (fix r2 row 16)" \
  test -n "$(grep -x 'Error: transport' "$sw/$A/run/steps/02-build/stderr")" -a -z "$(grep -F 'build summary (D66)' "$sw/$A/run/steps/02-build/stderr")"
reset; echo 1 >"$t/ctl/$A.build.rc"; d66 accepted passed >"$t/ctl/$A.build.err"
stops "a build exit 1 whose summary shows nothing failed" build
reset; echo 1 >"$t/ctl/$A.build.rc"; d66 accepted failed | awk '{ print } /^  total:/ { print "  an odd line" }' >"$t/ctl/$A.build.err"
stops "a build with an unparsable summary" build
reset; echo 1 >"$t/ctl/$A.build.rc"; { d66 interrupted failed; } >"$t/ctl/$A.build.err"
stops "a build with an interrupted function" build
reset; echo 130 >"$t/ctl/$A.build.rc"; d66 accepted failed >"$t/ctl/$A.build.err"
stops "a build that exited 130" build
reset; echo 2 >"$t/ctl/$A.build.rc"; echo "$runcap" >"$t/ctl/$A.build.err"
stops "a build that exited 2 naming the run cap" build
reset; echo 1 >"$t/ctl/$A.calibrate.rc"; echo "arc calibrate: cannot read the store" >"$t/ctl/$A.calibrate.err"
stops "another calibrate failure" calibrate
reset; echo 1 >"$t/ctl/$A.serve-03.rc"
stops "a serve exit 1" serve-03
check "B4d the stop reason names the failed step" grep -q '"reason": "bike-rental: step [0-9]*-serve-03 exited 1"' "$sw/sweep.json"
check "B4d after a failed serve no variant solve runs" test -z "$(solves $A)" -a -z "$(keys | grep vsolve)"
reset; echo 1 >"$t/ctl/$A.vsolve-03.rc"
stops "a failed variant solve" vsolve-03
check "B4d after a failed variant solve no further one runs" test "$(solves $A)" = "solve-02 solve-03 "
check "B5d a stopped seed's variant solves count in totals.cost (02 and 03, \$0.001 each; fix r2 row 8)" \
  test "$(sj 'doc["totals"]["cost"]["variant_solves"]')" = 0.002000
# fix r3 row 6: a copy of this stopped sweep (nothing finished, so merge accepts both) has the same
# run id prefix; named with the original it would count every ledger line twice
cp -Rp "$sw" "$sw.copy"
rc6=0; env -i PATH="$PATH" HOME="$t/home" TMPDIR="$t/tmp" "$repo/scripts/seed-sweep" report --out "$t/rdup" "$sw" "$sw.copy" >"$t/rdup.out" 2>&1 || rc6=$?
check "B5a a copied sweep directory named with its original is refused by its run id prefix (exit 2, nothing written; fix r3 row 6)" \
  test "$rc6" = 2 -a -n "$(grep -F 'named twice' "$t/rdup.out")" -a ! -e "$t/rdup/summary.json"
reset; echo 1 >"$t/ctl/$A.solve.rc"
stops "a failed seed solve" solve
reset; printf 'no answer here\n' >"$t/ctl/$A.solve.out"
stops "a seed solve without an answer (S said none)" solve

# --- fix r3 row 2 (B3a, B4d): an S answer line that is not lossless is the seed result `golden refused`
for m in backslash cut; do
  reset
  if [[ $m == backslash ]]; then printf 'answer $\\\\boxed{36}$\n' >"$t/ctl/$A.solve.out" # arc solve doubled S's `\`
  else printf 'answer %s\xe2\x80\xa6[cut]\n' "$(head -c 1020 /dev/zero | tr '\0' 7)" >"$t/ctl/$A.solve.out"; fi # arc's cut marker
  live --budget 50 "${seeds[@]}"
  why="$(st $A | cut -d'|' -f2)"
  check "B4d golden refused ($m): $A is 'golden refused' with the reason, never built, $B runs (exit 0)" \
    test "$rc" = 0 -a "$(st $A | cut -d'|' -f1)" = "golden refused" -a "$(st $B)" = "done|" \
    -a -z "$(keys | grep -E "^$A\.(build|show|calibrate|serve|vsolve)")" -a -n "$(called "$A.solve" && echo y)" -a ! -e "$sw/$A/run/inputs/golden.txt"
  case $m in backslash) want='backslash' ;; *) want='cut marker' ;; esac
  check "B4d golden refused ($m): the reason comes from the run record and names it" grep -q "$want" <<<"$why"
  check "B5d golden refused ($m): excluded from every rate (hit rate over $B's 5 match variants), counted beside" \
    test "$(sj 'doc["totals"]["hit_rate"]["den"]')" = 5 -a "$(sj 'doc["totals"]["excluded"]["seeds"]')" = "{'golden refused': 1}" \
    -a "$(sj 'doc["totals"]["excluded"]["variants"]')" = "{'golden refused': 7}"
done

# --- B4e/B4d 1: spend from the ledger and the budget rule ---------------------------------------
# Each seed's worst case is $9.00. With --budget 18.5, seed B runs only if seed A spent at most $9.50.
big() { # LEDGER-LINE-KIND...: seed A's build writes these (reserve + settle 9.6 | release | open)
  case "$1" in
    settled) printf '%s\n%s\n' '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"reserve","reservation_id":"big","run_id":"RUNID","role":"B","model":"m","estimate_micro_usd":9700000}' \
      '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"settle","reservation_id":"big","run_id":"RUNID","role":"B","model":"m","cost_micro_usd":9600000,"by_model":{"m":9600000}}' ;;
    released) printf '%s\n%s\n' '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"reserve","reservation_id":"big","run_id":"RUNID","role":"B","model":"m","estimate_micro_usd":9700000}' \
      '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"release","reservation_id":"big","run_id":"RUNID","role":"B","model":"m","cost_micro_usd":0}' ;;
    open) printf '%s\n' '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"reserve","reservation_id":"big","run_id":"RUNID","role":"B","model":"m","estimate_micro_usd":9600000}' ;;
  esac >"$t/ctl/$A.build.ledger"
}
budget_stop() {
  check "B4d 1 $1: exit 4 before $B, $B not run, $A done" \
    test "$rc" = 4 -a "$(st $A)" = "done|" -a "$(st $B)" = "not run|" -a -z "$(keys | grep "^$B\.")" \
    -a "$(js 'doc["stop"]["exit"]')" = 4 -a -n "$(summary && echo y)"
}
reset; big settled; live --budget 18.5 "${seeds[@]}"
budget_stop "a settled \$9.60 leaves less than \$9.00"
check "B5d a seed that never ran counts its seven variants as excluded" grep -q '"not run": 7' "$sw/summary.json"
check "B4e the spend in sweep.json is the ledger's" test "$(js 'doc["spend"]["usd"]')" = 9.614000
reset; big open; live --budget 18.5 "${seeds[@]}"
budget_stop "an open reservation counts at its estimate"
check "B4e the open reservation is flagged" test "$(js 'doc["spend"]["open"]')" = 1
reset; big released; live --budget 18.5 "${seeds[@]}"
check "B4e a released reservation counts 0: $B runs (exit 0)" test "$rc" = 0 -a "$(st $B)" = "done|"
reset; live --budget 17.99 "${seeds[@]}"
check "B4e control: a readable ledger at --budget 17.99 lets $B run" test "$rc" = 0 -a "$(st $B)" = "done|"
reset; printf '%s\n' 'not json' >"$t/ctl/$A.serve-07.ledger"
live --budget 17.99 "${seeds[@]}"
budget_stop "an unreadable ledger counts seed $A at its worst case"
check "B4e the summary record says the ledger was unreadable" grep -q 'worst case (ledger unreadable' "$sw/sweep.json"
check "B4e the summary carries the runner's worst-case spend" grep -q 'worst case (ledger unreadable' "$sw/summary.md"
for f in badid noid; do # fix r2 row 3: the ledger lines carry the sweep's prefix, whatever the file says
  reset; big settled; : >"$t/ctl/$A.build.$f"
  live --budget 18.5 "${seeds[@]}"
  budget_stop "a build whose run_id file is gone ($f) still counts its settled \$9.60"
  check "B4e $f: the spend is the ledger's" test "$(js 'doc["spend"]["source"]')" = ledger -a "$(js 'doc["spend"]["usd"]')" = 9.614000
done
reset; printf '%s\n' '{"v":1,"ts":"t","kind":"reserve","reservation_id":"x","run_id":"RUNID","role":"S","model":"m","estimate_micro_usd":1}' \
  '{"v":1,"ts":"t","kind":"release","reservation_id":"x","run_id":"RUNID","role":"S","model":"m","cost_micro_usd":0}' >"$t/ctl/$A.serve-07.ledger"
live --budget 17.99 "${seeds[@]}"
budget_stop "a ledger line whose ts is not a timestamp is unreadable: $A at its worst case (fix r2 row 11)"
reset; printf '%s\n' '{"v":true,"ts":"2026-11-27T10:00:00Z","kind":"reserve","reservation_id":"x","run_id":"RUNID","role":"S","model":"m","estimate_micro_usd":1}' >"$t/ctl/$A.serve-07.ledger"
live --budget 17.99 "${seeds[@]}"
budget_stop "a ledger line with v true is unreadable (fix r2 row 11)"
reset; printf '%s\n' '{"v":1,"ts":"2026-11-27T10:00:00","kind":"reserve","reservation_id":"x","run_id":"RUNID","role":"S","model":"m","estimate_micro_usd":1}' \
  '{"v":1,"ts":"2026-11-27T10:00:00","kind":"release","reservation_id":"x","run_id":"RUNID","role":"S","model":"m","cost_micro_usd":0}' >"$t/ctl/$A.serve-07.ledger"
live --budget 17.99 "${seeds[@]}"
budget_stop "a ledger line whose ts has no offset is unreadable, as the guard's jiff Timestamp (fix r3 row 8)"
for f in badid noid; do # fix r3 row 7: per-seed figures by the seed's own run id prefix <tag>-NN-
  reset; big settled; : >"$t/ctl/$A.build.$f"
  live --budget 50 "${seeds[@]}"
  check "B5b per-seed costs by the seed's run id prefix, whatever its run_id files say ($f): $A \$9.614 with its build \$9.60, $B \$0.015 (fix r3 row 7)" \
    test "$rc" = 0 -a "$(sj 'doc["totals"]["cost"]["per_seed"]["bike-rental"]')" = 9.614000 \
    -a "$(sj '[s for s in doc["seeds"] if s["name"] == "bike-rental"][0]["cost"]["build"]')" = 9.600000 \
    -a "$(sj '[s for s in doc["seeds"] if s["name"] == "bike-rental"][0]["cost"]["partial"]')" = False \
    -a "$(sj 'doc["totals"]["cost"]["per_seed"]["coffee-blend"]')" = 0.015000
done
reset; printf '%s' '{"v":1,"ts":"2026-11-27T10:00:00Z","kind":"reserve"' >"$t/ctl/$A.vsolve-05.ledger" # the last ledger write of seed A
live --budget 17.99 "${seeds[@]}"
check "B4e a trailing partial ledger line is ignored: $B runs" test "$(st $B)" = "done|"

# --- fix r2 rows 4, 22, 27: the worst case admitted before a seed is the one that counts -------
held_edit() { # SED-OR-mv: while seed A's build holds, edit (or remove) its source caps.env; unreadable ledger
  reset; : >"$t/ctl/$A.build.hold"; printf '%s\n' 'not json' >"$t/ctl/$A.serve-07.ledger"
  bg_live --budget 17.99 "${seeds[@]}"
  i=0; while [[ ! -s "$t/held.pid" ]] && ((i < 200)); do sleep 0.1; i=$((i + 1)); done
  sw="$t/sw/$((n + 1))"
  if [[ "$1" == mv ]]; then mv "$repo/demo/seeds/$A/caps.env" "$t/caps.away"
  else perl -pi -e "$1" "$repo/demo/seeds/$A/caps.env"; fi
  touch "$t/ctl/release"; src=0; wait "$pid" || src=$?; n=$((n + 1))
  [[ "$1" != mv ]] || mv "$t/caps.away" "$repo/demo/seeds/$A/caps.env"
  git -C "$repo" checkout -q -- "demo/seeds/$A"
}
held_edit 's/^BUILD_CAP_USD=.*/BUILD_CAP_USD=0.1/'
check "B4e a seed's source caps lowered after it started: the fallback still counts its admitted \$9.00 (exit 4)" \
  test "$src" = 4 -a "$(st $B)" = "not run|" -a "$(js 'doc["spend"]["usd"]')" = 9.000000 -a "$(js 'doc["seeds"][0]["worst_case"]')" = 9.00
held_edit mv
check "B4e a started seed's caps.env gone, ledger unreadable: exit 4, record, summary, lock released, stop recorded" \
  test "$src" = 4 -a -n "$(summary && echo y)" -a "$(js 'doc["stop"]["exit"]')" = 4 -a "$(st $A)" = "done|"
# the security MJ1 race: the seed's caps change after the showcase checked DIR, before its snapshot
# (help.hook runs in that window). Fix r3 row 1: the showcase checks the snapshot it uses.
reset; printf '%s\n' "perl -pi -e 's/^SOLVE_CAP_USD=.*/SOLVE_CAP_USD=3/; s/^SERVE_CAP_USD=.*/SERVE_CAP_USD=5/' '$repo/demo/seeds/$A/caps.env'" >"$t/ctl/help.hook"
live --budget 10 "${seeds[@]}"
check "B4c an uncommitted caps raise inside the showcase's window reaches no paid step (exit 1, $A stopped; security MJ1)" \
  test "$rc" = 1 -a -z "$(keys | grep "^$A\.")" -a "$(st $A | cut -d'|' -f1)" = stopped -a "$(st $B)" = "not run|"
git -C "$repo" checkout -q -- "demo/seeds/$A"
# the budget rule uses the worst case admitted at the pre-check, not the source read again later
reset; big settled; printf '%s\n' "perl -pi -e 's/^BUILD_CAP_USD=.*/BUILD_CAP_USD=0.1/' '$repo/demo/seeds/$B/caps.env'" >"$t/ctl/$A.serve-07.hook" # after A's first paid step (D75 b checks the tree there)
live --budget 18.5 "${seeds[@]}"
budget_stop "$B's source caps lowered after the pre-check: its admitted \$9.00 is the figure"
git -C "$repo" checkout -q -- "demo/seeds/$B"

# Codex r2 B1: a seed whose committed caps change while an earlier seed runs does not start
reset; printf '%s\n' "perl -pi -e 's/^BUILD_CAP_USD=.*/BUILD_CAP_USD=10/' '$repo/demo/seeds/$B/caps.env' && git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qam raise" >"$t/ctl/$A.vsolve-05.hook" # A's last paid step
live --budget 50 "${seeds[@]}"
check "B4d 1 a seed whose caps were raised and committed after the pre-check does not start (exit 1)" \
  test "$rc" = 1 -a "$(st $B)" = "not run|" -a -z "$(keys | grep "^$B\.")" -a -n "$(grep -F 'changed since the pre-check' "$sw/sweep.json")"
git -C "$repo" reset -q --hard HEAD~1
# reviewer-tests m1: the same re-read compares the worst case too (E 1 -> 0, caps unchanged)
reset; printf '%s\n' "printf ' ' >>'$repo/demo/seeds/$B/variants/01-same.txt' && git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qam vary" >"$t/ctl/$A.vsolve-05.hook"
live --budget 50 "${seeds[@]}"
check "B4d 1 a seed whose same variant changed after the pre-check (worst case + SOLVE cap, caps unchanged) does not start (exit 1)" \
  test "$rc" = 1 -a "$(st $B)" = "not run|" -a -z "$(keys | grep "^$B\.")" -a -n "$(grep -F 'changed since the pre-check' "$sw/sweep.json")"
git -C "$repo" reset -q --hard HEAD~1

# --- fix r3 row 1: committed changes inside the showcase's own window (after its checks of DIR,
# before its snapshot; help.hook) are judged on the snapshot against what the sweep admitted
commit_hook() { # PERL-EXPR FILE: help.hook edits the seed file and commits it
  printf '%s\n' "perl -pi -e '$1' '$repo/demo/seeds/$A/$2' && git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qam window" >"$t/ctl/help.hook"
}
window() { # WHAT: after the hook and ctl files are set, a live sweep; then the commit is undone
  live --budget 50 "${seeds[@]}"
  check "B4c $1: no paid step of $A, the sweep stops (exit 1, $A stopped, $B not run)" \
    test "$rc" = 1 -a -z "$(keys | grep "^$A\.")" -a "$(st $A | cut -d'|' -f1)" = stopped -a "$(st $B)" = "not run|" \
    -a -n "$(grep -F 'admitted' "$sw/$A/showcase.log")"
  git -C "$repo" reset -q --hard HEAD~1
}
reset; commit_hook 's/^BUILD_CAP_USD=.*/BUILD_CAP_USD=3/' caps.env
window "a committed caps raise in the window (worst \$10.00 above the admitted \$9.00)"
reset; commit_hook 's/$/ /' variants/01-same.txt
window "a committed variant edit in the window (E 1 -> 0: worst \$9.50 above the admitted \$9.00)"
reset; commit_hook 's/^BUILD_CAP_USD=.*/BUILD_CAP_USD=3/' caps.env; echo 1 >"$t/ctl/$A.build.rc"; echo "$runcap" >"$t/ctl/$A.build.err"
window "a committed caps raise in the window, the build set to end 'build failed' (Codex r2-lead 1)"
# within the admitted worst case but other caps: a result is not accepted from caps never admitted
reset; commit_hook 's/^SOLVE_CAP_USD=.*/SOLVE_CAP_USD=0.25/' caps.env; echo 1 >"$t/ctl/$A.build.rc"; echo "$runcap" >"$t/ctl/$A.build.err"
live --budget 50 "${seeds[@]}"
# D75 b: a commit inside the window now moves HEAD from the handed binary's revision, so the showcase
# stops before A's first paid step (before, A's build ran and admitted_caps refused its result)
check "B4d caps lowered and committed in the window: no paid step of $A, a stop (exit 1; HEAD moved, D75 b)" \
  test "$rc" = 1 -a "$(st $A | cut -d'|' -f1)" = stopped -a "$(st $B)" = "not run|" -a -z "$(keys | grep "^$A\.")" \
  -a -n "$(grep -F 'HEAD moved' "$sw/$A/showcase.log")"
git -C "$repo" reset -q --hard HEAD~1

# --- fix r2 row 21: a signal between seeds or after the last one --------------------------------
reset; : >"$t/ctl/$A.vsolve-05.sigparent"
live --budget 50 "${seeds[@]}"
check "B4g a signal as seed $A's last step ends: exit 130, $B not run" test "$rc" = 130 -a "$(st $B)" = "not run|"
check "B4g a signal while seed $A's last step is waited on: $A is stopped, not done (fix r3 row 3)" test "$(st $A)" = "stopped|interrupted (SIGINT)"
reset; : >"$t/ctl/$B.vsolve-05.sigparent"
live --budget 50 "${seeds[@]}"
check "B4g a signal as the last seed's last step ends: exit 130, not 0" test "$rc" = 130 -a "$(js 'doc["stop"]["exit"]')" = 130
check "B4g the last seed, signalled during its last step, is stopped and out of every rate (hit rate over $A's 5; fix r3 row 3)" \
  test "$(st $A)" = "done|" -a "$(st $B)" = "stopped|interrupted (SIGINT)" -a "$(sj 'doc["totals"]["hit_rate"]["den"]')" = 5 \
  -a "$(sj 'doc["totals"]["excluded"]["seeds"]')" = "{'stopped': 1}"

# --- fix r2 row 9: the SIGKILL grace outlasts arc's container cleanup -----------------------------
g="$(sed -n 's/^GRACE = \([0-9][0-9]*\)$/\1/p' "$root/scripts/lib/seed_sweep.py")"
c="$(sed -n 's/^pub(crate) const GRACE: Duration = Duration::from_secs(\([0-9][0-9]*\));$/\1/p' "$root/crates/arc-host/src/container.rs")"
check "B4g the sweep's grace ($g s) is longer than ContainerJobs::stop_all's deadline (GRACE $c s + 5 s)" \
  test -n "$g" -a -n "$c" -a -n "$(grep -F 'checked_add(GRACE + Duration::from_secs(5))' "$root/crates/arc-host/src/container.rs")" \
  -a "${g:-0}" -gt "$((${c:-99} + 5))"

# --- B4f: sweep.json while seed B's build runs --------------------------------------------------
reset; : >"$t/ctl/$B.build.hold"
bg_live --budget 50 "${seeds[@]}"
i=0; while [[ ! -s "$t/held.pid" ]] && ((i < 200)); do sleep 0.1; i=$((i + 1)); done
sw="$t/sw/$((n + 1))"
check "B4f sweep.json mid-sweep: $A done, $B stopped (in progress)" test "$(st $A)" = "done|" -a "$(st $B)" = "stopped|in progress"
touch "$t/ctl/release"
wait "$pid" || true
check "B4f the held sweep then finishes: $B done" test "$(st $B)" = "done|"
n=$((n + 1))

# --- B4g: Ctrl-C -------------------------------------------------------------------------------
for sig in INT TERM; do
  reset; : >"$t/ctl/$A.build.hold"
  big open
  bg_live --budget 50 "${seeds[@]}"
  i=0; while [[ ! -s "$t/held.pgid" ]] && ((i < 200)); do sleep 0.1; i=$((i + 1)); done
  stub="$(cat "$t/held.pid")" pgid="$(cat "$t/held.pgid")"
  sw="$t/sw/$((n + 1))"
  kill -s "$sig" "$pid"
  src=0; wait "$pid" || src=$?
  n=$((n + 1))
  check "B4g SIG$sig: the sweep exits 128+N, $A stopped, $B not run" \
    test "$src" -gt 128 -a "$(st $A)" = "stopped|interrupted (SIG$sig)" -a "$(st $B)" = "not run|"
  check "B4g SIG$sig: no stub arc and nothing of its process group survives" \
    test -n "$stub" -a -n "$pgid" -a -z "$(kill -0 "$stub" 2>/dev/null && echo alive)" -a -z "$(kill -0 -- "-$pgid" 2>/dev/null && echo alive)"
  check "B4g SIG$sig: record and summary written, the showcase's run lock released, the sweep's lock gone" \
    test -n "$(summary && echo y)" -a ! -e "$sw/$A/run/lock"
  check "B4g SIG$sig: the open reservation counts at its estimate" test "$(js 'doc["spend"]["usd"]')" = 9.601000
  check "B4g SIG$sig: totals.cost has the interrupted seed's spend and open reservation (fix r2 row 8)" \
    test "$(sj 'doc["totals"]["cost"]["total"]')" = 9.601000 -a "$(sj 'doc["totals"]["cost"]["open"]')" = 1
  touch "$t/ctl/release"
done

# ===== reviewer-tests additions (PR #251 round 1; fix r2 rows 17-20) =====
# K1: the budget rule before the FIRST seed (B4d 1): a budget below seed A worst case ($9.00)
reset; live --budget 5 "${seeds[@]}"
check "K1 B4d 1 a budget below the first seed worst case: exit 4, nothing run" \
  test "$rc" = 4 -a "$(st $A)" = "not run|" -a -z "$(keys)" -a -n "$(summary && echo y)"
# K2: exactly at the boundary: before seed B, left == worst case ($9.00) -> B runs (spec: "more than")
reset; live --budget 9.015 "${seeds[@]}"
check "K2 B4d 1 worst case equal to what is left is not more than it: $B runs" test "$(st $B)" = "done|"
# K3/K4: a seed whose SOLVE_CAP_USD differs from SERVE_CAP_USD
cp -R "$repo/demo/seeds/$A" "$repo/demo/seeds/cheap-solve"
perl -pi -e "s/^SOLVE_CAP_USD=.*/SOLVE_CAP_USD=0.25/" "$repo/demo/seeds/cheap-solve/caps.env"
commit cheap
out="$("$repo/scripts/seed-sweep" cost "$repo/demo/seeds/cheap-solve")" || true
check "K4 B6a worst case with SOLVE 0.25, SERVE 0.5, E = 1: 0.25 + 2 + 7 x 0.5 + 6 x 0.25 = \$7.25" grep -q "^worst case cheap-solve \$7.25 " <<<"$out"
reset; live --budget 50 "$repo/demo/seeds/cheap-solve"
v="$(logdir "cheap-solve.vsolve-03")"
check "K3 B4c a variant solve runs under SOLVE_CAP_USD (0.25), not SERVE_CAP_USD (0.5)" \
  test -n "$v" -a -n "$(grep -x "ARC_BUDGET_USD=0.25" "$v/env")" -a "$(awk "p{print;exit} \$0==\"--max-cost\"{p=1}" "$v/argv")" = 0.25
# K5: a replay sweep started WITH a key: no variant solve sees it
reset; sweep "ANTHROPIC_API_KEY=$keysent" -- --replay "$t/rp" --out "$t/sw/k5" "${seeds[@]}"
v="$(logdir "$A.vsolve-02")"
check "K5 B4c replay variant solve: the caller key is removed (key unset)" test "$rc" = 0 -a -n "$v" -a -n "$(grep -x "key unset" "$v/env")"
# K6: a zero SOLVE_CAP_USD is refused by the pre-check like a zero SERVE_CAP_USD
cp -R "$repo/demo/seeds/$A" "$repo/demo/seeds/zero-build"
perl -pi -e "s/^SOLVE_CAP_USD=.*/SOLVE_CAP_USD=0/" "$repo/demo/seeds/zero-build/caps.env"
commit zerob
reset; live --budget 50 "${seeds[@]}" "$repo/demo/seeds/zero-build"
check "K6 B4b a seed with SOLVE_CAP_USD=0 is exit 2 before any step" test "$rc" = 2 -a ! -e "$t/log"
git -C "$repo" rm -rqf demo/seeds/zero-build && commit unzerob
# K7: the calibrate refusal text with an exit other than 1 is a stop
reset; echo 2 >"$t/ctl/$A.calibrate.rc"; echo "$cal1" >"$t/ctl/$A.calibrate.err"; : >"$t/ctl/$A.calibrate.out"
live --budget 50 "${seeds[@]}"
check "K7 B4d a calibrate exit 2 naming the non-separating scores stops (exit 1)" test "$rc" = 1 -a "$(st $B)" = "not run|"
# K8: --budget 200 is accepted (at most 200)
reset; live --budget 200 "${seeds[@]}"
check "K8 B4a --budget 200 is accepted (live; Codex r2 m9)" test "$rc" = 0 -a "$(st $A)" = "done|"
# K9: a D66 block without its total line is unparsable: a stop
reset; echo 1 >"$t/ctl/$A.build.rc"; d66 accepted failed | grep -v "^  total:" >"$t/ctl/$A.build.err"
live --budget 50 "${seeds[@]}"
check "K9 B4d a build summary without its total line stops (exit 1)" test "$rc" = 1 -a "$(st $B)" = "not run|"
# K10: sweep.json is rewritten after every variant solve (B4f): hold seed A's vsolve-03
reset; : >"$t/ctl/$A.vsolve-03.hold"
bg_live --budget 50 "${seeds[@]}"
i=0; while [[ ! -s "$t/held.pid" ]] && ((i < 200)); do sleep 0.1; i=$((i + 1)); done
sw="$t/sw/$((n + 1))"
check "K10 B4f sweep.json after variant solve 02, while 03 runs, records it" test "$(st $A)" = "stopped|in progress (variant solves done: 02)"
touch "$t/ctl/release"; wait "$pid" || true; n=$((n + 1))

# --- D75 b: the sweep builds, verifies and hands one binary (M5/15b B5, B6) --------------------
sha_of() { python3 -I -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$1"; }
headrev() { git -C "$repo" rev-parse HEAD; }
clean() { [[ -z "$(git -C "$repo" status --porcelain --untracked-files=all)" ]]; }
stub_sha="$(sha_of "$t/bin/arc")"
selfof() { local d; d="$(logdir "$1")" && [[ -n "$d" ]] && cat "$d/self"; } # the path the call with key $1 ran as
check "D75 b the test repository is clean before the identity tests" clean
reset; sweep "${live_env[@]}" CARGO_BUILD_TARGET=bogus-triple -- --live --budget 50 --out "$t/sw/$((n + 1))" "${seeds[@]}" # run from the caller's directory (not the repository), a build target set
check "B5 a live sweep: exit 0, both seeds done, one cargo build (release, locked, arc-cli, no key)" bash -c \
  '[[ $1 == 0 && $2 == "done|" && $3 == "done|" ]] &&
   [[ "$(head -n 2 "$4")" == "build --release --locked -p arc-cli --target-dir $5/target --message-format=json-render-diagnostics"$'"'"'\n'"'"'"key unset" ]]' \
  _ "$rc" "$(st $A)" "$(st $B)" "$t/cargo.log" "$repo"
check "B5 sweep.json records the identity (HEAD, the copy's SHA-256), head = that revision, dirty false" \
  test "$(js 'doc["arc"]["revision"] + " " + doc["arc"]["sha256"] + " " + doc["head"] + " " + str(doc["dirty"])')" = \
  "$(headrev) $stub_sha $(headrev) False"
check "B5 the sweep's private copy is a regular owner-only file" bash -c '
  [[ -f "$1/arc.bin" && ! -L "$1/arc.bin" ]] && cmp -s "$1/arc.bin" "$2" &&
  python3 -I -c "import os, stat, sys; sys.exit(stat.S_IMODE(os.lstat(sys.argv[1]).st_mode) != 0o700)" "$1/arc.bin"' _ "$sw" "$t/bin/arc"
check "B5 every seed's run.json records the same identity" bash -c '
  for s in "$2" "$3"; do
    [[ "$(python3 -I -c "import json, sys; a = json.load(open(sys.argv[1]))[\"arc\"]; print(a[\"revision\"], a[\"sha256\"])" "$1/$s/run/run.json")" == "$4 $5" ]] || exit 1
  done' _ "$sw" "$A" "$B" "$(headrev)" "$stub_sha"
check "B5 each seed's showcase ran its run's copy of the handed binary (no second build)" bash -c \
  '[[ $1 == "$3/$4/run/arc" && $2 == "$3/$5/run/arc" ]]' _ "$(selfof "$A.build")" "$(selfof "$B.serve-03")" "$sw" "$A" "$B"
check "B5 every variant solve ran the sweep's copy" bash -c \
  '[[ $1 == "$3/arc.bin" && $2 == "$3/arc.bin" ]]' _ "$(selfof "$A.vsolve-02")" "$(selfof "$B.vsolve-05")" "$sw"
check "B5 a live sweep leaves the tree clean" clean
check "B5 the build ran in the repository with CARGO_BUILD_TARGET unset (Codex r1a B2, B3)" grep -qx "cwd $repo target unset" "$t/cargo.log"
last_a="$(solves "$A" | awk '{ print $NF }')" # solve-05: the last variant solve of seed A

# a binary change or a moved HEAD before a paid step stops the sweep (exit 1) before that step
reset; printf '%s\n' "printf '\\n# swapped\\n' >>'$t/sw/$((n + 1))/arc.bin'" >"$t/ctl/$A.serve-07.hook"
live --budget 50 "${seeds[@]}"
check "B5 a swapped sweep copy stops the sweep before the next variant solve (exit 1, SHA-256 named, $B not run)" bash -c \
  '[[ $1 == 1 && $3 == "not run|" ]] && [[ -z "$(grep "vsolve" <<<"$2")" ]] && grep -qF "SHA-256" "$4"' \
  _ "$rc" "$(keys)" "$(st $B)" "$t/out"
reset; printf '%s\n' "printf '\\n# swapped\\n' >>'$t/sw/$((n + 1))/arc.bin'" >"$t/ctl/$A.v$last_a.hook"
live --budget 50 "${seeds[@]}"
check "B5 a binary change between seeds stops the sweep before the next seed (exit 1, no call of $B)" bash -c \
  '[[ $1 == 1 && $3 == "not run|" ]] && [[ -z "$(grep "^$5\\." <<<"$2")" ]] && grep -qF "SHA-256" "$4"' \
  _ "$rc" "$(keys)" "$(st $B)" "$t/out" "$B"
reset; printf '%s\n' "git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m moved" >"$t/ctl/$A.v$last_a.hook"
live --budget 50 "${seeds[@]}"
check "B5 HEAD moved between seeds stops the sweep before the next seed (exit 1, no call of $B)" bash -c \
  '[[ $1 == 1 && $3 == "not run|" ]] && [[ -z "$(grep "^$5\\." <<<"$2")" ]] && grep -qF "HEAD moved" "$4"' \
  _ "$rc" "$(keys)" "$(st $B)" "$t/out" "$B"

# refusals: exit 2 before the sweep directory, no build, no arc call
sweep_refused() { # WHAT MESSAGE -- sweep ARGS (after the live environment)
  local what="$1" msg="$2"; shift 3
  reset; sweep "${live_env[@]}" -- "$@"
  check "B5 live sweep refused: $what (exit 2, nothing created, no build, no arc call)" bash -c \
    '[[ $1 == 2 && ! -e "$2" && ! -e "$3/log" && ! -e "$3/cargo.log" ]] && grep -qF -- "$4" "$5"' _ "$rc" "$sw" "$t" "$msg" "$t/out"
}
sweep_refused "an explicit --arc" "--arc is replay-only" -- --live --budget 50 --arc "$t/bin/arc" --out "$t/sw/$((n + 1))" "${seeds[@]}"
echo x >"$repo/notes.txt"
sweep_refused "an untracked file" "modified, staged or untracked" -- --live --budget 50 --out "$t/sw/$((n + 1))" "${seeds[@]}"
rm "$repo/notes.txt"
sweep_refused "a sweep directory inside the tracked tree" "inside the tracked tree" -- --live --budget 50 --out "$repo/demo/sw-x" "${seeds[@]}"
reset; touch "$t/ctl/cargo-fail"; live --budget 50 "${seeds[@]}"
check "B5 a failed build stops the sweep (exit 1, named, no arc call)" bash -c \
  '[[ $1 == 1 && ! -e "$2/log" ]] && grep -qF "release build" "$3"' _ "$rc" "$t" "$t/out"
reset; printf '%s\n' "git -C '$repo' -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -q --allow-empty -m during-build" >"$t/ctl/cargo.hook"
live --budget 50 "${seeds[@]}"
check "B5 a commit during the build stops the sweep (exit 1, binary of unknown revision, no arc call, no identity)" bash -c \
  '[[ $1 == 1 && ! -e "$2/log" && $4 == False ]] && grep -qF "binary of unknown revision" "$3"' _ "$rc" "$t" "$t/out" "$(js '"arc" in doc')"
reset; sweep "${live_env[@]}" -- --live --budget 50 --out "$repo/runs/sw-in" "${seeds[@]}"
check "B5 a sweep directory under an ignored path (runs/) is allowed and leaves the tree clean" bash -c \
  '[[ $1 == 0 ]] && [[ -z "$(git -C "$2" status --porcelain --untracked-files=all)" ]]' _ "$rc" "$repo"

# --- M5/15b fix r2 ----------------------------------------------------------------------------
# row 14 (tests m6): an edit (not a commit) during the build stops the sweep
reset; printf '%s\n' "echo x >'$repo/during.txt'" >"$t/ctl/cargo.hook"
live --budget 50 "${seeds[@]}"
check "r2 an edit during the build stops the sweep (exit 1, binary of unknown revision, no arc call)" bash -c \
  '[[ $1 == 1 && ! -e "$2/log" ]] && grep -qF "binary of unknown revision" "$3"' _ "$rc" "$t" "$t/out"
rm -f "$repo/during.txt"
# row 2 (Codex B2): a build.target build next to a stale target/release/arc: the reported binary is used
reset; mkdir -p "$repo/target/release"; { cat "$t/bin/arc"; printf '\n# an older build\n'; } >"$repo/target/release/arc"
touch "$t/ctl/cargo-triple"
live --budget 50 "${seeds[@]}"
check "r2 a build.target build: the sweep copies and records the binary cargo reported, not a stale one" bash -c \
  '[[ $1 == 0 ]] && cmp -s "$2/arc.bin" "$3"' _ "$rc" "$sw" "$t/bin/arc" &&
  check "r2 ... and records its identity" test "$(js 'doc["arc"]["sha256"]')" = "$stub_sha"
rm -rf "$repo/target/aarch64-test-triple" "$repo/target/release/arc"
# row 5 (security m3): the build's environment is an allowlist
reset; sweep "${live_env[@]}" RUSTFLAGS=-Cbad RUSTC_WRAPPER=/bin/echo CARGO_PROFILE_RELEASE_LTO=off CARGO_TARGET_DIR="$t/x" \
  CARGO_ENCODED_RUSTFLAGS=-Cbad -- --live --budget 50 --out "$t/sw/$((n + 1))" "${seeds[@]}"
check "r2 the sweep's build environment is an allowlist (PATH, HOME, TMPDIR here; no RUSTFLAGS, CARGO_*, key)" bash -c \
  '[[ $1 == 0 ]] && [[ "$(sed "s/=.*//" "$2" | grep -vxE "PWD|OLDPWD|SHLVL|_" | tr "\n" " ")" == "HOME PATH TMPDIR " ]]' _ "$rc" "$t/cargo.env"
# row 5 (Codex M1): an assume-unchanged or skip-worktree file refuses the sweep
for flag in assume-unchanged skip-worktree; do
  git -C "$repo" update-index --"$flag" -- "demo/seeds/$A/query.txt"
  sweep_refused "a tracked file marked $flag" "assume-unchanged or skip-worktree" -- --live --budget 50 --out "$t/sw/$((n + 1))" "${seeds[@]}"
  git -C "$repo" update-index --no-"$flag" -- "demo/seeds/$A/query.txt"
done
# row 6 (Codex M2): a FIFO swapped in for the sweep's copy stops the sweep at once
# fix r3 row 10 (tests n1, Codex r2 minor 1): under a watchdog, so a blocking open fails the case
# instead of hanging the suite. On the deadline the FIFO is opened read-write (a reader stuck in
# open() then goes on) and only the PID this test started is ever killed, never by name.
live_watched() { # SECS FIFO, then live's arguments; sets rc, n, sw and late (1: the deadline passed)
  local secs="$1" fifo="$2" p i=0; shift 2
  late=0
  bg_live "$@"; p=$pid # Codex r3 #4: the sweep itself, not a wrapper subshell
  while kill -0 "$p" 2>/dev/null && ((i < secs * 10)); do sleep 0.1; i=$((i + 1)); done
  if kill -0 "$p" 2>/dev/null; then
    late=1
    if [[ -p "$fifo" ]]; then exec 5<>"$fifo"; exec 5>&-; fi
    i=0; while kill -0 "$p" 2>/dev/null && ((i < 50)); do sleep 0.1; i=$((i + 1)); done
    kill "$p" 2>/dev/null || true # SIGTERM: the sweep stops its own children and writes its record
    i=0; while kill -0 "$p" 2>/dev/null && ((i < 100)); do sleep 0.1; i=$((i + 1)); done
    kill -KILL "$p" 2>/dev/null || true
  fi
  rc=0; wait "$p" 2>/dev/null || rc=$?
  n=$((n + 1)); sw="$t/sw/$n"
}
reset; printf '%s\n' "rm -f '$t/sw/$((n + 1))/arc.bin'; mkfifo '$t/sw/$((n + 1))/arc.bin'" >"$t/ctl/$A.serve-07.hook"
live_watched 20 "$t/sw/$((n + 1))/arc.bin" --budget 50 "${seeds[@]}"
check "r2 a FIFO in place of the sweep's copy stops it before the next variant solve (exit 1, within 20 s, $B not run)" bash -c \
  '[[ $1 == 1 && $2 == 0 && $4 == "not run|" ]] && [[ -z "$(grep "vsolve" <<<"$3")" ]] && grep -qF "SHA-256" "$5"' \
  _ "$rc" "$late" "$(keys)" "$(st $B)" "$t/out"
# fix r3 row 2 (Codex r2 M2): a new name that git would read as pathspec magic is a plain name,
# so `demo/:(top)runs/probe` is inside the tracked tree (not the ignored runs/probe)
reset; sweep "${live_env[@]}" -- --live --budget 50 --out "$repo/demo/:(top)runs/probe" "${seeds[@]}"
check "r3 a sweep directory whose first new name is git pathspec magic is refused (exit 2, nothing created, no build)" bash -c \
  '[[ $1 == 2 && ! -e "$2/demo/:(top)runs" && ! -e "$3/log" && ! -e "$3/cargo.log" ]] && grep -qF "inside the tracked tree" "$4"' \
  _ "$rc" "$repo" "$t" "$t/out"
(cd "$repo/demo" && env -i PATH="$t/cbin:$PATH" HOME="$t/home" TMPDIR="$t/tmp" "${live_env[@]}" \
  "$repo/scripts/seed-sweep" --live --budget 50 --out ':(top)runs/probe2' "${seeds[@]}" >"$t/out" 2>&1) && rc=0 || rc=$?
check "r3 ... and so is the relative form from demo/ (exit 2, nothing created, no build)" bash -c \
  '[[ $1 == 2 && ! -e "$2/demo/:(top)runs" && ! -e "$3/cargo.log" ]] && grep -qF "inside the tracked tree" "$4"' \
  _ "$rc" "$repo" "$t" "$t/out"
# fix r3 row 5 (Codex r2 M4): a cargo message nested too deeply before the artifact: skipped, the
# artifact after it used (no RecursionError past the sweep's stop handling)
reset; touch "$t/ctl/cargo-deep"
live --budget 50 "${seeds[@]}"
check "r3 a deeply nested cargo output line before the artifact: the sweep uses the artifact (exit 0, identity recorded)" bash -c \
  '[[ $1 == 0 ]] && cmp -s "$2/arc.bin" "$3" && ! grep -q Traceback "$4"' _ "$rc" "$sw" "$t/bin/arc" "$t/out" &&
  check "r3 ... and records its identity" test "$(js 'doc["arc"]["sha256"]')" = "$stub_sha"
# Codex r3 #1: an object line that does not decode could hide a second arc record: the sweep stops
reset; touch "$t/ctl/cargo-deep-object"
live --budget 50 "${seeds[@]}"
check "r3 a deeply nested cargo object line: the sweep stops before any arc call (exit 1, no identity, stop recorded)" bash -c \
  '[[ $1 == 1 && ! -e "$2/log" && $4 == False ]] && grep -qF "no single arc executable" "$3" && ! grep -q Traceback "$3"' \
  _ "$rc" "$t" "$t/out" "$(js '"arc" in doc')" &&
  check "r3 ... sweep.json records the stop" test "$(js 'doc["stop"]["exit"]')" = 1
# row 15 (tests m7): a sweep directory inside the repository typed in another case (a case-insensitive
# filesystem) is refused like the exact path
upper="$(dirname "$repo")/$(basename "$repo" | tr '[:lower:]' '[:upper:]')"
if [[ "$upper" != "$repo" && -d "$upper" ]]; then
  sweep_refused "a sweep directory inside the tracked tree, typed in another case" "inside the tracked tree" -- \
    --live --budget 50 --out "$upper/demo/sw-case" "${seeds[@]}"
  check "r2 nothing was created in the tree for the case-variant path" test ! -e "$repo/demo/sw-case"
else
  ok "r2 case-variant sweep directory: skipped (case-sensitive filesystem)"
fi

# B6: a replay sweep is unchanged: any --arc, no build, a dirty tree allowed, no identity
reset; echo x >"$repo/notes.txt"
sweep -- --replay "$t/rp" --out "$t/sw/b6" "${seeds[@]}"
sw="$t/sw/b6"
check "B6 replay sweep runs --arc on a dirty tree: no build, no copy, no identity" bash -c \
  '[[ $1 == 0 && $2 == "$4/bin/arc" && $3 == "$4/bin/arc" ]] && [[ ! -e "$4/cargo.log" && ! -e "$5/arc.bin" && ! -e "$5/$6/run/arc" ]]' \
  _ "$rc" "$(selfof "$A.build")" "$(selfof "$A.vsolve-02")" "$t" "$sw" "$A"
check "B6 replay sweep.json has no arc field" test "$(js '"arc" in doc')" = False
rm "$repo/notes.txt"

# fix r3 row 8 (reviewer-tests m3, Codex r2 m8): a sweep lock that cannot be removed is a non-zero exit
reset; printf '%s\n' "mkdir -p '$t/sw/$((n + 1))/lock/stray'" >"$t/ctl/help.hook"
live --budget 50 "${seeds[@]}"
check "B4f a sweep lock it cannot remove: exit 1 (not 0), named, both seeds done" \
  test "$rc" = 1 -a -n "$(grep -F 'cannot remove' "$t/out")" -a "$(st $A)" = "done|" -a "$(st $B)" = "done|"
rm -rf "$sw/lock"

echo
if ((fails)); then echo "$fails failed"; exit 1; fi
echo "all passed"
