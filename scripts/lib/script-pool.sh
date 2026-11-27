# shellcheck shell=bash
# The script-test phase of scripts/gate (slice tooling/03, B6/B7). Sourced after gate-lib.sh, in
# the repository root. Bash 3.2 compatible.
#
# Every script test (scripts/tests/*.test.sh, .claude/hooks/*.test.sh) is a job. A test whose
# file has the line `# gate-jobs: split` is not run as a whole: `<test> --gate-jobs` prints its
# jobs, one per line, `<file whose gate-weight applies><TAB><arg>[<TAB><arg>...]`, and each line
# runs as `<test> <args>` (git-env-isolation: its control cases, and one A14 case per script test).
# A split test that also has the line `# gate-jobs: covers` replaces the normal run of each other
# test that is the weight file of one of its jobs: that job runs it (M5/09b B1: git-env-isolation
# runs each script test once, under its hostile environment, so the pool no longer runs each one
# twice). A test no covering job names still runs on its own.
# Jobs run concurrently, at most the slot's cargo job cap (CARGO_BUILD_JOBS; 4 in CI without it)
# at once, or fewer with GATE_SCRIPT_JOBS (a larger value is clamped to the cap), longest first:
# `# gate-weight: <seconds>` in a test file (its rough serial duration; default 5) orders them.
# Each runs through scripts/lib/run-in-group in a process group of its own, with nothing of an
# enclosing gate, gate-pr or hook in its environment (gate_env_reset, scripts/lib/env-reset.sh:
# the GIT_DIR family, GATE_*, MERGE_PR_*, PRE_COMMIT_*, PRE_PUSH_*, the cargo target/incremental
# variables; the job cap stays), stdin from /dev/null, and its output in
# <target>/gate-script-tests/<name>.out. After a failure no new job starts; the running ones
# finish, then the phase fails naming each failed job and its output file (the last lines of it
# are shown; passing jobs' output is not). With GATE_SCRIPT_FAILED_DIR set (scripts/gate-pr: next
# to its log, so it outlives the throwaway worktree) a failed job's whole output is copied there
# and that copy is named. The pool stops (and run-in-group stops each running test's group) as
# soon as the gate's shell or its slot holder is gone.

# shellcheck source=env-reset.sh
. scripts/lib/env-reset.sh || { echo "gate: cannot load scripts/lib/env-reset.sh" >&2; exit 1; }

# Seconds run-in-group gives a test's leftover processes after TERM before KILL (B7; a leftover
# fails the test whatever this is).
gate_script_grace=2

# gate_script_weight <file>: its `# gate-weight: <n>` (first one), default 5.
gate_script_weight() {
  local w
  w="$(sed -n 's/^# gate-weight: *\([0-9][0-9]*\) *$/\1/p' "$1" 2>/dev/null | head -n 1)"
  printf '%s\n' "${w:-5}"
}

