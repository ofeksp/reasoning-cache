#!/usr/bin/env bash
# gate-weight: 60
# Tests for the gate's phase timings (slice tooling/03, B1) and its script-test pool (B6, B7):
# fake script tests in a throwaway repo, run by a copy of scripts/gate with a stub toolchain.
# Its own HOME, TMPDIR and XDG_CACHE_HOME; no real build runs.
# Run: scripts/tests/gate-script-pool.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
pids=()
cleanup() {
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done; wait 2>/dev/null || true
  rm -rf "$t"
}
trap cleanup EXIT
unset CI CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS RUSTFLAGS STUB_FAIL
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 MARKS="$t/marks"
# The slot's job cap the pool is clamped to: high enough for every bound used below, on any host.
export CARGO_BUILD_JOBS=16
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$MARKS"

# Stub toolchain. STUB_FAIL=<word>: the cargo call whose arguments contain <word> fails.
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
[[ "${1:-}" == -V ]] && echo "cargo 0.0.0 (stub)"
[[ -n "${STUB_FAIL:-}" && "$*" == *"$STUB_FAIL"* ]] && { echo "stub cargo: failing $*" >&2; exit 3; }
# STUB_HOLD=1: `cargo nextest` marks nextest.held and waits (at most 30 s) for nextest.release.
if [[ -n "${STUB_HOLD:-}" && "${1:-}" == nextest ]]; then
  : >"$MARKS/nextest.held"; i=0
  while [[ ! -e "$MARKS/nextest.release" && -d "$MARKS" ]] && ((i++ < 600)); do sleep 0.05; done
fi
exit 0
EOF
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
for b in cargo-machete cargo-deny gitleaks zig; do cp "$t/bin/cargo-nextest" "$t/bin/$b"; done
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
waitfile() { local i=0; while [[ ! -e "$1" ]]; do sleep 0.05; i=$((i + 1)); ((i < 600)) || return 1; done; }
alive() { kill -0 "$1" 2>/dev/null; }
# running <pid>: alive and not a zombie (a killed process may wait a moment to be reaped).
running() { local s; s="$(ps -o stat= -p "$1" 2>/dev/null)" && [[ -n "$s" && "$s" != Z* ]]; }
# group_members <pgid>: the live (non-zombie) processes in process group <pgid>.
group_members() { ps -A -o pid=,pgid=,stat=,command= | awk -v g="$1" '$2 == g && $3 !~ /^Z/'; }
# group_gone <pgid> <seconds>: 0 once no process of <pgid> is left, 1 after <seconds>.
group_gone() {
  local i=0
  while [[ -n "$(group_members "$1")" ]]; do sleep 0.1; i=$((i + 1)); ((i < $2 * 10)) || return 1; done
}

# mkrepo <name>: a throwaway repo with the real gate and lib; prints its path. Fake script tests
# go into <repo>/scripts/tests afterwards (fake <repo> <name> <body>).
mkrepo() {
  local r="$t/$1"
  mkdir -p "$r/scripts/tests"
  cp "$here/../gate" "$r/scripts/gate"
  cp -R "$here/../lib" "$r/scripts/lib"
  git init -q "$r"
  printf 'target/\n' >"$r/.gitignore"
  printf '%s\n' "$r"
}
# fake <repo> <file> <body>: a script test (bash) whose body runs after a common prologue that
# records its start, its pid (= its process group) and the process-group-unset GIT_DIR.
fake() {
  local f="$1/scripts/tests/$2"
  {
    echo '#!/usr/bin/env bash'
    echo "# fake test $2"
    printf '%s\n' "${4:-}"
    echo 'name="$(basename "$0")"'
    echo 'echo "$$" >"$MARKS/$name.pid"; echo "start $name" >>"$MARKS/order"'
    echo 'echo "GIT_DIR=${GIT_DIR-unset}" >"$MARKS/$name.env"'
    printf '%s\n' "$3"
  } >"$f"
  chmod +x "$f"
}
commit() { (cd "$1" && git add -A && git -c user.name=t -c user.email=t@t.invalid commit -qm x); }
# gate <repo> <out> [env...]: run `scripts/gate test` in <repo>; sets $rc.
gate() {
  local r="$1" out="$2"; shift 2
  set +e; (cd "$r" && exec env "$@" scripts/gate test) >"$out" 2>&1 </dev/null; rc=$?; set -e
}
strip() { sed $'s/\x1b\\[[0-9;]*m//g' "$1"; }

# --- B1: phase timings, passing run ------------------------------------------------------------
r="$(mkrepo b1)"
fake "$r" one.test.sh 'exit 0'
commit "$r"
gate "$r" "$t/b1.out"
strip "$t/b1.out" >"$t/b1.txt"
[[ $rc == 0 ]] || bad "B1: the passing fake gate failed (exit $rc)" "$t/b1.txt"
missing=""
for p in rustfmt clippy machete "tests (excluding e2e)" doctests "script tests"; do
  grep -Eq "^\[gate:test\] [0-9]+\.[0-9]s  $(printf '%s' "$p" | sed 's/[()]/\\&/g')" "$t/b1.txt" || missing+=" [$p]"
