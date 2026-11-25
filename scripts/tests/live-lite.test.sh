#!/usr/bin/env bash
# gate-weight: 15
# Tests for scripts/live-lite (slice M5/04b, D64): key handling (A1), the allowlisted environment
# and pinned home (A9), the clean-tree rule (A9), the run through `scripts/gate live lite` (A2),
# the $10 monthly cap over marked runs (A4), the lock (A5), the lease check (A6) and the exit
# codes (A7). The wrapper runs in a throwaway repo with a fake `.env`, a stub lease script, stub
# cargo/dscl/getent on PATH and the real gate; the ledger read-out is the real
# `arc-live-lite-spend` (built once below), reading a temp ledger under a temp pinned home.
# Never the real `.env`, never the network, nothing is sent.
# Run: scripts/tests/live-lite.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd -P)"

# The real read-out, built with the caller's toolchain and cargo home before HOME changes.
(cd "$root" && cargo build -q --offline --locked -p arc-llm --bin arc-live-lite-spend) ||
  { echo "FAIL cannot build arc-live-lite-spend"; exit 1; }
tdir="$(cd "$root" && cargo metadata -q --offline --format-version 1 --no-deps | jq -r .target_directory)"
readout="$tdir/debug/arc-live-lite-spend"
[[ -x "$readout" ]] || { echo "FAIL no read-out binary at $readout"; exit 1; }

t="$(cd "$(mktemp -d)" && pwd -P)"
# Background children this test started and has not reaped yet; `reap` drops a pid from the list
# as soon as it is reaped, so cleanup never signals a reused pid (CLAUDE.md, Processes).
pids=()
reap() {
  local p keep=()
  kill -9 "$1" 2>/dev/null || true; wait "$1" 2>/dev/null || true
  for p in ${pids[@]+"${pids[@]}"}; do [[ "$p" == "$1" ]] || keep+=("$p"); done
  pids=(${keep[@]+"${keep[@]}"})
}
cleanup() {
  local p; for p in ${pids[@]+"${pids[@]}"}; do reap "$p"; done
  chmod -R u+rwx "$t" 2>/dev/null || true; rm -rf "$t"
}
trap cleanup EXIT
unset CI CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS RUSTFLAGS
unset ARC_LIVE ARC_BUDGET_USD ANTHROPIC_API_KEY ARC_RUN_ID ARC_MONTHLY_BUDGET_USD XDG_STATE_HOME XDG_CACHE_HOME
pinned="$t/home"   # what the user database says
export HOME="$pinned" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
mkdir -p -m 700 "$pinned" "$t/fresh" "$t/tmp" "$t/bin" "$t/log"
sentinel="SENTINEL-KEY-live-lite-91d3"

repo="$t/repo"
if [[ "$(uname -s)" == Darwin ]]; then ledger="$pinned/Library/Application Support/reasoning-cache/ledger.jsonl"
else ledger="$pinned/.local/state/reasoning-cache/ledger.jsonl"; fi
lockfile="$pinned/.cache/reasoning-cache/live-lite.lock"

# --- stubs (paths baked in: the wrapper passes no test variables to its children). Stub cargo:
#   build    the read-out build; fails with $t/build-fail; dirties the tree with $t/build-dirty
#   run      the read-out: the real binary (prints `abc` with $t/readout-bogus); after the paid run
#            it probes the wrapper's lock, and corrupts the ledger first with $t/corrupt-after
#   nextest  the paid run: records argv, environment and `ps`, probes the lock, charges a marked
#            $0.001990 reservation to the ledger, exits with $t/run-rc (default 0)
cat >"$t/cargo.in" <<'EOF'
#!/usr/bin/env bash
probe() { perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or exit 2; exit(flock($f, LOCK_EX | LOCK_NB) ? 0 : 1)' "@LOCK@"; echo $?; }
printf '%s\n' "$*" >>"@T@/log/cargo.argv"
case "${1:-}" in
  build)
    env >"@T@/log/build.env"
    [[ -e "@T@/build-dirty" ]] && echo sneaky >"@REPO@/sneaky"
    [[ -e "@T@/build-fail" ]] && exit 101
    exit 0 ;;
  run)
    env >"@T@/log/readout.env"
    if [[ -e "@T@/log/run.argv" ]]; then
      probe >"@T@/log/lock-during-readout"
      if [[ -e "@T@/corrupt-after" ]]; then printf 'not json\n' >"@LEDGER@"; chmod 600 "@LEDGER@"; fi
    fi
    [[ -e "@T@/readout-bogus" ]] && { echo abc; exit 0; }
    exec "@READOUT@" ;;
  nextest)
    env >"@T@/log/run.env"; printf '%s\n' "$*" >"@T@/log/run.argv"
    ps -A -o args= >"@T@/log/ps.txt" 2>/dev/null || true
    probe >"@T@/log/lock-during-run"
    mkdir -p -m 700 "$(dirname "@LEDGER@")"
    printf '{"v":1,"ts":"2099-12-01T00:00:00Z","kind":"reserve","reservation_id":"stub-%s-%s","run_id":"live-lite-20991201T000000Z-%s","role":"S","model":"claude-haiku-5-5","estimate_micro_usd":1990}\n' "$$" "$RANDOM" "$$" >>"@LEDGER@"
    chmod 600 "@LEDGER@"
    echo "stub live-lite report"
    exit "$(cat "@T@/run-rc" 2>/dev/null || echo 0)" ;;
  -V) echo "cargo 0.0.0 (stub)" ;;
