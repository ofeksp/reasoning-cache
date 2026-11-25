#!/usr/bin/env bash
# gate-weight: 12
# Tests for scripts/live-lite (slice M5/04b, D64): key handling (A1), the allowlisted environment
# and pinned home (A9), the clean-tree rule (A9), the run through `scripts/gate live lite` (A2),
# the $10 monthly cap over marked runs (A4), the lock (A5), the lease check (A6) and the exit
# codes (A7). The wrapper runs in a throwaway repo with a fake `.env`, a stub lease script, stub
# cargo/dscl/getent/kill on PATH and the real gate; the ledger read-out is the real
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
pids=()
cleanup() {
  local p; for p in ${pids[@]+"${pids[@]}"}; do kill -9 "$p" 2>/dev/null || true; done
  wait 2>/dev/null || true
  chmod -R u+rwx "$t" 2>/dev/null || true; rm -rf "$t"
}
trap cleanup EXIT
unset CI CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS RUSTFLAGS
unset ARC_LIVE ARC_BUDGET_USD ANTHROPIC_API_KEY ARC_RUN_ID ARC_MONTHLY_BUDGET_USD XDG_STATE_HOME XDG_CACHE_HOME
pinned="$t/home"   # what the user database says
export HOME="$pinned" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
mkdir -p -m 700 "$pinned" "$t/fresh" "$t/tmp" "$t/bin" "$t/log"
sentinel="SENTINEL-KEY-live-lite-91d3"

# --- stubs (paths baked in: the wrapper passes no test variables to its children)
cat >"$t/bin/cargo" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" >>"$t/log/cargo.argv"
case "\${1:-}" in
  build) env >"$t/log/build.env"; [[ -e "$t/build-fail" ]] && exit 101; exit 0 ;;
  run) env >"$t/log/readout.env"; exec "$readout" ;;
  nextest)
    env >"$t/log/run.env"; printf '%s\n' "\$*" >"$t/log/run.argv"
    ps -A -o args= >"$t/log/ps.txt" 2>/dev/null || true
    echo "stub live-lite report"
    exit "\$(cat "$t/run-rc" 2>/dev/null || echo 0)" ;;
  -V) echo "cargo 0.0.0 (stub)" ;;
esac
exit 0
EOF
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
printf '#!/bin/sh\necho "NFSHomeDirectory: %s"\n' "$pinned" >"$t/bin/dscl"
printf '#!/bin/sh\necho "u:*:%s:%s::%s:/bin/sh"\n' "$(id -u)" "$(id -g)" "$pinned" >"$t/bin/getent"
printf '#!/bin/sh\necho "$*" >>"%s/log/kill"\n' "$t" >"$t/bin/kill"
printf '#!/bin/sh\n: >"%s/marker-ran"\n' "$t" >"$t/bin/marker"
printf ': >"%s/marker-ran"\nset -x\n' "$t" >"$t/bashenv"
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

# --- the throwaway repo: the wrapper, the real gate, a stub lease script, origin/main = HEAD
repo="$t/repo"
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

if [[ "$(uname -s)" == Darwin ]]; then ledger="$pinned/Library/Application Support/reasoning-cache/ledger.jsonl"
else ledger="$pinned/.local/state/reasoning-cache/ledger.jsonl"; fi
lockfile="$pinned/.cache/reasoning-cache/live-lite.lock"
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

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
# go <name> [env assignments...] [-- command...]: run the wrapper (or the command) with a fresh
# log; exit in $rc, combined output in $t/<name>.out.
go() {
  local name="$1"; shift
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
  ENV="$t/bashenv" XDG_STATE_HOME="$t/xdg-state" XDG_CACHE_HOME="$t/xdg-cache"
  XDG_CONFIG_HOME="$t/xdg-config" XDG_DATA_HOME="$t/xdg-data"
)
go pass "${hostile[@]}" TERM=dumb LANG=C GATE_SLOT_WAIT=5
[[ $rc == 0 ]] && ran && [[ "$(cat "$t/log/run.argv")" == "$want_live_line" ]] &&
  ok "passing run: exit 0, the gate's live-lite cargo line" || bad "passing run: exit $rc" "$out" "$t/log/run.argv"
[[ "$(grep -c 'live-lite spend \$0.000000 of \$10.000000; \$10.000000 remains' "$out")" == 2 ]] &&
  ok "spend line printed before and after the run" || bad "spend lines" "$out"