done
[[ -z "$missing" ]] && ok "B1: each phase prints its duration when it ends" || bad "B1: no duration line for:$missing" "$t/b1.txt"
summary="$(awk '/^\[gate:test\] phase times/ { f = 1 } f' "$t/b1.txt")"
grep -q "slowest first (total [0-9]*\.[0-9]s)" <<<"$summary" && grep -q "  [0-9]*\.[0-9]s  tests (excluding e2e)" <<<"$summary" &&
  grep -q "  [0-9]*\.[0-9]s  script tests" <<<"$summary" && ok "B1: a summary of the phases follows at the end" ||
  bad "B1: no summary" "$t/b1.txt"
# Sorted by duration, slowest first.
sorted="$(sed -n 's/^  \([0-9]*\.[0-9]\)s  .*/\1/p' <<<"$summary")"
[[ -n "$sorted" && "$sorted" == "$(sort -rn <<<"$sorted")" ]] && ok "B1: the summary is sorted slowest first" ||
  bad "B1: summary not sorted: $(tr '\n' ' ' <<<"$sorted")"
[[ "$(tail -n 1 "$t/b1.txt")" != *FAILED* ]] && ! grep -q "FAILED" <<<"$summary" && ok "B1: a passing run marks no phase failed" ||
  bad "B1: a passing run shows FAILED" "$t/b1.txt"

# --- B1: failing run: the summary goes up to the failed phase ----------------------------------
gate "$r" "$t/b1f.out" STUB_FAIL=nextest
strip "$t/b1f.out" >"$t/b1f.txt"
summary="$(awk '/^\[gate:test\] phase times/ { f = 1 } f' "$t/b1f.txt")"
[[ $rc != 0 ]] && grep -q "up to the failure" <<<"$summary" && grep -q "tests (excluding e2e).*FAILED" <<<"$summary" &&
  grep -q "  [0-9]*\.[0-9]s  clippy" <<<"$summary" && ! grep -q "doctests\|script tests" <<<"$summary" &&
  ok "B1: a failing run prints the summary up to the failed phase, marked" || bad "B1: failing summary (exit $rc)" "$t/b1f.txt"

# --- B6: bounded pool, long tests first, failures named, others' output not printed -----------
r="$(mkrepo pool)"
rm -f "$MARKS/order"; mkdir -p "$MARKS/running"
# Each test marks itself running, counts the running tests at start and after a pause, and
# records the larger count.
body='touch "$MARKS/running/$name"; n1=$(ls "$MARKS/running" | wc -l); sleep 0.6
n2=$(ls "$MARKS/running" | wc -l); echo $(( n1 > n2 ? n1 : n2 )) >>"$MARKS/concurrency"; rm -f "$MARKS/running/$name"'
for i in 1 2 3 4 5 6 7; do fake "$r" "short$i.test.sh" "$body"; done
fake "$r" zlong.test.sh "$body" '# gate-weight: 90'
fake "$r" noisy.test.sh "echo passing-noise; $body"
commit "$r"
gate "$r" "$t/pool.out" GATE_SCRIPT_JOBS=3
strip "$t/pool.out" >"$t/pool.txt"
max="$(sort -n "$MARKS/concurrency" | tail -n 1)"
[[ $rc == 0 && "$(wc -l <"$MARKS/concurrency" | tr -d ' ')" == 9 ]] || bad "B6: pool run (exit $rc)" "$t/pool.txt"
[[ "$max" == 3 ]] && ok "B6: the pool runs tests concurrently, never more than its bound (max seen $max of 3)" ||
  bad "B6: max concurrency $max, bound 3" "$MARKS/concurrency"
rm -f "$MARKS/order"
gate "$r" "$t/pool1.out" GATE_SCRIPT_JOBS=1
[[ $rc == 0 && "$(head -n 1 "$MARKS/order")" == "start zlong.test.sh" ]] && ok "B6: the longest test (gate-weight) starts first" ||
  bad "B6: start order (exit $rc)" "$MARKS/order" "$t/pool1.out"
! grep -q passing-noise "$t/pool.txt" && ok "B6: a passing test's output is not printed" || bad "B6: output printed" "$t/pool.txt"
grep -q "GIT_DIR=unset" "$MARKS/short1.test.sh.env" && ok "B6: tests run with the GIT_DIR family unset" ||
  bad "B6: GIT_DIR reached the test" "$MARKS/short1.test.sh.env"

# Bound derived from the slot's job cap: CARGO_BUILD_JOBS=2, no GATE_SCRIPT_JOBS.
: >"$MARKS/concurrency"
gate "$r" "$t/pool2.out" CARGO_BUILD_JOBS=2
max="$(sort -n "$MARKS/concurrency" | tail -n 1)"
[[ $rc == 0 && "$max" == 2 ]] && ok "B6: the bound defaults to the slot's job cap (CARGO_BUILD_JOBS=2: max $max)" ||
  bad "B6: job-cap bound, exit $rc, max $max" "$t/pool2.out"