esac
exit 0
EOF
sed -e "s|@T@|$t|g" -e "s|@LEDGER@|$ledger|g" -e "s|@READOUT@|$readout|g" -e "s|@LOCK@|$lockfile|g" \
  -e "s|@REPO@|$repo|g" "$t/cargo.in" >"$t/bin/cargo"
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
printf '#!/bin/sh\necho "NFSHomeDirectory: %s"\n' "$pinned" >"$t/bin/dscl"
printf '#!/bin/sh\necho "u:*:%s:%s::%s:/bin/sh"\n' "$(id -u)" "$(id -g)" "$pinned" >"$t/bin/getent"
printf '#!/bin/sh\n: >"%s/marker-ran"\n' "$t" >"$t/bin/marker"
printf ': >"%s/marker-ran"\nset -x\n' "$t" >"$t/bashenv"
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

# --- the throwaway repo: the wrapper, the real gate, a stub lease script, origin/main = HEAD
mkdir -p "$repo/scripts"
cp "$here/../live-lite" "$here/../gate" "$repo/scripts/"
cp -R "$here/../lib" "$repo/scripts/lib"
cat >"$repo/scripts/manager-lease" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" >>"$t/log/lease"
exit "\$(cat "$t/lease-rc" 2>/dev/null || echo 0)"
EOF
chmod +x "$repo/scripts/manager-lease"
printf '.env\ntarget/\n' >"$repo/.gitignore"
echo tracked >"$repo/file"
git -C "$repo" init -q
git -C "$repo" add -A
git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qm init
git -C "$repo" update-ref refs/remotes/origin/main HEAD
wrapper="$repo/scripts/live-lite"

good_env() {
  printf '# a comment\n\nOTHER_DOTENV_VAR=other-value\nX=$(touch %s/dotenv-marker)\nY=`touch %s/dotenv-marker`\nANTHROPIC_API_KEY=%s\n' \
    "$t" "$t" "$sentinel" >"$repo/.env"
}
good_env

