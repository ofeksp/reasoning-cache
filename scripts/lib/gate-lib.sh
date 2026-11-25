# shellcheck shell=bash
# Shared by scripts/gate, scripts/gate-pr, scripts/pre-push-gate and .claude/hooks/gate-hook.sh
# (slice tooling/01, docs/ORCHESTRATION.md#gates). Sourced, not run. Bash 3.2 compatible.
#
# Locks are flock(2) locks on an open file description, taken by perl on a file descriptor the
# calling shell opened, so the lock lives exactly as long as some process still has that
# descriptor open. A lock whose holders are all dead is free at once: there is no stale lock file
# to remove. Which processes keep a lock is decided by who inherits the descriptor:
#   - gate slot (fd 9, scripts/gate): only the gate's own shell; the gate body runs with fd 9
#     closed, so an orphaned cargo or test binary never keeps a slot (A7). The body checks before
#     each phase that the slot-holding shell is still alive and stops otherwise, so a killed
#     holder does not leave the rest of the gate running unslotted.
#   - gate-pr target lock (fd 8, scripts/gate-pr): the gate-pr shell and everything its gate
#     starts, so a leftover process still writing the shared target keeps it (A2). This relies on
#     the writers (cargo, rustc, test binaries) not closing inherited descriptors, which they don't.
#
# Lock files are named by physical paths (symlinks resolved, no trailing slash), so one directory
# named two ways is one lock.
#
# Lock order (A9): target lock before slot. gate-pr takes the target lock, then its gate takes a
# slot; nothing that holds a slot ever waits for a target lock. Known gap: a hand-run gate with
# CARGO_TARGET_DIR pointing at the shared gate-pr target takes no target lock.
#
# Test knobs: GATE_POLL_INTERVAL (seconds between lock attempts, default 1, decimals allowed) and
# GATE_REPORT_INTERVAL (seconds between "still waiting" reports, default 30).

gate_die_usage() { echo "gate: $*" >&2; exit 64; }