# The GIT_DIR family set by the caller (as under a git hook) does not reach the tests.
gate "$r" "$t/pool3.out" GATE_SCRIPT_JOBS=9 GIT_DIR="$r/.git" GIT_WORK_TREE="$r"
[[ $rc == 0 ]] && grep -q "GIT_DIR=unset" "$MARKS/short2.test.sh.env" &&
  ok "B6: a GIT_DIR exported by the caller is unset for each test" || bad "B6: GIT_DIR exported (exit $rc)" "$t/pool3.out" "$MARKS/short2.test.sh.env"
# GATE_SCRIPT_JOBS above the slot's job cap is clamped to the cap.
: >"$MARKS/concurrency"
gate "$r" "$t/pool4.out" CARGO_BUILD_JOBS=1 GATE_SCRIPT_JOBS=3
max="$(sort -n "$MARKS/concurrency" | tail -n 1)"
[[ $rc == 0 && "$max" == 1 ]] && ok "B6: GATE_SCRIPT_JOBS=3 with a job cap of 1 runs one test at a time" ||
  bad "B6: clamp, exit $rc, max $max" "$t/pool4.out"
for v in 0 x -1; do
  gate "$r" "$t/bad.out" GATE_SCRIPT_JOBS="$v"
  [[ $rc == 64 ]] || bad "B6: GATE_SCRIPT_JOBS=$v exit $rc (want 64)" "$t/bad.out"
done

fake "$r" broken.test.sh 'echo FIRST-LINE-OF-BROKEN; for i in $(seq 1 40); do echo "filler $i"; done
echo secret-noise-of-broken; echo "FAIL something"; exit 1'
commit "$r"
gate "$r" "$t/fail.out" GATE_SCRIPT_JOBS=3
strip "$t/fail.out" >"$t/fail.txt"
outfile="$r/target/gate-script-tests/broken.test.sh.out"
[[ $rc != 0 ]] && grep -q "FAILED: scripts/tests/broken.test.sh" "$t/fail.txt" && grep -qF "$outfile" "$t/fail.txt" &&
  grep -q "secret-noise-of-broken" "$outfile" && ok "B6: a failing test fails the phase, named, pointing to its output" ||
  bad "B6: failing test (exit $rc)" "$t/fail.txt"
! grep -q passing-noise "$t/fail.txt" && ok "B6: the other tests' output is not printed on a failure" || bad "B6: others' output printed" "$t/fail.txt"
grep -q "  | secret-noise-of-broken" "$t/fail.txt" && ok "B6: the failing test's last lines are shown" || bad "B6: no tail of the failing output" "$t/fail.txt"
grep -q "script tests.*FAILED" "$t/fail.txt" && ok "B1: the failed phase is the script-test phase" || bad "B1: phase not marked" "$t/fail.txt"
# GATE_SCRIPT_FAILED_DIR (gate-pr: next to its log): the whole failing output is kept there and named.
gate "$r" "$t/kept.out" GATE_SCRIPT_JOBS=3 GATE_SCRIPT_FAILED_DIR="$t/kept"
strip "$t/kept.out" >"$t/kept.txt"
rm -rf "$r/target"
[[ $rc != 0 ]] && grep -qF "its output: $t/kept/broken.test.sh.out" "$t/kept.txt" && grep -q FIRST-LINE-OF-BROKEN "$t/kept/broken.test.sh.out" &&
  ok "B6: with GATE_SCRIPT_FAILED_DIR the whole failing output survives the target and is the path named" ||
  bad "B6: kept output (exit $rc)" "$t/kept.txt"
rm "$r/scripts/tests/broken.test.sh"; commit "$r"

# --- r4: nothing gate-pr / merge-pr / a hook exports reaches a script test; the job cap does ----
r="$(mkrepo hostile)"
fake "$r" envdump.test.sh 'env | grep -E "^(GATE_|MERGE_PR_|PRE_COMMIT_|PRE_PUSH_|CARGO_INCREMENTAL=|CARGO_TARGET_DIR=|CARGO_BUILD_TARGET_DIR=|CARGO_BUILD_BUILD_DIR=)" >"$MARKS/leaked-env" || true
echo "jobs=${CARGO_BUILD_JOBS-unset}" >"$MARKS/jobs-env"'
commit "$r"
gate "$r" "$t/hostile.out" GATE_SCRIPT_FAILED_DIR="$t/hostile-failed" GATE_NO_STAMP=1 GATE_PR_TARGET_DIR="$t/hostile-pr" \
  GATE_PR_NO_COMMENT=1 MERGE_PR_UPDATE_AUTH="$t/hostile-auth" MERGE_PR_UPDATE_TRIES=1 MERGE_PR_HEAD_WAIT=1 \
  PRE_COMMIT_TO_REF=0000 PRE_PUSH_LS_REMOTE_TIMEOUT=1 CARGO_INCREMENTAL=1 CARGO_TARGET_DIR="$t/hostile-target" \
  CARGO_BUILD_TARGET_DIR="$t/hostile-target" CARGO_BUILD_BUILD_DIR="$t/hostile-target" CARGO_BUILD_JOBS=3