# A reservation dated in a later month counts toward this month for the guard (D18), so a far
# future date is "this month" at any wall-clock time and a far past one is an earlier month; the
# month boundary itself is proven in Rust with an injected clock (budget::tests).
FUTURE="2099-12-01T00:00:00Z" PAST="2020-01-15T00:00:00Z"
reserve() { # id run ts estimate
  printf '{"v":1,"ts":"%s","kind":"reserve","reservation_id":"%s","run_id":"%s","role":"S","model":"claude-haiku-5-5","estimate_micro_usd":%s}' "$3" "$1" "$2" "$4"
}
set_ledger() { # line...: a 0600 ledger of these lines, each with its newline
  mkdir -p -m 700 "$(dirname "$ledger")"
  rm -f "$ledger"; printf '%s\n' "$@" >"$ledger"; chmod 600 "$ledger"
}
no_ledger() { rm -f "$ledger"; }
lstart() { { LC_ALL=C TZ=UTC ps -o lstart= -p "$1" 2>/dev/null || true; } | sed 's/^ *//; s/ *$//'; }
# hold_lock: a perl process holds the wrapper's lock (pid in $lp); no record written.
hold_lock() {
  mkdir -p "$(dirname "$lockfile")"; rm -f "$lockfile.raw"
  perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
    open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 60' "$lockfile" &
  lp=$!; pids+=("$lp")
  local i=0; while [[ ! -e "$lockfile.raw" ]] && ((i++ < 600)); do sleep 0.05; done
}
record() { printf 'pid=%s\nproc_start=%s\nworktree=y\n' "$1" "$2" >"$lockfile"; }

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
# go <name> [env assignments...] [-- command...]: run the wrapper (or the command) with a fresh
# log; exit in $rc, combined output in $t/<name>.out.
go() {
  local name="${1//\//_}"; shift
  rm -rf "$t/log" "$t/marker-ran" "$t/dotenv-marker"; mkdir -p "$t/log"
  local -a envs=() cmd=("$wrapper")
  while (($#)); do
    if [[ "$1" == -- ]]; then shift; cmd=("$@"); break; fi
    envs+=("$1"); shift
  done
  set +e; env ${envs[@]+"${envs[@]}"} "${cmd[@]}" >"$t/$name.out" 2>&1; rc=$?; set -e
  out="$t/$name.out"
}
ran() { [[ -s "$t/log/run.argv" ]]; }
built() { grep -q '^build ' "$t/log/cargo.argv" 2>/dev/null; }
no_key_in_output() { ! grep -q "$sentinel" "$out"; }
envval() { sed -n "s/^$2=//p" "$t/log/$1.env" | head -n 1; }
has_var() { grep -q "^$2=" "$t/log/$1.env"; }
want_live_line="nextest run -p arc-build --all-features --locked --no-tests=fail --run-ignored only -E binary(=e2e_live_lite) --no-capture --retries 0"

# ============ A7 usage: --help is 0, any other argument 64; nothing else happens
go help -- "$wrapper" --help
[[ $rc == 0 ]] && grep -q "Exit codes" "$out" && grep -q "ANTHROPIC_API_KEY" "$out" && [[ ! -e "$t/log/lease" ]] &&
  ok "--help: exit 0, prints the header, no lease check" || bad "--help: exit $rc" "$out"
for args in "x" "--help x" "-h" "''" "--help --help" "lite"; do
  eval "set -- $args"
  go usage -- "$wrapper" "$@"
  [[ $rc == 64 && ! -e "$t/log/lease" && ! -e "$t/log/cargo.argv" ]] && no_key_in_output &&
    ok "args $args: exit 64, nothing run" || bad "args $args: exit $rc" "$out"
done

# ============ A2, A1, A9: a passing run, from a caller environment full of hazards
no_ledger
hostile=(
  ANTHROPIC_API_KEY=caller-key ARC_LIVE=0 ARC_BUDGET_USD=5 ARC_MONTHLY_BUDGET_USD=1000
  ARC_LEDGER_LOCK_TIMEOUT_SECS=0 ARC_RUN_ID=live-lite-caller OTHER_DOTENV_VAR=caller
  RUSTC_WRAPPER="$t/bin/marker" RUSTC_WORKSPACE_WRAPPER="$t/bin/marker"
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="$t/bin/marker"
  CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER="$t/bin/marker" CARGO_TARGET_DIR="$t/elsewhere"
  CARGO_BUILD_RUSTC_WRAPPER="$t/bin/marker" CARGO_HOME="$t/cargo-home" RUSTUP_HOME="$t/rustup"
  RUSTUP_TOOLCHAIN=bogus NEXTEST_PROFILE=bogus RUSTFLAGS=--bogus
  LD_PRELOAD="$t/bin/marker" DYLD_INSERT_LIBRARIES="$t/bin/marker" BASH_ENV="$t/bashenv"
  ENV="$t/bashenv" XDG_STATE_HOME="$pinned/.local/state" XDG_CACHE_HOME="$t/xdg-cache"
  XDG_CONFIG_HOME="$t/xdg-config" XDG_DATA_HOME="$t/xdg-data"
)
go pass "${hostile[@]}" TERM=dumb LANG=C GATE_SLOT_WAIT=5
[[ $rc == 0 ]] && ran && [[ "$(cat "$t/log/run.argv")" == "$want_live_line" ]] &&
  ok "passing run: exit 0, the gate's live-lite cargo line" || bad "passing run: exit $rc" "$out" "$t/log/run.argv"
grep -q 'live-lite spend \$0.000000 of \$10.000000; \$10.000000 remains' "$out" &&
  grep -q 'live-lite spend \$0.001990 of \$10.000000; \$9.998010 remains' "$out" &&
  ok "spend line before the run, and after it with the run's charge" || bad "spend lines" "$out"
grep -q "stub live-lite report" "$out" && ok "the run's report is printed as is" || bad "no report" "$out"
[[ "$(cat "$t/log/lock-during-run")" == 1 && "$(cat "$t/log/lock-during-readout")" == 1 ]] &&
  ok "the lock is held during the run and the post-run read-out" ||
  bad "lock during run: $(cat "$t/log/lock-during-run" 2>/dev/null), read-out: $(cat "$t/log/lock-during-readout" 2>/dev/null)"
[[ "$(envval run ANTHROPIC_API_KEY)" == "$sentinel" && "$(envval run ARC_LIVE)" == 1 &&
  "$(envval run ARC_BUDGET_USD)" == 0.25 ]] &&
  ok "the run sees the .env key, ARC_LIVE=1, ARC_BUDGET_USD=0.25 (caller values ignored)" ||
  bad "the run's key/opt-in/cap" "$t/log/run.env"
[[ "$(envval run HOME)" == "$pinned" && "$(envval run USER)" == "$(id -un)" ]] &&
  ok "the run's HOME is the pinned home, USER from id" || bad "HOME/USER of the run" "$t/log/run.env"
[[ "$(envval run TERM)" == dumb && "$(envval run LANG)" == C && "$(envval run GATE_SLOT_WAIT)" == 5 ]] &&
  ok "allowlisted TERM, LANG, GATE_SLOT_WAIT pass" || bad "allowlisted variables" "$t/log/run.env"
leaked=""
for f in build readout run; do
  for v in OTHER_DOTENV_VAR X Y ARC_MONTHLY_BUDGET_USD ARC_LEDGER_LOCK_TIMEOUT_SECS ARC_RUN_ID \
    RUSTC_WRAPPER RUSTC_WORKSPACE_WRAPPER CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER \
    CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER CARGO_TARGET_DIR CARGO_BUILD_RUSTC_WRAPPER CARGO_HOME \
    RUSTUP_HOME RUSTUP_TOOLCHAIN NEXTEST_PROFILE RUSTFLAGS LD_PRELOAD DYLD_INSERT_LIBRARIES BASH_ENV \
    ENV SHELLOPTS BASHOPTS XDG_STATE_HOME XDG_CACHE_HOME XDG_CONFIG_HOME XDG_DATA_HOME; do
    if has_var "$f" "$v"; then leaked+=" $f:$v"; fi
  done
done
[[ -z "$leaked" ]] && ok "no caller hazard or other .env variable reaches the build, read-out or run" ||
  bad "leaked:$leaked"
seen=""
for f in build readout; do
  if has_var "$f" ANTHROPIC_API_KEY || has_var "$f" ARC_LIVE || grep -q "$sentinel" "$t/log/$f.env"; then seen+=" $f"; fi
done
[[ -z "$seen" ]] && ok "the read-out build and read-out never see the key or ARC_LIVE" || bad "the key reached:$seen"
[[ ! -e "$t/marker-ran" && ! -e "$t/dotenv-marker" ]] &&
  ok "no marker program ran; .env's \$(...) and backticks had no effect" || bad "a marker ran"
[[ "$(cat "$t/log/lease")" == check ]] && ok "lease: called once, with check" || bad "lease args" "$t/log/lease"
no_key_in_output && ok "the key is not in the output" || bad "the key is in the output" "$out"
! grep -q "$sentinel" "$t/log/cargo.argv" "$t/log/ps.txt" && ok "the key is in no argument list (stubs, ps during the run)" ||
  bad "the key is in an argument list" "$t/log/cargo.argv"
! grep -rqs "$sentinel" "$pinned" "$t/tmp" && ok "no file under the pinned home or TMPDIR holds the key" ||
  bad "a file holds the key"

# ============ A1, A7: tracing and BASH_ENV never show the key; `bash scripts/live-lite` refuses
go xtrace SHELLOPTS=xtrace BASH_ENV="$t/bashenv"
[[ $rc == 0 ]] && no_key_in_output && ok "SHELLOPTS=xtrace and a set -x BASH_ENV: exit 0, no key" ||
  bad "xtrace: exit $rc or the key shown" "$out"
go bashx -- bash -x "$wrapper"
[[ $rc == 64 && ! -e "$t/log/lease" ]] && no_key_in_output && grep -q 'run scripts/live-lite directly' "$out" &&
  ok "bash -x scripts/live-lite: exit 64 before anything runs" || bad "bash -x: exit $rc" "$out"
go bashplain -- bash "$wrapper"
[[ $rc == 64 && ! -e "$t/log/lease" ]] && ok "bash scripts/live-lite: exit 64" || bad "bash: exit $rc" "$out"
printf 'builtin() { :; }\nexit() { :; }\nunset() { :; }\nprintf() { :; }\nexport -f builtin exit unset printf\n' >"$t/funcs"
go bashfuncs -- bash -c ". '$t/funcs'; exec bash '$wrapper'"
[[ $rc != 0 && ! -e "$t/log/lease" && ! -e "$t/log/cargo.argv" ]] && no_key_in_output &&
  ok "bash scripts/live-lite with exported builtin/exit/unset/printf functions: stops (exit $rc), nothing runs" ||
  bad "exported functions: exit $rc" "$out"

# ============ A2, A7: the run's exit code, also when the post-run read-out fails
for pair in "3:1" "1:1" "7:1" "64:1" "101:1" "75:75"; do
  echo "${pair%%:*}" >"$t/run-rc"
  go "runrc${pair%%:*}"
  [[ $rc == "${pair##*:}" ]] && no_key_in_output && grep -q 'remains' "$out" &&
    ok "run exit ${pair%%:*} -> wrapper exit ${pair##*:}, no key, spend line after" ||
    bad "run exit ${pair%%:*}: wrapper exit $rc" "$out"
done
for want in 0 1; do
  echo "$want" >"$t/run-rc"; : >"$t/corrupt-after"; no_ledger
  go "after-$want"
  [[ $rc == "$want" ]] && grep -q 'could not be read after the run' "$out" &&
    ok "post-run read-out fails: line printed, run exit $want kept" || bad "post-run read-out (run $want): exit $rc" "$out"
done
rm -f "$t/run-rc" "$t/corrupt-after"; no_ledger

# ============ A2: the gate's own slot wait (75 passed through), slot in the pinned home
slot="$pinned/.cache/reasoning-cache/gate-slots/slot-1"
mkdir -p "$(dirname "$slot")"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 60' "$slot" &
sp=$!; pids+=("$sp")
i=0; while [[ ! -e "$slot.raw" ]] && ((i++ < 600)); do sleep 0.05; done
go slot GATE_SLOT_WAIT=0 XDG_CACHE_HOME="$t/xdg-cache"
[[ $rc == 75 ]] && ! ran && ok "gate slot held in the pinned home: exit 75, nothing run" ||
  bad "slot: exit $rc" "$out"
reap "$sp"

# ============ A1: malformed .env -> 7, naming the variable or the file, never the value
bad_env() { # name content [env...]
  local name="$1" content="$2"; shift 2
  printf '%b' "$content" >"$repo/.env"
  go "env-$name" "$@"
  [[ $rc == 7 ]] && ! built && ! ran && no_key_in_output &&
    grep -Eq 'ANTHROPIC_API_KEY|\.env' "$out" && [[ $(wc -l <"$out") -le 2 ]] &&
    ok ".env $name: exit 7, names it, nothing built or run" || bad ".env $name: exit $rc" "$out"
}
bad_env "no definition" "OTHER=1\n# ANTHROPIC_API_KEY=$sentinel\nANTHROPIC_API_KEY_OLD=$sentinel\n"
bad_env "empty value" "ANTHROPIC_API_KEY=\n"
bad_env "empty quoted" "ANTHROPIC_API_KEY=\"\"\n"
bad_env "two definitions" "ANTHROPIC_API_KEY=$sentinel\nexport ANTHROPIC_API_KEY=$sentinel\n"
bad_env "space inside" "ANTHROPIC_API_KEY=$sentinel x\n"
bad_env "tab inside" "ANTHROPIC_API_KEY=\"$sentinel\tx\"\n"
bad_env "control char" "ANTHROPIC_API_KEY=$sentinel\001x\n"
bad_env "unmatched quote" "ANTHROPIC_API_KEY=\"$sentinel\n"
bad_env "mixed quotes" "ANTHROPIC_API_KEY='$sentinel\"\n"
bad_env "quote inside" "ANTHROPIC_API_KEY=$sentinel\"x\n"
bad_env "command" "ANTHROPIC_API_KEY=\$(touch $t/dotenv-marker) x\n"
bad_env "NUL in the value" "ANTHROPIC_API_KEY=$sentinel\0x\n"
bad_env "NUL on another line" "OTHER=a\0b\nANTHROPIC_API_KEY=$sentinel\n"
bad_env "space before =" "ANTHROPIC_API_KEY =$sentinel\n"
bad_env "spaces around =" "ANTHROPIC_API_KEY = $sentinel\n"
bad_env "space after =" "ANTHROPIC_API_KEY= $sentinel\n"
for loc in C en_US.UTF-8; do
  bad_env "NBSP inside ($loc)" "ANTHROPIC_API_KEY=$sentinel\xc2\xa0x\n" LANG="$loc" LC_ALL="$loc"
  bad_env "non-ASCII ($loc)" "ANTHROPIC_API_KEY=$sentinel\xc3\xa9\n" LANG="$loc" LC_ALL="$loc"
done
[[ ! -e "$t/dotenv-marker" ]] || bad "a .env command ran"
rm -f "$repo/.env"
go env-missing
[[ $rc == 7 ]] && ! built && grep -q '\.env' "$out" && ok ".env missing: exit 7" || bad ".env missing: exit $rc" "$out"
if [[ "$(id -u)" != 0 ]]; then
  printf 'ANTHROPIC_API_KEY=%s\n' "$sentinel" >"$repo/.env"; chmod 000 "$repo/.env"
  go env-unreadable
  [[ $rc == 7 ]] && ! built && no_key_in_output && ok ".env unreadable: exit 7" || bad ".env unreadable: exit $rc" "$out"
  chmod 600 "$repo/.env"
fi
# Accepted forms: the run sees exactly the value.
for form in "export ANTHROPIC_API_KEY=$sentinel\n" "  ANTHROPIC_API_KEY=\"$sentinel\"  \r\n" \
  "ANTHROPIC_API_KEY='$sentinel'\n" "export\tANTHROPIC_API_KEY=$sentinel\r\n" \
  "OTHER=1\nANTHROPIC_API_KEY=$sentinel"; do
  printf '# c\n\n%b' "$form" >"$repo/.env"
  go env-form
  [[ $rc == 0 && "$(envval run ANTHROPIC_API_KEY)" == "$sentinel" ]] && no_key_in_output &&
    ok ".env form '$form' accepted" || bad ".env form '$form': exit $rc" "$out" "$t/log/run.env"
done
# Non-ASCII on another line is fine under any locale (bytes are counted in the C locale, so it
# is not mistaken for a dropped NUL).
for loc in C en_US.UTF-8; do
  printf '# caf\xc3\xa9 \xe2\x80\x94 note\nOTHER=\xc3\xa9\nANTHROPIC_API_KEY=%s\n' "$sentinel" >"$repo/.env"
  go "env-utf8-$loc" LANG="$loc" LC_ALL="$loc"
  [[ $rc == 0 && "$(envval run ANTHROPIC_API_KEY)" == "$sentinel" ]] &&
    ok ".env with non-ASCII on other lines ($loc) accepted" || bad ".env non-ASCII elsewhere ($loc): exit $rc" "$out"
done
good_env

# ============ A4: the $10 monthly cap over marked runs, exact micro-dollars
lite="live-lite-20991201T000000Z-1"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750000)"
go cap-edge
[[ $rc == 0 ]] && ran && grep -q 'spend \$9.750000 of \$10.000000; \$0.250000 remains' "$out" &&
  ok "cap: \$9.750000 spent starts" || bad "cap \$9.750000: exit $rc" "$out"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750001)"
