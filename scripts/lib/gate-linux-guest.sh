# shellcheck shell=bash
# The guest side of scripts/gate-linux. gate-linux reads this file from beside itself on the host
# (never from the commit it gates; the guest checkout is that commit) and passes its text to the
# guest, which runs it under the supervisor as `bash -c "$guest" gate-linux <args>`: $1 sha,
# $2 level, $3 umask, $4 checkout, $5 bundle, $6 adopt, $7 lock, $8 seconds to wait for the lock,
# $9 the gate's free-disk floor in GB, $10 the gate's time limit in seconds, $11 the supervisor
# (perl). Its last line is the architecture; its exit status is the gate's (or 80+ for a setup
# failure).
set -uo pipefail
sha="$1" level="$2" mask="$3" dir="$4" bundle="$5" adopt="$6" lock="$7" wait="$8" minfree="$9"
limit="${10}" super="${11}"
fail() { echo "gate-linux: $2" >&2; exit "$1"; }
case "$dir" in "~/"*) dir="$HOME/${dir#\~/}" ;; esac
case "$lock" in "~/"*) lock="$HOME/${lock#\~/}" ;; esac
dir="$(realpath -m "$dir")" || fail 90 "cannot resolve $dir"
home="$(realpath -m "$HOME")"
[ "$dir" != / ] || fail 90 "refusing / as the checkout"
case "$home/" in "$dir"/*) fail 90 "$dir is the home directory or one of its ancestors" ;; esac
probe="$dir"
while [ ! -e "$probe" ]; do probe="$(dirname "$probe")"; done
fstype="$(stat -f -c %T "$probe")" || exit 91
case "$fstype" in
  virtiofs|fuse*|9p|v9fs|nfs*|smb*|cifs) fail 92 "$dir is on $fstype, not the guest disk" ;;
esac
. "$HOME/.cargo/env" || exit 93
# One run at a time per guest: the lock is held (fd 9) until this shell exits, across the
# checkout, the gate and the re-check below.
mkdir -p "$(dirname "$lock")" && exec 9>>"$lock" || fail 89 "cannot open the lock $lock"
if ! flock -n 9; then
  echo "gate-linux: another run holds $lock; waiting up to ${wait}s" >&2
  flock -w "$wait" 9 || fail 89 "timed out after ${wait}s waiting for the lock $lock"
fi
# Git runs without fsmonitor and with an empty hooks directory owned by this script, so a hook
# in the checkout never runs. (Filters and other config of the checkout are trusted: the
# checkout belongs to this script.)
nohooks="$(dirname "$lock")/gate-linux-no-hooks"
mkdir -p "$nohooks" || exit 94
[ -z "$(ls -A "$nohooks")" ] || fail 94 "$nohooks must be empty"
g() { git -c core.fsmonitor=false -c core.hooksPath="$nohooks" "$@"; }
marker="$dir/.git/gate-linux-checkout"
if [ -f "$marker" ]; then
  :
elif [ -d "$dir/.git" ] && [ "$adopt" = 1 ]; then
  echo "gate-linux: adopting the existing checkout $dir (GATE_LINUX_ADOPT=1)" >&2
  : >"$marker" || exit 94
elif [ ! -e "$dir" ] || [ -z "$(ls -A "$dir")" ]; then
  mkdir -p "$dir" && g init --quiet "$dir" && : >"$marker" || exit 94
else
  fail 94 "$dir exists, is not empty and was not created by gate-linux; give another GATE_LINUX_CHECKOUT, or set GATE_LINUX_ADOPT=1 if it is a disposable checkout of this repository"
fi
cd "$dir" || exit 94
g fetch --quiet "$bundle" refs/heads/gate-linux || exit 95
[ "$(g rev-parse FETCH_HEAD)" = "$sha" ] || fail 96 "bundle is not $sha"
g checkout --quiet --force --detach "$sha" || exit 97
g clean --quiet -ffd || exit 97
verify() {
  local head
  head="$(g rev-parse HEAD)"
  [ "$head" = "$sha" ] || { echo "gate-linux: $1: HEAD is $head, expected $sha" >&2; return 1; }
  [ -z "$(g status --porcelain)" ] || { echo "gate-linux: $1: checkout is not clean" >&2; g status --short >&2; return 1; }
}
verify "before the gate" || exit 98
umask "$mask"
echo "gate-linux: scripts/gate $level at $sha in $dir, umask $(umask), GATE_MIN_FREE_GB=$minfree, $(rustc -V)"
# fd 9 (the lock) is closed for the gate, so a stray process it leaves behind cannot keep the
# lock after this shell exits. Its supervisor enforces the time limit (B14); the host side is
# watched by the supervisor around this whole script.
GATE_MIN_FREE_GB="$minfree" perl -e "$super" "$limit" 0 scripts/gate "$level" </dev/null 9>&-
rc=$?
verify "after the gate" || rc=99
echo "arch=$(uname -m)"
exit "$rc"