[[ $rc == 0 && ! -s "$MARKS/leaked-env" && "$(cat "$MARKS/jobs-env")" == "jobs=3" ]] &&
  ok "r4: the gate's, gate-pr's, merge-pr's and the hook's variables do not reach a script test; the job cap does" ||
  bad "r4: leaked into a script test (exit $rc)" "$MARKS/leaked-env" "$MARKS/jobs-env" "$t/hostile.out"

# --- B6: split tests (A14 reruns) are jobs of the same pool --------------------------------------
r="$(mkrepo split)"
rm -f "$MARKS/order"
fake "$r" a.test.sh 'exit 0'
fake "$r" b.test.sh 'exit 0'
fake "$r" outer.test.sh '
if [[ "${1:-}" == --gate-jobs ]]; then
  printf "%s\t--controls\n" "$0"
  for f in "$(dirname "$0")"/*.test.sh; do [[ "$f" -ef "$0" ]] || printf "%s\t--case\t%s\n" "$f" "$f"; done
  exit 0
fi
echo "job $* pid $$ parent $PPID" >>"$MARKS/split"' '# gate-jobs: split'
commit "$r"
gate "$r" "$t/split.out" GATE_SCRIPT_JOBS=4
strip "$t/split.out" >"$t/split.txt"
[[ $rc == 0 ]] && grep -q "^job --controls " "$MARKS/split" && grep -q "^job --case .*/a.test.sh " "$MARKS/split" &&
  grep -q "^job --case .*/b.test.sh " "$MARKS/split" && [[ "$(wc -l <"$MARKS/split" | tr -d ' ')" == 3 ]] &&
  ok "B6: a split test runs as one job per case (controls + one per test), not as one nested run" ||
  bad "B6: split jobs (exit $rc)" "$MARKS/split" "$t/split.txt"
[[ "$(grep -c "^start a.test.sh" "$MARKS/order")" == 1 ]] && ok "B6: the split test's cases do not replace the normal runs" ||
  bad "B6: a.test.sh normal run" "$MARKS/order"
# M5/09b B1: a split test that also says `# gate-jobs: covers` replaces the normal run of each
# test it lists a job for (that job runs it); a test it does not list still runs on its own.
r="$(mkrepo covers)"
rm -f "$MARKS/order" "$MARKS/split"
fake "$r" a.test.sh 'exit 0'
fake "$r" b.test.sh 'exit 0'
fake "$r" outer.test.sh '
if [[ "${1:-}" == --gate-jobs ]]; then
  printf "%s\t--controls\n" "$0"
  printf "%s\t--case\t%s\n" "$(dirname "$0")/a.test.sh" "$(dirname "$0")/a.test.sh"
  exit 0
fi
echo "job $*" >>"$MARKS/split"' '# gate-jobs: split
# gate-jobs: covers'
commit "$r"
gate "$r" "$t/covers.out" GATE_SCRIPT_JOBS=4
[[ $rc == 0 ]] && grep -q "^job --case .*/a.test.sh$" "$MARKS/split" && ! grep -q "^start a.test.sh" "$MARKS/order" &&
  [[ "$(grep -c "^start b.test.sh" "$MARKS/order")" == 1 ]] &&
  ok "B1: a covering split test's case replaces the covered test's normal run; an unlisted test runs once on its own" ||
  bad "B1: covers (exit $rc)" "$MARKS/order" "$MARKS/split" "$t/covers.out"
# The real git-env-isolation in the pool: its control cases are caught, and a leaky test is too.
r="$(mkrepo a14)"
cp "$here/git-env-isolation.test.sh" "$r/scripts/tests/"
printf '#!/usr/bin/env bash\n. "$(dirname "$0")/lib/env-reset.sh" && gate_env_reset || exit 1\nexit 0\n' >"$r/scripts/test-gate-linux"
chmod +x "$r/scripts/test-gate-linux"
# The env reset first: git-env-isolation requires it of every case (M5/09b B1).
reset_hdr='set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1'
fake "$r" clean.test.sh 'exit 0' "$reset_hdr"
commit "$r"
gate "$r" "$t/a14.out" GATE_SCRIPT_JOBS=4
[[ $rc == 0 ]] && grep -q "ok   control: leak-hook.test.sh is caught" "$r/target/gate-script-tests/"*controls*.out &&
  grep -q "ok   control: leak-worktree.test.sh is caught" "$r/target/gate-script-tests/"*controls*.out &&
  ok "A14: git-env-isolation's two control cases are caught when run through the pool" ||
  bad "A14: controls (exit $rc)" "$t/a14.out" "$r/target/gate-script-tests/"*controls*.out