go cap-over
[[ $rc == 3 ]] && ! ran && grep -q 'spend \$9.750001' "$out" && no_key_in_output &&
  ok "cap: \$9.750001 spent refuses with exit 3, nothing run" || bad "cap \$9.750001: exit $rc" "$out"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 12000000)"
go cap-way-over
[[ $rc == 3 ]] && grep -q 'spend \$12.000000 of \$10.000000; \$0.000000 remains' "$out" &&
  ok "cap: spend over the cap shows \$0.000000 remaining, exit 3" || bad "cap \$12: exit $rc" "$out"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750000)" "$(reserve r2 20991201T000000Z-2 "$FUTURE" 50000000)"
go cap-other
[[ $rc == 0 ]] && ran && ok "cap: \$50 under an unmarked run id does not count" || bad "cap other run: exit $rc" "$out"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750000)" "$(reserve r2 live-lite-20200115T000000Z-3 "$PAST" 50000000)"
go cap-month
[[ $rc == 0 ]] && ran && ok "cap: a past month's \$50 live-lite spend does not count" || bad "cap month: exit $rc" "$out"
# The ledger is the pinned home's: a caller HOME that is a link to it reads the same ledger.
ln -s "$pinned" "$t/homelink"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750001)"
go cap-homelink HOME="$t/homelink"
[[ $rc == 3 ]] && ! ran && ok "cap: a caller HOME linked to the pinned home reads the pinned ledger" ||
  bad "cap via HOME link: exit $rc" "$out"