# gate_script_jobs <test>...: one line per job, "<weight><TAB><test><TAB><args>", heaviest first
# (ties keep the given order). A test that a `# gate-jobs: covers` split test names as the weight
# file of one of its jobs gets no job of its own (that job runs it).
gate_script_jobs() {
  local f c i line wfile args tab=$'\t' listings=() covered=() out=() skip
  # Pass 1: each split test's listing, and what the covering ones cover.
  for ((i = 1; i <= $#; i++)); do
    f="${!i}" listings[i]=""
    grep -qx '# gate-jobs: split' "$f" || continue
    listings[i]="$( (gate_env_reset && "$f" --gate-jobs) </dev/null)" ||
      { echo "gate: $f --gate-jobs failed" >&2; return 1; }
    grep -qx '# gate-jobs: covers' "$f" || continue
    while IFS= read -r line; do
      wfile="${line%%"$tab"*}"
      [[ -n "$wfile" && -f "$wfile" && ! "$wfile" -ef "$f" ]] && covered+=("$wfile")
    done <<<"${listings[i]}"
  done
  # Pass 2: the jobs, in the given order.
  for ((i = 1; i <= $#; i++)); do
    f="${!i}"
    if grep -qx '# gate-jobs: split' "$f"; then
      while IFS= read -r line; do
        [[ -z "$line" ]] && continue
        wfile="${line%%"$tab"*}" args=""
        [[ "$line" == *"$tab"* ]] && args="${line#*"$tab"}"
        out+=("$(gate_script_weight "$wfile")$tab$f$tab$args")
      done <<<"${listings[i]}"
    else
      skip=""
      for c in ${covered[@]+"${covered[@]}"}; do if [[ "$f" -ef "$c" ]]; then skip=1; break; fi; done
      [[ -n "$skip" ]] || out+=("$(gate_script_weight "$f")$tab$f$tab")
    fi
  done
  ((${#out[@]})) || return 0
  printf '%s\n' "${out[@]}" | awk -F '\t' '{ printf "%08d\t%06d\t%s\n", 99999999 - $1, NR, $0 }' | LC_ALL=C sort | cut -f 3-
}

# gate_script_label <test> <args>: how a job is named (paths relative to the repository root).
gate_script_label() {
  local label="$1" a argv=() p="$PWD/"
  [[ -n "$2" ]] && IFS=$'\t' read -r -a argv <<<"$2"
  for a in ${argv[@]+"${argv[@]}"}; do
    [[ "${a:0:${#p}}" == "$p" ]] && a="${a:${#p}}"
    label="$label $a"
  done
  printf '%s\n' "$label"
}

# gate_script_pool <max> <outdir> <owner-pid>: runs the jobs read from stdin (gate_script_jobs).
gate_script_pool() {
  local max="$1" out="$2" owner="$3" tab=$'\t'
  local files=() argss=() labels=() names=() pids=() starts=() done_=() failed=()
  local w f a n i next=0 running=0 rc name lib
  lib="$PWD/scripts/lib"
  while IFS="$tab" read -r w f a; do
    [[ -z "$f" ]] && continue
    files+=("$f"); argss+=("$a")
    labels+=("$(gate_script_label "$f" "$a")")
    name="$(gate_script_label "$f" "$a")"; name="${name#scripts/tests/}"
    names+=("$(printf '%s' "$name" | tr -c 'A-Za-z0-9._-' '_')")
  done
  n=${#files[@]}
  rm -rf "$out" && mkdir -p "$out" || { echo "gate: cannot create $out" >&2; return 1; }
  echo "  ${n} jobs, at most ${max} at once; output in $out"

  gate_script_pool_stop() { # stop every running job (its supervisor stops the test's group)
    local j
    for ((j = 0; j < n; j++)); do
      if [[ -n "${pids[j]:-}" && -z "${done_[j]:-}" ]]; then kill -TERM "${pids[j]}" 2>/dev/null || true; fi
    done
    wait 2>/dev/null || true
  }
  trap 'gate_script_pool_stop; exit 130' INT TERM HUP

  while :; do
    while ((running < max && next < n && ${#failed[@]} == 0)); do
      if ! gate_pid_alive "$owner" || { [[ -n "$gate_slot_owner" ]] && ! gate_pid_alive "$gate_slot_owner"; }; then
        echo "gate: the gate (pid $owner) or its slot holder is gone; starting no further script test" >&2
        gate_script_pool_stop
        return 1
      fi
      local argv=()
      [[ -n "${argss[next]}" ]] && IFS="$tab" read -r -a argv <<<"${argss[next]}"
      (
        gate_env_reset || exit 1 # nothing of the enclosing gate, gate-pr, merge-pr or hook
        exec perl "$lib/run-in-group" "$owner" "$gate_script_grace" "${files[next]}" ${argv[@]+"${argv[@]}"}
      ) >"$out/${names[next]}.out" 2>&1 </dev/null &
      pids[next]=$!
      starts[next]=$SECONDS
      next=$((next + 1)) running=$((running + 1))
    done
    ((running == 0)) && break
    sleep 0.2
    for ((i = 0; i < next; i++)); do
      [[ -n "${done_[i]:-}" ]] && continue
      kill -0 "${pids[i]}" 2>/dev/null && continue
      rc=0; wait "${pids[i]}" || rc=$?
      done_[i]=$rc running=$((running - 1))
      if ((rc == 0)); then
        printf '  ok   %4ss  %s\n' "$((SECONDS - starts[i]))" "${labels[i]}"
      else
        printf '  FAIL %4ss  %s (exit %s)\n' "$((SECONDS - starts[i]))" "${labels[i]}" "$rc"
        failed+=("$i")
      fi
    done
  done
  trap - INT TERM HUP
  ((${#failed[@]} == 0)) && return 0
  local kept="" path
  if [[ -n "${GATE_SCRIPT_FAILED_DIR:-}" ]] && mkdir -p "$GATE_SCRIPT_FAILED_DIR" 2>/dev/null; then
    kept="$GATE_SCRIPT_FAILED_DIR"
  fi
  for i in "${failed[@]}"; do
    path="$out/${names[i]}.out"
    if [[ -n "$kept" ]] && cp "$path" "$kept/${names[i]}.out" 2>/dev/null; then path="$kept/${names[i]}.out"; fi
    {
      echo "FAILED: ${labels[i]} (exit ${done_[i]}); its output: $path"
      echo "--- last 30 lines of it:"
      tail -n 30 "$out/${names[i]}.out" | sed 's/^/  | /'
    } >&2
  done
  (( next == n )) || echo "gate: $((n - next)) script test(s) not started after the failure" >&2
  return 1
}

# gate_script_tests: the phase. Lists the tests, derives the bound and runs the pool.
gate_script_tests() {
  local tests=() f max jobs out
  for f in scripts/tests/*.test.sh .claude/hooks/*.test.sh; do
    [[ -f "$f" ]] && tests+=("$f") # a pattern that matched nothing (a test repo with no tests)
  done
  ((${#tests[@]})) || { echo "  no script tests"; return 0; }
  local cap
  if [[ -n "${CARGO_BUILD_JOBS:-}" ]]; then cap="$CARGO_BUILD_JOBS"
  elif [[ -n "${CI:-}" ]]; then cap=4
  else cap=1; fi
  [[ "$cap" =~ ^[0-9]{1,4}$ ]] && ((10#$cap >= 1)) || cap=1
  max=$((10#$cap))
  if [[ -n "${GATE_SCRIPT_JOBS:-}" ]] && ((10#$GATE_SCRIPT_JOBS < max)); then max=$((10#$GATE_SCRIPT_JOBS)); fi
  jobs="$(gate_script_jobs "${tests[@]}")" || return 1
  out="$(gate_target_dir)/gate-script-tests"
  [[ "$out" == /* ]] || out="$PWD/$out"
  gate_script_pool "$max" "$out" "$$" <<<"$jobs"
}