# M5/09b B1: each script test runs once, inside its isolation case (under the hostile
# environment), and that job's output holds the test's own output.
[[ "$(grep -c "^start clean.test.sh" "$MARKS/order")" == 1 ]] &&
  grep -q "^--- output of clean.test.sh (run with the hostile environment)" "$r/target/gate-script-tests/"*tests_clean.test.sh.out &&
  grep -q "^ok   clean.test.sh passes" "$r/target/gate-script-tests/"*tests_clean.test.sh.out &&
  ok "B1: a new script test runs once, in its isolation case under the hostile environment" ||
  bad "B1: clean.test.sh runs $(grep -c "^start clean.test.sh" "$MARKS/order") times" "$MARKS/clean.test.sh.env" "$t/a14.out"
fake "$r" noisy.test.sh 'echo "noisy-own-output"; echo "FAIL noisy-check"; exit 1' "$reset_hdr"
commit "$r"
gate "$r" "$t/a14n.out" GATE_SCRIPT_JOBS=4
[[ $rc != 0 ]] && strip "$t/a14n.out" | grep -q "FAILED: .*git-env-isolation.test.sh --case .*noisy.test.sh" &&
  grep -q "noisy-own-output" "$r/target/gate-script-tests/"*tests_noisy.test.sh.out &&
  ok "B1: a failing test fails its isolation job, and the job's output holds the test's whole output" ||
  bad "B1: noisy (exit $rc)" "$t/a14n.out" "$r/target/gate-script-tests/"*tests_noisy.test.sh.out
rm "$r/scripts/tests/noisy.test.sh"; commit "$r"
# Codex r1 (09b): a test that would pass only with the hostile GIT_DIR set cannot hide behind the
# single hostile run: it does not reset first, so its case fails, naming why.
fake "$r" needsgitdir.test.sh '[[ -n "${GIT_DIR:-}" ]]'
commit "$r"
gate "$r" "$t/a14g.out" GATE_SCRIPT_JOBS=4
[[ $rc != 0 ]] && strip "$t/a14g.out" | grep -q "FAILED: .*git-env-isolation.test.sh --case .*needsgitdir.test.sh" &&
  grep -q "needsgitdir.test.sh does not reset the environment first" "$r/target/gate-script-tests/"*tests_needsgitdir.test.sh.out &&
  ok "B1: a test without the env reset first fails its isolation case, named (it could depend on the hostile variables)" ||
  bad "B1: needsgitdir (exit $rc)" "$t/a14g.out" "$r/target/gate-script-tests/"*tests_needsgitdir.test.sh.out
rm "$r/scripts/tests/needsgitdir.test.sh"; commit "$r"
# reviewer-tests r1 M1: the reset must be the first command, not just present: a test that reads a
# hostile variable before it would pass only under the hostile environment.
fake "$r" latereset.test.sh 'exit 0' 'set -euo pipefail
[[ "${GATE_MIN_FREE_GB:-}" == 99999 ]] || exit 1
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1'
commit "$r"
gate "$r" "$t/a14l.out" GATE_SCRIPT_JOBS=4
[[ $rc != 0 ]] && grep -q "latereset.test.sh does not reset the environment first" "$r/target/gate-script-tests/"*tests_latereset.test.sh.out &&
  ok "B1: a test that reads a hostile variable before its env reset fails its isolation case" ||
  bad "B1: latereset (exit $rc)" "$t/a14l.out" "$r/target/gate-script-tests/"*tests_latereset.test.sh.out
rm "$r/scripts/tests/latereset.test.sh"; commit "$r"
# A fixture's own isolation case dir: where its stdout (the case's <name>.out) is.
case_dir='o="$(readlink "/proc/$$/fd/1" 2>/dev/null || lsof -a -p $$ -d 1 -Fn 2>/dev/null | sed -n "s/^n//p")"; d="$(dirname "$o")"'
# Codex 8 (r1): with the reset first, a write into the sentinel still fails, for that reason. The
# test finds its own case's sentinel next to its output file.
fake "$r" sneaky.test.sh "$case_dir"'
printf x >>"$d/sentinel/.git/config"; exit 0' "$reset_hdr"
commit "$r"
gate "$r" "$t/a14b.out" GATE_SCRIPT_JOBS=4
[[ $rc != 0 ]] && strip "$t/a14b.out" | grep -q "FAILED: .*git-env-isolation.test.sh --case .*sneaky.test.sh" &&
  grep -q "sneaky.test.sh changed the sentinel repo" "$r/target/gate-script-tests/"*tests_sneaky.test.sh.out &&
  ok "A14: a test that writes into the sentinel repo fails its own A14 job, named, for that reason" ||
  bad "A14: sneaky (exit $rc)" "$t/a14b.out" "$r/target/gate-script-tests/"*tests_sneaky.test.sh.out