# Before the state directory exists, a linked or slash-ended HOME for the same home is no other
# ledger location (the homes are resolved, then the suffix appended).
if [[ "$(uname -s)" == Darwin ]]; then statedir="$pinned/Library"; else statedir="$pinned/.local"; fi
for h in "$t/homelink" "$pinned/" "$t/homelink//"; do
  rm -rf "$statedir"
  go loc-same HOME="$h"
  [[ $rc == 0 ]] && ran && ok "ledger location: HOME=$h (no state directory yet) is the pinned home" ||
    bad "ledger location: HOME=$h: exit $rc" "$out"
done

# ============ A4, A9: a caller whose own ledger is elsewhere -> 6, naming both locations
no_ledger
go loc-home "${hostile[@]}" HOME="$t/fresh" XDG_STATE_HOME="$t/fresh/state" XDG_CACHE_HOME="$t/fresh/cache"
[[ $rc == 6 ]] && ! ran && grep -q "$t/fresh" "$out" && grep -q "$pinned" "$out" &&
  ok "ledger location: a caller HOME other than the user database's: exit 6, names both" ||
  bad "ledger location (HOME): exit $rc" "$out"
go loc-xdg XDG_STATE_HOME="$t/xdg-other"
if [[ "$(uname -s)" == Darwin ]]; then
  [[ $rc == 0 ]] && ok "ledger location: XDG_STATE_HOME does not move the macOS ledger (runs)" ||
    bad "ledger location (XDG, macOS): exit $rc" "$out"