grep -q "stub live-lite report" "$out" && ok "the run's report is printed as is" || bad "no report" "$out"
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
    has_var "$f" "$v" && leaked+=" $f:$v"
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
[[ ! -e "$t/log/kill" ]] && ok "no kill" || bad "kill was called" "$t/log/kill"
! grep -rqs "$sentinel" "$pinned" "$t/tmp" && ok "no file under the pinned home or TMPDIR holds the key" ||
  bad "a file holds the key"

# ============ A1: tracing and BASH_ENV inherited never show the key
go xtrace SHELLOPTS=xtrace BASH_ENV="$t/bashenv"
[[ $rc == 0 ]] && no_key_in_output && ok "SHELLOPTS=xtrace and a set -x BASH_ENV: exit 0, no key" ||
  bad "xtrace: exit $rc or the key shown" "$out"
go bashx -- bash -x "$wrapper"
[[ $rc == 0 ]] && no_key_in_output && ok "bash -x scripts/live-lite: no key" || bad "bash -x: exit $rc or key" "$out"

# ============ A2, A7: the run's exit code
for pair in "3:1" "1:1" "7:1" "64:1" "101:1" "75:75"; do
  echo "${pair%%:*}" >"$t/run-rc"
  go "runrc${pair%%:*}"
  [[ $rc == "${pair##*:}" ]] && no_key_in_output && grep -q 'remains' "$out" &&
    ok "run exit ${pair%%:*} -> wrapper exit ${pair##*:}, no key, spend line after" ||
    bad "run exit ${pair%%:*}: wrapper exit $rc" "$out"
done
rm -f "$t/run-rc"

# ============ A2: the gate's own slot wait (75 passed through), slot in the pinned home
slot="$pinned/.cache/reasoning-cache/gate-slots/slot-1"
mkdir -p "$(dirname "$slot")"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 60' "$slot" &
pids+=($!); sp=$!
i=0; while [[ ! -e "$slot.raw" ]] && ((i++ < 600)); do sleep 0.05; done
go slot GATE_SLOT_WAIT=0 XDG_CACHE_HOME="$t/xdg-cache"
[[ $rc == 75 ]] && ! ran && ok "gate slot held in the pinned home: exit 75, nothing run" ||
  bad "slot: exit $rc" "$out"
kill -9 "$sp" 2>/dev/null || true; wait "$sp" 2>/dev/null || true

# ============ A1: malformed .env -> 7, naming the variable or the file, never the value
bad_env() { # name content
  printf '%b' "$2" >"$repo/.env"
  go "env-$1"
  [[ $rc == 7 ]] && ! built && ! ran && no_key_in_output &&
    grep -Eq 'ANTHROPIC_API_KEY|\.env' "$out" && [[ $(wc -l <"$out") -le 2 ]] &&
    ok ".env $1: exit 7, names it, nothing built or run" || bad ".env $1: exit $rc" "$out"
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
for form in "export ANTHROPIC_API_KEY=$sentinel" "  ANTHROPIC_API_KEY = \"$sentinel\"  \r" \
  "ANTHROPIC_API_KEY='$sentinel'" "export\tANTHROPIC_API_KEY=$sentinel\r"; do
  printf '%b\n# c\n\n' "$form" >"$repo/.env"
  go env-form
  [[ $rc == 0 && "$(envval run ANTHROPIC_API_KEY)" == "$sentinel" ]] && no_key_in_output &&
    ok ".env form '$form' accepted" || bad ".env form '$form': exit $rc" "$out" "$t/log/run.env"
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
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750000)" "$(reserve r2 20991201T000000Z-2 "$FUTURE" 50000000)"
go cap-other
[[ $rc == 0 ]] && ran && ok "cap: \$50 under an unmarked run id does not count" || bad "cap other run: exit $rc" "$out"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750000)" "$(reserve r2 live-lite-20200115T000000Z-3 "$PAST" 50000000)"
go cap-month
[[ $rc == 0 ]] && ran && ok "cap: a past month's \$50 live-lite spend does not count" || bad "cap month: exit $rc" "$out"
set_ledger "$(reserve r1 "$lite" "$FUTURE" 9750001)"
go cap-home "${hostile[@]}" HOME="$t/fresh" XDG_STATE_HOME="$t/fresh/state" XDG_CACHE_HOME="$t/fresh/cache"
[[ $rc == 3 ]] && ! ran && ok "cap: a fresh caller HOME/XDG_* does not change the ledger used" ||
  bad "cap with caller HOME: exit $rc" "$out"

# ============ A4: a ledger the guard refuses -> 6, nothing run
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