rm "$r/scripts/tests/sneaky.test.sh"; commit "$r"
# R1 / Codex 1 (r1): the isolation case is the test's only run, so it runs the file by its path: a
# passing test committed without its execute bit fails the gate, as its documented command would.
fake "$r" noexec.test.sh 'exit 0' "$reset_hdr"
chmod 644 "$r/scripts/tests/noexec.test.sh"; commit "$r"
gate "$r" "$t/a14x.out" GATE_SCRIPT_JOBS=4
[[ $rc != 0 ]] && strip "$t/a14x.out" | grep -q "FAILED: .*git-env-isolation.test.sh --case .*noexec.test.sh" &&
  grep -q "cannot run .*noexec.test.sh" "$r/target/gate-script-tests/"*tests_noexec.test.sh.out &&
  ok "B1: a test without its execute bit fails its isolation case (run by path)" ||
  bad "B1: noexec (exit $rc)" "$t/a14x.out" "$r/target/gate-script-tests/"*tests_noexec.test.sh.out
rm "$r/scripts/tests/noexec.test.sh"; commit "$r"
# Codex 2 (r1): a child left by a covered test is judged at the test's own exit, not after the
# case's post-test snapshot: a git wrapper makes that snapshot wait 2 s, past the child's 1 s.
mkdir -p "$t/slowgit"
cat >"$t/slowgit/git" <<EOF
#!/bin/sh
# git -C <case dir>/sentinel ...: the first call after the test made its marker waits 2 s.
if [ "\$1" = -C ] && [ -e "\${2%/sentinel}/lingers.done" ]; then rm -f "\${2%/sentinel}/lingers.done"; : >"\$MARKS/slowsnap"; sleep 2; fi
exec "$(command -v git)" "\$@"
EOF
chmod +x "$t/slowgit/git"
fake "$r" lingers.test.sh "$case_dir"'
(exec sleep 1) >/dev/null 2>&1 </dev/null &
: >"$d/lingers.done"; exit 0' "$reset_hdr"
commit "$r"
gate "$r" "$t/a14s.out" GATE_SCRIPT_JOBS=4 PATH="$t/slowgit:$PATH"
[[ $rc != 0 ]] && strip "$t/a14s.out" | grep -q "FAILED: .*git-env-isolation.test.sh --case .*lingers.test.sh" &&
  grep -q "left processes behind" "$r/target/gate-script-tests/"*tests_lingers.test.sh.out &&
  [[ -e "$MARKS/slowsnap" ]] &&
  ok "B7: a covered test's one-second child fails its case even when the post-test snapshot is slow" ||
  bad "B7: lingers (exit $rc; snapshot delayed: $([[ -e "$MARKS/slowsnap" ]] && echo yes || echo no))" "$t/a14s.out" "$r/target/gate-script-tests/"*tests_lingers.test.sh.out
rm "$r/scripts/tests/lingers.test.sh"; commit "$r"

# --- B7: a test that leaves a process behind fails, naming it; nothing of it is left ------------
r="$(mkrepo leak)"
fake "$r" leaky.test.sh '(exec sleep 30) >/dev/null 2>&1 </dev/null &
echo $! >"$MARKS/leaky-child.pid"; exit 0'
commit "$r"
gate "$r" "$t/leak.out" GATE_SCRIPT_JOBS=2
pg="$(cat "$MARKS/leaky.test.sh.pid")"
[[ $rc != 0 ]] && grep -q "FAILED: scripts/tests/leaky.test.sh" "$t/leak.out" &&
  grep -q "left processes behind" "$r/target/gate-script-tests/leaky.test.sh.out" &&
  grep -q "sleep 30" "$r/target/gate-script-tests/leaky.test.sh.out" &&
  ok "B7: a passing test that leaves a process behind fails, naming it" || bad "B7: leaky (exit $rc)" "$t/leak.out" "$r/target/gate-script-tests/leaky.test.sh.out"
[[ -z "$(group_members "$pg")" ]] && ! running "$(cat "$MARKS/leaky-child.pid")" &&
  ok "B7: right after the gate, nothing of the leaky test's process group is left" || bad "B7: left: $(group_members "$pg")"

# A child that ends a second after its passing test is a leftover too (judged at once, not after
# a grace period).
r="$(mkrepo leak1s)"
fake "$r" brief.test.sh '(exec sleep 1) >/dev/null 2>&1 </dev/null &
exit 0'
commit "$r"
gate "$r" "$t/leak1.out" GATE_SCRIPT_JOBS=2
[[ $rc != 0 ]] && grep -q "FAILED: scripts/tests/brief.test.sh" "$t/leak1.out" && grep -q "sleep 1" "$r/target/gate-script-tests/brief.test.sh.out" &&
  ok "B7: a passing test that leaves a one-second child fails, naming it" || bad "B7: 1 s leftover (exit $rc)" "$t/leak1.out" "$r/target/gate-script-tests/brief.test.sh.out"