else
  [[ $rc == 6 ]] && ! ran && grep -q "$t/xdg-other" "$out" &&
    ok "ledger location: a caller XDG_STATE_HOME elsewhere: exit 6" || bad "ledger location (XDG): exit $rc" "$out"
fi

# ============ A4: a ledger the guard refuses, or a bad read-out -> 6, nothing run
set_ledger "not json"
go ledger-bad
[[ $rc == 6 ]] && ! ran && grep -q 'corrupt budget ledger' "$out" && ok "invalid ledger line: exit 6" ||
  bad "invalid ledger: exit $rc" "$out"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 1)"
chmod 666 "$ledger"
go ledger-unsafe
[[ $rc == 6 ]] && ! ran && ok "world-writable ledger: exit 6" || bad "unsafe ledger: exit $rc" "$out"
if [[ "$(id -u)" != 0 ]]; then
  chmod 000 "$ledger"
  go ledger-unreadable
  [[ $rc == 6 ]] && ! ran && ok "unreadable ledger: exit 6" || bad "unreadable ledger: exit $rc" "$out"
fi
no_ledger
: >"$t/readout-bogus"
go readout-bogus
[[ $rc == 6 ]] && ! ran && ok "a read-out printing something other than digits: exit 6" || bad "bogus read-out: exit $rc" "$out"
rm -f "$t/readout-bogus"