# ============ A4: a failed read-out build -> 1, nothing run
: >"$t/build-fail"
go build-fail
[[ $rc == 1 ]] && ! ran && grep -q 'nothing was sent' "$out" && no_key_in_output &&
  ok "read-out build failure: exit 1, nothing run" || bad "build failure: exit $rc" "$out"
rm -f "$t/build-fail"

# ============ A5: the lock
mkdir -p "$(dirname "$lockfile")"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  truncate($f, 0); print $f "pid=$$ start=x worktree=y\n"; $f->flush;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 60' "$lockfile" &
pids+=($!); lp=$!
i=0; while [[ ! -e "$lockfile.raw" ]] && ((i++ < 600)); do sleep 0.05; done
start=$(date +%s)
go lock-held
took=$(($(date +%s) - start))
[[ $rc == 4 && $took -le 5 ]] && ! built && grep -q "pid $lp" "$out" && [[ $(wc -l <"$out") -le 2 ]] &&
  ok "lock held: exit 4 at once (${took}s), names the holder's pid, nothing built" ||
  bad "lock held: exit $rc after ${took}s" "$out"
go lock-home HOME="$t/fresh" XDG_CACHE_HOME="$t/fresh/cache" XDG_STATE_HOME="$t/fresh/state"
[[ $rc == 4 ]] && ok "a fresh caller HOME/XDG_* does not change the lock used" || bad "lock with caller HOME: exit $rc" "$out"
kill -9 "$lp" 2>/dev/null || true; wait "$lp" 2>/dev/null || true
rm -f "$lockfile.raw"
sleep 60 & pids+=($!); dead=$!; kill -9 "$dead"; wait "$dead" 2>/dev/null || true
printf 'pid=%s start=x worktree=y\n' "$dead" >"$lockfile"
go lock-dead
[[ $rc == 0 ]] && ran && ok "a dead holder's lock (pid gone) does not block" || bad "dead holder: exit $rc" "$out"
printf 'pid=%s start=x worktree=y\n' "$$" >"$lockfile"
go lock-reused
[[ $rc == 0 ]] && ran && ok "a dead holder's record with a reused (live) pid does not block" || bad "reused pid: exit $rc" "$out"
[[ ! -e "$t/log/kill" ]] && ok "the wrapper sends no signal" || bad "kill called" "$t/log/kill"
[[ "$(cat "$lockfile")" == "" ]] && ok "the lock record is cleared on exit" || bad "lock record left" "$lockfile"

# ============ A6: the lease
for lrc in 4 5 1; do
  echo "$lrc" >"$t/lease-rc"
  go "lease$lrc"
  [[ $rc == 5 && ! -e "$t/log/cargo.argv" && "$(cat "$t/log/lease")" == check ]] && no_key_in_output &&
    ok "lease check exit $lrc: exit 5, only 'check' called, nothing built or run" || bad "lease $lrc: exit $rc" "$out"
done
rm -f "$t/lease-rc"

# ============ A9: the working tree must be clean and on origin/main
tree_case() { # name
  go "tree-$1"
  [[ $rc == 8 ]] && ! built && ! ran && ok "tree $1: exit 8" || bad "tree $1: exit $rc" "$out"
}
echo changed >>"$repo/file"; tree_case modified; git -C "$repo" checkout -q -- file
echo new >"$repo/new"; git -C "$repo" add new; tree_case staged; git -C "$repo" rm -q --cached new; rm -f "$repo/new"
echo new >"$repo/untracked"; tree_case untracked; rm -f "$repo/untracked"
echo ahead >"$repo/file"; git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qam ahead
tree_case ahead
echo more >"$repo/file"; git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qam more
git -C "$repo" update-ref refs/remotes/origin/main HEAD
git -C "$repo" reset -q --hard HEAD~1
go tree-behind
[[ $rc == 0 ]] && ran && ok "tree: HEAD an ancestor of origin/main runs; ignored .env and target/ allowed" ||
  bad "tree behind: exit $rc" "$out"

# ============ static: no signal, no source/eval of .env, the key never on a command line
w="$here/../live-lite"
grep -v '^[[:space:]]*#' "$w" | grep -Eq '(^|[^[:alnum:]_-])(kill|pkill|killall)([^[:alnum:]_-]|$)' &&
  bad "the wrapper names kill" || ok "the wrapper never names kill"
grep -v '^[[:space:]]*#' "$w" | grep -Eq '(^|[;&|[:space:]])(source|\.|eval)[[:space:]]+[^[:space:]]*envf' &&
  bad "the wrapper sources or evals .env" || ok "the wrapper never sources or evals .env"

exit "$fail"