# run-in-group with a ps that fails: the test fails and its group is still stopped.
mkdir -p "$t/badps"; printf '#!/bin/sh
exit 1
' >"$t/badps/ps"; chmod +x "$t/badps/ps"
set +e
PATH="$t/badps:$PATH" perl "$here/../lib/run-in-group" $$ 1 bash -c '(exec sleep 30) </dev/null >/dev/null 2>&1 & echo $! >"$MARKS/badps-child.pid"; exit 0' >"$t/badps.out" 2>&1
rc=$?; set -e
sleep 0.2
[[ $rc != 0 ]] && grep -q "cannot read the process table" "$t/badps.out" && ! running "$(cat "$MARKS/badps-child.pid")" &&
  ok "B7: when ps fails, the test fails and its group is stopped anyway" || bad "B7: failing ps (exit $rc)" "$t/badps.out"
# M5/09b r3 (Codex r2 #3): a TERM that reaches run-in-group after its child is in its own group
# but before the handlers are installed still stops that group. A copy with a barrier right after
# the parent's setpgid holds the supervisor in that window while the TERM arrives.
barrier='{ my $m; open($m, ">", "$ENV{MARKS}/rig.barrier") and close $m; my $i = 0; sleep 0.05 while !-e "$ENV{MARKS}/rig.release" && $i++ < 200; }'
if awk -v b="$barrier" '{ print } $0 == "setpgid($pid, $pid);" { print b; n++ } END { exit n != 1 }' "$here/../lib/run-in-group" >"$t/rig-barrier"; then
  rm -f "$MARKS/rig.barrier" "$MARKS/rig.release" "$MARKS/rig-child.pid"
  perl "$t/rig-barrier" 0 1 bash -c 'echo $$ >"$MARKS/rig-child.tmp" && mv "$MARKS/rig-child.tmp" "$MARKS/rig-child.pid" && exec sleep 30' >"$t/rig.out" 2>&1 &
  rig=$!; pids+=("$rig")
  rigchild=""
  if waitfile "$MARKS/rig.barrier" && waitfile "$MARKS/rig-child.pid"; then rigchild="$(cat "$MARKS/rig-child.pid")"; fi
  # Only a positive pid goes to the cleanup's kill -9 (0 would signal this test's own group).
  if [[ "$rigchild" =~ ^[1-9][0-9]*$ ]]; then
    pids+=("$rigchild")
    kill -TERM "$rig" || true; sleep 0.3; touch "$MARKS/rig.release"
    set +e; wait "$rig"; rc=$?; set -e
    sleep 0.2
    [[ $rc == 143 ]] && ! running "$rigchild" && grep -q "got SIGTERM" "$t/rig.out" &&
      ok "B7: a TERM between the child's setpgid and the handlers still stops the child's group" ||
      bad "B7: early TERM (exit $rc, child $rigchild running: $(running "$rigchild" && echo yes || echo no))" "$t/rig.out"
  else
    touch "$MARKS/rig.release"
    bad "B7: barrier copy never reached its window (child pid '$rigchild')" "$t/rig.out"
  fi
else
  bad "B7: run-in-group has no single 'setpgid(\$pid, \$pid);' line for the barrier copy"
fi

# --- B6: the slot holder (an enclosing gate / gate-pr) dies mid-phase: no new script test ------
r="$(mkrepo slotholder)"
rm -f "$MARKS/release" "$MARKS/second.test.sh.pid"
fake "$r" first.test.sh 'i=0; while [ ! -e "$MARKS/release" ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done' '# gate-weight: 99'
fake "$r" second.test.sh 'exit 0'
commit "$r"
slotdir="$(mkdir -p "$XDG_CACHE_HOME/reasoning-cache/gate-slots" && cd "$XDG_CACHE_HOME/reasoning-cache/gate-slots" && pwd -P)"
(exec sleep 120) & holder=$!; pids+=("$holder")
(cd "$r" && exec env GATE_SCRIPT_JOBS=1 GATE_SLOT_HELD="$slotdir" GATE_SLOT_OWNER="$holder" scripts/gate test) >"$t/sh.out" 2>&1 </dev/null &
gpid=$!; pids+=("$gpid")
waitfile "$MARKS/first.test.sh.pid" || bad "B6: first never started" "$t/sh.out"
kill -9 "$holder"; wait "$holder" 2>/dev/null || true
touch "$MARKS/release"
set +e; wait "$gpid"; rc=$?; set -e
[[ $rc != 0 && ! -e "$MARKS/second.test.sh.pid" ]] && ok "B6: a dead slot holder: the pool starts no new script test" ||
  bad "B6: slot holder dead, exit $rc, second started: $([[ -e "$MARKS/second.test.sh.pid" ]] && echo yes || echo no)" "$t/sh.out"