# ============ A4: a failed read-out build -> 1, nothing run
: >"$t/build-fail"
go build-fail
[[ $rc == 1 ]] && ! ran && grep -q 'nothing was sent' "$out" && no_key_in_output &&
  ok "read-out build failure: exit 1, nothing run" || bad "build failure: exit $rc" "$out"
rm -f "$t/build-fail"

# ============ A5: the lock
hold_lock
record "$lp" "$(lstart "$lp")"
start=$(date +%s)
go lock-held
took=$(($(date +%s) - start))
[[ $rc == 4 && $took -le 5 ]] && ! built && grep -q "(pid $lp)" "$out" && [[ $(wc -l <"$out") -le 2 ]] &&
  ok "lock held: exit 4 at once (${took}s), names the holder's pid, nothing built" ||
  bad "lock held: exit $rc after ${took}s" "$out"
go lock-again
grep -q "(pid $lp)" "$out" && ok "a refused run leaves the holder's record for the next refusal" ||
  bad "holder record lost after a refusal" "$out" "$lockfile"
go lock-home HOME="$t/fresh" XDG_CACHE_HOME="$t/fresh/cache" XDG_STATE_HOME="$t/fresh/state"
[[ $rc == 4 ]] && ok "a fresh caller HOME/XDG_* does not change the lock used" || bad "lock with caller HOME: exit $rc" "$out"
# A record that is not the holder's (empty, a dead pid, a live pid with another start time):
# "holder starting", never a wrong pid.
sleep 60 & dead=$!; pids+=("$dead"); reap "$dead"
for case in "empty::" "dead:$dead:x" "other:$$:Thu Jan  1 00:00:00 1970"; do
  name="${case%%:*}" rest="${case#*:}"
  if [[ "$name" == empty ]]; then : >"$lockfile"; else record "${rest%%:*}" "${rest#*:}"; fi
  go "lock-stale-$name"
  [[ $rc == 4 ]] && grep -q 'holder starting' "$out" && ! grep -q "(pid [0-9]" "$out" &&
    ok "lock held, record $name: exit 4, 'holder starting'" || bad "lock held, record $name: exit $rc" "$out"
done
# Check order (A7): lock before key.
printf 'ANTHROPIC_API_KEY=\n' >"$repo/.env"
go order-lock-key
[[ $rc == 4 ]] && ok "order: lock held and .env bad: exit 4 (lock before key)" || bad "order lock/key: exit $rc" "$out"
good_env
reap "$lp"; rm -f "$lockfile.raw"
sleep 60 & dead=$!; pids+=("$dead"); reap "$dead"
record "$dead" x
go lock-dead
[[ $rc == 0 ]] && ran && ok "a dead holder's lock (pid gone) does not block" || bad "dead holder: exit $rc" "$out"
record "$$" "$(lstart $$)"
go lock-reused
[[ $rc == 0 ]] && ran && ok "a dead holder's record naming a live pid does not block" || bad "reused pid: exit $rc" "$out"
[[ "$(cat "$lockfile")" == "" ]] && ok "the lock record is cleared on exit" || bad "lock record left" "$lockfile"

# ============ A6: the lease
for lrc in 4 5 1; do
  echo "$lrc" >"$t/lease-rc"
  go "lease$lrc"
  [[ $rc == 5 && ! -e "$t/log/cargo.argv" && "$(cat "$t/log/lease")" == check ]] && no_key_in_output &&
    ok "lease check exit $lrc: exit 5, only 'check' called, nothing built or run" || bad "lease $lrc: exit $rc" "$out"
done
# Check order (A7): lease before tree.
echo dirty >"$repo/untracked-x"
go order-lease-tree
[[ $rc == 5 ]] && ok "order: lease refused and tree dirty: exit 5 (lease first)" || bad "order lease/tree: exit $rc" "$out"
rm -f "$t/lease-rc"
go order-tree-lock
[[ $rc == 8 ]] && ok "order: tree dirty: exit 8 before the lock and key" || bad "order tree: exit $rc" "$out"
rm -f "$repo/untracked-x"