# gate_check_uint <name> <max-digits>: the variable, if set and non-empty, must be a non-negative
# integer of at most <max-digits> digits; anything else is a usage error (exit 64).
gate_check_uint() {
  local v="${!1:-}"
  [[ -z "$v" ]] && return 0
  [[ "$v" =~ ^[0-9]+$ && ${#v} -le $2 ]] || gate_die_usage "$1 must be a non-negative integer, not '$v'"
}

# Validates GATE_SLOTS (1..64), GATE_SLOT_WAIT, GATE_MIN_FREE_GB, GATE_SCRIPT_JOBS (1..999) and
# the test knobs.
gate_validate_env() {
  gate_check_uint GATE_SLOT_WAIT 9
  gate_check_uint GATE_MIN_FREE_GB 9
  gate_check_uint GATE_REPORT_INTERVAL 9
  local s="${GATE_SLOTS:-}"
  if [[ -n "$s" ]] && ! [[ "$s" =~ ^[0-9]{1,2}$ && 10#$s -ge 1 && 10#$s -le 64 ]]; then
    gate_die_usage "GATE_SLOTS must be an integer from 1 to 64, not '$s'"
  fi
  local j="${GATE_SCRIPT_JOBS:-}"
  if [[ -n "$j" ]] && ! [[ "$j" =~ ^[0-9]{1,3}$ && 10#$j -ge 1 ]]; then
    gate_die_usage "GATE_SCRIPT_JOBS must be an integer from 1 to 999, not '$j'"
  fi
  local p="${GATE_POLL_INTERVAL:-}"
  [[ -z "$p" || "$p" =~ ^[0-9]{1,4}(\.[0-9]{1,3})?$ ]] || gate_die_usage "GATE_POLL_INTERVAL must be a number of seconds, not '$p'"
}

# gate_trylock <fd>: take an exclusive flock on the file open at <fd> without blocking.
# 0 = this shell's descriptor now holds it, 1 = held elsewhere (EWOULDBLOCK), anything else = an
# error (2 with the OS message on stderr; 127 when perl is missing).
gate_trylock() {
  perl -e 'use Fcntl qw(:flock);
    open(my $f, ">&=", $ARGV[0]) or do { print STDERR "gate: cannot use fd $ARGV[0]: $!\n"; exit 2 };
    flock($f, LOCK_EX | LOCK_NB) and exit 0;
    exit 1 if $!{EWOULDBLOCK} || $!{EAGAIN};
    print STDERR "gate: flock: $!\n"; exit 2' "$1"
}

gate_pid_alive() { [[ "$1" =~ ^[0-9]+$ ]] && kill -0 "$1" 2>/dev/null; }
gate_now() { date '+%Y-%m-%dT%H:%M:%S'; }
# gate_poll_sleep [max]: sleep GATE_POLL_INTERVAL seconds (default 1), at most <max>.
gate_poll_sleep() {
  local p="${GATE_POLL_INTERVAL:-1}"
  if [[ -n "${1:-}" ]] && awk -v p="$p" -v m="$1" 'BEGIN { exit !(p > m) }'; then p="$1"; fi
  sleep "$p"
}
# gate_phys_dir <dir>: create <dir> if needed and print its physical absolute path.
gate_phys_dir() { mkdir -p "$1" 2>/dev/null && (cd "$1" && pwd -P); }
# The cargo target dir the gate builds in, as cargo picks it from the environment.
gate_target_dir() { printf '%s\n' "${CARGO_TARGET_DIR:-${CARGO_BUILD_TARGET_DIR:-target}}"; }

# ---------------------------------------------------------------------------------------------
# Machine-wide gate slots (A4-A8)

# The cache home: XDG_CACHE_HOME when it is absolute, else ~/.cache (the XDG spec says to ignore a
# relative value; honouring it would give one slot dir per worktree instead of one per machine).
gate_cache_home() {
  local c="${XDG_CACHE_HOME:-}"
  [[ "$c" == /* ]] || c="$HOME/.cache"
  printf '%s\n' "$c"
}
gate_slot_dir() { printf '%s\n' "$(gate_cache_home)/reasoning-cache/gate-slots"; }

gate_slot_held=""   # file of the slot this shell holds
gate_slot_owner=""  # pid of the shell holding the slot (checked by the gate body before each phase)
gate_slot_busy=()   # slot files that were held elsewhere at the last attempt

# One pass over the slots; on success fd 9 holds a slot and gate_slot_held names it.
gate_slot_try_once() {
  local dir="$1" n="$2" i f rc
  gate_slot_busy=()
  for ((i = 1; i <= n; i++)); do
    f="$dir/slot-$i"
    exec 9>>"$f" || { echo "gate: cannot open the slot file $f" >&2; exit 1; }
    rc=0; gate_trylock 9 || rc=$?
    if ((rc == 0)); then gate_slot_held="$f"; return 0; fi
    exec 9>&-
    ((rc == 1)) || { echo "gate: cannot lock $f (exit $rc)" >&2; exit 1; }
    gate_slot_busy+=("$f")
  done
  return 1
}

# Lists the holders of the slots found busy: held and recorded pid alive, else "starting"
# (held, but the holder has not written its record yet, or the record is a dead holder's).
gate_slot_holders() {
  local f rec pid
  for f in ${gate_slot_busy[@]+"${gate_slot_busy[@]}"}; do
    rec="$(head -n 1 "$f" 2>/dev/null || true)"
    pid="$(printf '%s' "$rec" | sed -n 's/^pid=\([0-9][0-9]*\) .*/\1/p')"
    if gate_pid_alive "$pid"; then
      printf '%s\n' "$rec" | sed -n \
        's/^pid=\([0-9]*\) level=\([^ ]*\) start=\([^ ]*\) worktree=\(.*\)$/  pid \1, level \2, since \3, worktree \4/p'
    else
      echo "  ${f##*/}: starting (held, holder not recorded yet)"
    fi
  done
}

# gate_slot_acquire <level>: wait for one of GATE_SLOTS slots (A4-A6) and record this gate as its
# holder. Exits 75 when GATE_SLOT_WAIT runs out. Returns 1 (no slot taken) when an enclosing gate
# holds a slot in the same directory: GATE_SLOT_HELD (its physical slot dir) matches and its
# GATE_SLOT_OWNER pid is alive. A process that outlived its gate (dead owner) acquires normally.
gate_slot_acquire() {
  local level="$1" dir n start now next wait report
  dir="$(gate_phys_dir "$(gate_slot_dir)")" || { echo "gate: cannot create $(gate_slot_dir)" >&2; exit 1; }
  n=$((10#${GATE_SLOTS:-2}))
  if [[ -n "${GATE_SLOT_HELD:-}" && "$GATE_SLOT_HELD" == "$dir" ]] && gate_pid_alive "${GATE_SLOT_OWNER:-}"; then
    echo "gate: an enclosing gate (pid $GATE_SLOT_OWNER) holds a slot in $dir; not taking another" >&2
    gate_slot_owner="$GATE_SLOT_OWNER"
    return 1
  fi
  wait="${GATE_SLOT_WAIT:-}"
  report=$((10#${GATE_REPORT_INTERVAL:-30}))
  start=$(date +%s); next=$start
  until gate_slot_try_once "$dir" "$n"; do
    now=$(date +%s)
    if [[ -n "$wait" ]] && ((now - start >= 10#$wait)); then
      {
        echo "gate: busy: all $n gate slots in $dir are held (waited ${wait}s, GATE_SLOT_WAIT). Holders:"
        gate_slot_holders
        echo "gate: rerun when a slot is free (or unset GATE_SLOT_WAIT to queue without a limit)."
      } >&2
      exit 75
    fi
    if ((now >= next)); then
      {
        echo "gate: waiting for one of $n gate slots ($dir; GATE_SLOTS, GATE_SLOT_WAIT). Holders:"
        gate_slot_holders
      } >&2
      next=$((now + (report > 0 ? report : 1)))
    fi
    # Never sleep past the GATE_SLOT_WAIT deadline.
    if [[ -n "$wait" ]]; then gate_poll_sleep $((10#$wait - (now - start))); else gate_poll_sleep; fi
  done
  printf 'pid=%s level=%s start=%s worktree=%s\n' "$$" "$level" "$(gate_now)" "$(pwd -P)" >"$gate_slot_held"
  gate_slot_owner=$$
  export GATE_SLOT_HELD="$dir" GATE_SLOT_OWNER=$$
}

# Clears this gate's record (the lock itself goes with the shell's fd 9). Best-effort: it runs as
# the EXIT trap, and failing to clear a record (slot dir removed meanwhile) must not change the
# gate's exit status; a stale record is not listed once its pid is dead.
gate_slot_release() {
  if [[ -n "$gate_slot_held" ]]; then { : >"$gate_slot_held"; } 2>/dev/null || true; fi
  gate_slot_held=""
}

# gate_slot_owner_check <phase>: in the gate body, exit 1 before <phase> when the shell that holds
# the slot is gone (kill -9): the rest of the gate would otherwise run without a slot.
gate_slot_owner_check() {
  [[ -z "$gate_slot_owner" ]] && return 0
  gate_pid_alive "$gate_slot_owner" && return 0
  echo "gate: the slot holder (pid $gate_slot_owner) is gone; stopping before: $1" >&2
  exit 1
}

# A8: cap cargo build jobs, nextest threads and doctest threads at max(1, ncpu / GATE_SLOTS),
# unless the caller set them. Exported, so children (guest builds in tests) inherit the cap.
gate_slot_cap() {
  local ncpu cap
  ncpu="$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 1)"
  [[ "$ncpu" =~ ^[0-9]+$ ]] || ncpu=1
  cap=$((ncpu / 10#${GATE_SLOTS:-2}))
  ((cap >= 1)) || cap=1
  export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$cap}"
  export NEXTEST_TEST_THREADS="${NEXTEST_TEST_THREADS:-$cap}"
  export RUST_TEST_THREADS="${RUST_TEST_THREADS:-$cap}"
}

# ---------------------------------------------------------------------------------------------
# Disk floor (A10)

# gate_disk_check <target-dir>: exit 1 when the filesystem holding <target-dir> (or its nearest
# existing parent) has less than GATE_MIN_FREE_GB (default 30) free.
gate_disk_check() {
  local probe="$1" min kb gb
  min=$((10#${GATE_MIN_FREE_GB:-30}))
  while [[ ! -e "$probe" ]]; do probe="$(dirname "$probe")"; done
  probe="$(cd "$probe" 2>/dev/null && pwd -P || printf '%s' "$probe")"
  kb="$(df -Pk "$probe" 2>/dev/null | awk 'NR == 2 { print $4 }')" || kb=""
  [[ "$kb" =~ ^[0-9]+$ ]] || { echo "gate: warning: cannot read the free space of $probe; not checked" >&2; return 0; }
  gb=$((kb / 1024 / 1024))
  if ((kb < min * 1024 * 1024)); then
    cat >&2 <<EOF
gate: only ${gb} GB free on the filesystem holding $probe (the cargo target dir or its nearest
existing parent); GATE_MIN_FREE_GB is ${min}. Not building. Free space first, e.g.:
  - scripts/clean-targets --dry-run, then scripts/clean-targets (finished worktrees' target/
    dirs, old review copies, gate-pr leftovers, an oversized gate-pr target)
  - target/ dirs of finished worktrees (cargo clean there, or git worktree remove the worktree)
  - the gate-pr target: $(gate_cache_home)/reasoning-cache/gate-pr-target
EOF
    exit 1
  fi
}

# ---------------------------------------------------------------------------------------------
# gate-pr target lock (A1, A2)

# gate_target_lock <target-dir> <pr>: create <target-dir>, set gate_target_path to its physical
# path (build there: one dir named two ways is one lock), block until fd 8 holds the exclusive lock
# <physical path>.lock (next to the target, so cleaning the target keeps it), then record this run
# as the holder. Reports the holder when it starts waiting and every GATE_REPORT_INTERVAL seconds.
# No time limit: the holder's gate (and its children) end.
gate_target_path=""
gate_target_lock() {
  local target pr="$2" lock rec pid state now next report
  target="$(gate_phys_dir "$1")" || { echo "gate-pr: cannot create $1" >&2; exit 1; }
  gate_target_path="$target"
  lock="$target.lock"
  exec 8>>"$lock" || { echo "gate-pr: cannot open $lock" >&2; exit 1; }
  report=$((10#${GATE_REPORT_INTERVAL:-30}))
  next=0
  while :; do
    local rc=0; gate_trylock 8 || rc=$?
    ((rc == 0)) && break
    ((rc == 1)) || { echo "gate-pr: cannot lock $lock (exit $rc)" >&2; exit 1; }
    now=$(date +%s)
    if ((now >= next)); then
      rec="$(head -n 1 "$lock" 2>/dev/null || true)"
      pid="$(printf '%s' "$rec" | sed -n 's/.* pid \([0-9][0-9]*\) .*/\1/p')"
      if gate_pid_alive "$pid"; then state="running"
      elif [[ -n "$pid" ]]; then state="not running: a process its gate started still holds the lock"
      else state="no record yet"; fi
      echo "gate-pr: waiting for the target lock $lock, held by ${rec:-an unrecorded run} ($state)" >&2
      next=$((now + (report > 0 ? report : 1)))
    fi
    gate_poll_sleep
  done
  printf 'PR #%s pid %s since %s\n' "$pr" "$$" "$(gate_now)" >"$lock"
}

# ---------------------------------------------------------------------------------------------
# Pass stamp (B8): the rule shared by scripts/pre-push-gate and the SubagentStop hook (A11).

# gate_stamp_file: where a passing gate test writes its stamp (scripts/gate) and the hooks read it.
gate_stamp_file() { printf '%s/gate-stamp/test\n' "$(gate_target_dir)"; }

# gate_worktree_tree: run in the repository root. Prints the tree of the working tree (tracked and
# untracked files, minus ignored ones), via a throwaway index so the real index is untouched. The
# first field of the stamp key (scripts/gate) and what scripts/pre-push-gate compares a pushed
# ref's tree with.
gate_worktree_tree() {
  local tmp tree
  tmp="$(mktemp "${TMPDIR:-/tmp}/gate-index.XXXXXX")" || return 1
  GIT_INDEX_FILE="$tmp" git read-tree HEAD &&
    GIT_INDEX_FILE="$tmp" git add -A &&
    tree="$(GIT_INDEX_FILE="$tmp" git write-tree)" || { rm -f "$tmp"; return 1; }
  rm -f "$tmp"
  printf '%s\n' "$tree"
}

# gate_stamp_matches [tree]: run in the repository root. 0 when <target>/gate-stamp/test equals
# the stamp key of the working tree (scripts/gate --stamp-key) and, if <tree> is given, the
# working tree is that tree.
gate_stamp_matches() {
  local f key stamp
  f="$(gate_stamp_file)"
  [[ -f "$f" ]] || return 1
  key="$(scripts/gate --stamp-key 2>/dev/null)" || return 1
  stamp="$(cat "$f")"
  [[ -n "$key" && "$key" == "$stamp" ]] || return 1
  [[ -z "${1:-}" || "${key%% *}" == "$1" ]]
}