# The slot holder dies during a phase that then passes: that phase is not marked FAILED.
rm -f "$MARKS/nextest.held" "$MARKS/nextest.release"
(exec sleep 120) & holder=$!; pids+=("$holder")
(cd "$r" && exec env STUB_HOLD=1 GATE_SLOT_HELD="$slotdir" GATE_SLOT_OWNER="$holder" scripts/gate test) >"$t/lost.out" 2>&1 </dev/null &
gpid=$!; pids+=("$gpid")
waitfile "$MARKS/nextest.held" || bad "B1: nextest never held" "$t/lost.out"
kill -9 "$holder"; wait "$holder" 2>/dev/null || true
touch "$MARKS/nextest.release"
set +e; wait "$gpid"; rc=$?; set -e
strip "$t/lost.out" >"$t/lost.txt"
[[ $rc != 0 ]] && grep -q "slot holder" "$t/lost.txt" && ! grep -q "FAILED" "$t/lost.txt" &&
  grep -Eq "^  [0-9]+\.[0-9]s  tests \(excluding e2e\)$" "$t/lost.txt" &&
  ok "B1: a slot lost during a phase that passes: that phase is not marked FAILED" || bad "B1: lost slot (exit $rc)" "$t/lost.txt"

# --- B6: the pool itself starts nothing once its gate (owner pid) is gone ----------------------
r="$(mkrepo deadowner)"
fake "$r" never.test.sh 'exit 0'
commit "$r"
(exec sleep 0) & dead=$!; wait "$dead"
set +e
(cd "$r" && . scripts/lib/gate-lib.sh && . scripts/lib/script-pool.sh &&
  gate_script_pool 2 "$t/deadowner-out" "$dead" <<<"$(gate_script_jobs scripts/tests/never.test.sh)") >"$t/deadowner.out" 2>&1
rc=$?; set -e
[[ $rc != 0 && ! -e "$MARKS/never.test.sh.pid" && ! -e "$t/deadowner-out/never.test.sh.out" ]] && grep -q "gone" "$t/deadowner.out" &&
  ok "B6: with its gate dead, the pool starts no script test" || bad "B6: dead owner (exit $rc)" "$t/deadowner.out"

# --- B6/B7: kill -9 of the gate: the running test's group is stopped, no new test starts -------
r="$(mkrepo kill)"
rm -f "$MARKS/order" "$MARKS/release" "$MARKS/second.test.sh.pid"
# hold: waits for $MARKS/release (ends by itself when $MARKS is gone or after 30 s), with a child.
fake "$r" hold.test.sh '(i=0; while [ ! -e "$MARKS/release" ] && [ -d "$MARKS" ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done) &
echo $! >"$MARKS/hold-child.pid"
i=0; while [ ! -e "$MARKS/release" ] && [ -d "$MARKS" ] && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done' '# gate-weight: 99'
fake "$r" second.test.sh 'exit 0'
commit "$r"
(cd "$r" && exec env GATE_SCRIPT_JOBS=1 scripts/gate test) >"$t/kill.out" 2>&1 </dev/null &
gpid=$!; pids+=("$gpid")
waitfile "$MARKS/hold-child.pid" || bad "B7: the holding test never started" "$t/kill.out"
pg="$(cat "$MARKS/hold.test.sh.pid")"
kill -9 "$gpid"; wait "$gpid" 2>/dev/null || true
group_gone "$pg" 5 && ! running "$pg" && ! running "$(cat "$MARKS/hold-child.pid")" && ok "B7: kill -9 of the gate stops its running test's process group within seconds" ||
  bad "B7: left after kill -9: $(group_members "$pg")"
sleep 1.5
[[ ! -e "$MARKS/second.test.sh.pid" ]] && ok "B6: a killed gate starts no new script test" || bad "B6: a test started after the gate died" "$MARKS/order"

# kill -9 of the gate's whole process group (the pool's supervisors too): the test's own stubs
# end by themselves within their deadline (here: as soon as their directory is gone).
rm -f "$MARKS/order" "$MARKS/hold-child.pid" "$MARKS/hold.test.sh.pid"
perl -e 'setpgrp(0, 0); exec @ARGV' bash -c "cd '$r' && GATE_SCRIPT_JOBS=1 exec scripts/gate test" >"$t/kill2.out" 2>&1 </dev/null &
gpid=$!; pids+=("$gpid")
waitfile "$MARKS/hold-child.pid" || bad "B7: the holding test never started (group kill)" "$t/kill2.out"
pg="$(cat "$MARKS/hold.test.sh.pid")"
kill -9 -- "-$gpid"; wait "$gpid" 2>/dev/null || true
mv "$MARKS" "$MARKS.gone"
group_gone "$pg" 5 && ! running "$pg" && ! running "$(cat "$MARKS.gone/hold-child.pid")" && ok "B7: after kill -9 of the whole gate, a waiting stub ends once its directory is gone" ||
  bad "B7: left after a group kill: $(group_members "$pg")"
mv "$MARKS.gone" "$MARKS"

exit "$fail"