# ============ A9: the working tree must be clean and on origin/main, whatever git config says
tree_case() { # name [env...]
  local name="$1"; shift
  go "tree-$name" "$@"
  [[ $rc == 8 ]] && ! built && ! ran && ok "tree $name: exit 8" || bad "tree $name: exit $rc" "$out"
}
echo changed >>"$repo/file"; tree_case modified; git -C "$repo" checkout -q -- file
echo new >"$repo/new"; git -C "$repo" add new; tree_case staged; git -C "$repo" rm -q --cached new; rm -f "$repo/new"
echo new >"$repo/untracked"; tree_case untracked; rm -f "$repo/untracked"
mkdir -p "$repo/.cargo"; printf '[build]\nrustc-wrapper = "%s/bin/marker"\n' "$t" >"$repo/.cargo/config.toml"
tree_case "untracked .cargo/config.toml"
# A caller git config that hides untracked or ignored files changes nothing.
mkdir -p -m 700 "$t/gitcfg1" "$t/gitcfg2"
printf '[status]\n\tshowUntrackedFiles = no\n' >"$t/gitcfg1/.gitconfig"
tree_case "caller status.showUntrackedFiles=no" HOME="$t/gitcfg1"
printf '.cargo/\n' >"$t/gitcfg2/ignore"
printf '[core]\n\texcludesFile = %s/ignore\n' "$t/gitcfg2" >"$t/gitcfg2/.gitconfig"
tree_case "caller global excludesFile ignoring .cargo/" HOME="$t/gitcfg2"
printf '.cargo/\n' >>"$repo/.git/info/exclude"
tree_case "repo-ignored .cargo/config.toml"
sed -i.bak '/^\.cargo\/$/d' "$repo/.git/info/exclude"; rm -f "$repo/.git/info/exclude.bak"
rm -rf "$repo/.cargo"
# The caller's GIT_DIR/GIT_WORK_TREE cannot point the check at another, clean checkout.
cp -R "$repo" "$t/other"
echo dirty >>"$repo/file"
tree_case "caller GIT_DIR at a clean copy" GIT_DIR="$t/other/.git" GIT_WORK_TREE="$t/other"
git -C "$repo" checkout -q -- file
# Index flags that hide a change.
git -C "$repo" update-index --skip-worktree file; tree_case skip-worktree
git -C "$repo" update-index --no-skip-worktree file
git -C "$repo" update-index --assume-unchanged file; tree_case assume-unchanged
git -C "$repo" update-index --no-assume-unchanged file
# The tree is checked again right before the run: a change during the read-out build refuses.
: >"$t/build-dirty"
go tree-during-build
[[ $rc == 8 ]] && built && ! ran && grep -q 'changed since the first check' "$out" &&
  ok "tree changed during the read-out build: exit 8, nothing run" || bad "tree during build: exit $rc" "$out"
rm -f "$t/build-dirty" "$repo/sneaky"
# The user's own default global gitignore under the pinned home does not hide an untracked file.
mkdir -p "$pinned/.config/git"; printf 'sneaky.rs\n' >"$pinned/.config/git/ignore"
echo 'fn main() {}' >"$repo/sneaky.rs"
tree_case "pinned-home default excludes file ignoring an untracked file"
rm -rf "$pinned/.config" "$repo/sneaky.rs"
# A toolchain file at the root hidden by the repo's own exclude list (rustup would use it).
for f in rust-toolchain rust-toolchain.toml; do
  printf '%s\n' "$f" >>"$repo/.git/info/exclude"
  printf '[toolchain]\npath = "%s/toolchain"\n' "$t" >"$repo/$f"
  tree_case "repo-ignored $f"
  rm -f "$repo/$f"; sed -i.bak "/^$f\$/d" "$repo/.git/info/exclude"; rm -f "$repo/.git/info/exclude.bak"
done
echo ahead >"$repo/file"; git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qam ahead
tree_case ahead
echo more >"$repo/file"; git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qam more
git -C "$repo" update-ref refs/remotes/origin/main HEAD
git -C "$repo" reset -q --hard HEAD~1
go tree-behind
[[ $rc == 0 ]] && ran && ok "tree: HEAD an ancestor of origin/main runs; ignored .env and target/ allowed" ||
  bad "tree behind: exit $rc" "$out"

# ============ static: no signal, no source/eval of .env. `kill` is a bash builtin, so a stub on
# PATH would prove nothing at run time: the check that the wrapper sends no signal is this grep.
w="$here/../live-lite"
grep -v '^[[:space:]]*#' "$w" | grep -Eq '(^|[^[:alnum:]_-])(kill|pkill|killall)([^[:alnum:]_-]|$)' &&
  bad "the wrapper names kill" || ok "the wrapper never names kill (it sends no signal)"
grep -v '^[[:space:]]*#' "$w" | grep -Eq '(^|[;&|[:space:]])(source|\.|eval)[[:space:]]+[^[:space:]]*envf' &&
  bad "the wrapper sources or evals .env" || ok "the wrapper never sources or evals .env"

exit "$fail"
