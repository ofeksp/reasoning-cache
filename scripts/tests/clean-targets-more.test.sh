#!/usr/bin/env bash
# gate-weight: 45
# Tests for scripts/clean-targets, part 3 of 3 (tooling/04 A5): the caller's cwd (G14), lsof
# failing, a symlinked TMPDIR (G3), a truncated gh list (G15), a waiting gate-pr run and the
# gate-pr target cap (B3, B4), an upstream outside the fetch refspec (G10), and finished worktrees
# (tooling/04 A1: HEAD in origin/main, clean, any branch). The base commit ignores target/ as the
# real repository does (CT_IGNORE_TARGET). Fixture: clean-targets.fixture.sh.
# Run: scripts/tests/clean-targets-more.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
# shellcheck source=clean-targets.fixture.sh
CT_IGNORE_TARGET=1
. "$(dirname "$0")/clean-targets.fixture.sh"

decoys
# PRs for gh: four lines, so that CLEAN_GH_LIMIT=3 truncates what G15 appends.
{
  echo "23${tab}MERGED${tab}r23${tab}$FAKE${tab}false"
  echo "11${tab}MERGED${tab}x${tab}$FAKE${tab}false"
  echo "12${tab}OPEN${tab}y${tab}$FAKE${tab}false"
  echo "13${tab}OPEN${tab}z${tab}$FAKE${tab}false"
} >"$STUB/prs"
# G15: merged, but its PR is past the end of a truncated gh list.
mkwt oldmerged --push
mktarget "$wts/oldmerged/target"
# Untracked work: so only the merged-PR lookup (G15), never the finished rule (A1), may clean it.
echo wip >"$wts/oldmerged/wip.txt"
g -C "$t/hub" fetch -q origin
g -C "$t/hub" merge -q --no-ff -m "Merge PR 40" "origin/oldmerged"
g -C "$t/hub" push -q origin main
# The gate-pr target (2 MB) with its lock file.
gpt="$cache/gate-pr-target"
mktarget "$gpt"
dd if=/dev/zero of="$gpt/debug/deps/libmore.rlib" bs=1024 count=1024 2>/dev/null
backdate "$gpt"
: >"$gpt.lock"

# --- G14: in a full run, the invoking shell's cwd keeps its worktree in use -----------------------
mkwt callercwd --old; mktarget "$wts/callercwd/target"; backdate "$wts/callercwd"
set +e; (ulimit -n 200; cd "$wts/callercwd" && "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/caller.out" 2>&1; set -e
exists "$wts/callercwd/target/debug/deps/libbig.rlib" && grep -F "$wts/callercwd" "$t/caller.out" | grep -qi "current directory" &&
  ok "G14: a full run does not exempt its caller's cwd" || bad "G14: caller's worktree target deleted" "$t/caller.out"

# --- lsof failing: in use, fail closed --------------------------------------------------------------
mkwt nolsof --old; mktarget "$wts/nolsof/target"; backdate "$wts/nolsof"
mkdir -p "$t/nolsof-bin"; printf '#!/bin/sh\nexit 1\n' >"$t/nolsof-bin/lsof"; chmod +x "$t/nolsof-bin/lsof"
set +e; (cd "$repo" && PATH="$t/nolsof-bin:$PATH" exec "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/nolsof.out" 2>&1; set -e
exists "$wts/nolsof/target/debug/deps/libbig.rlib" && grep -F "$wts/nolsof" "$t/nolsof.out" | grep -qi "cannot list" &&
  ok "in use: when no process cwd can be listed, the target is kept" || bad "in use: lsof failure" "$t/nolsof.out"

# --- G3: TMPDIR as a symlinked (logical) path; lsof reports physical paths -------------------------
ln -s "$tmp" "$t/tmplink"
rcopy review-ln-23
(cd "$t/tmplink/review-ln-23/sub" && exec perl -e "$hold_pl") &
lnpid=$!; pids+=("$lnpid")
set +e; (cd "$repo" && TMPDIR="$t/tmplink" exec "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/alias.out" 2>&1; set -e
[[ -d "$tmp/review-ln-23" ]] && grep -F "review-ln-23" "$t/alias.out" | grep -qi "current directory" &&
  ok "G3: TMPDIR via a symlink: a copy with a process inside is kept (physical paths compared)" || bad "G3: alias" "$t/alias.out"
kill -9 "$lnpid" 2>/dev/null || true; wait "$lnpid" 2>/dev/null || true

# --- G15: a truncated gh list: PRs past its end are asked for directly ------------------------------
rcopy review-rt-41
exists "$wts/oldmerged/target/debug/deps/libbig.rlib" && ok "G15: before the case, the merged worktree's target is still there" ||
  bad "G15: fixture: oldmerged's target already gone"
# Appended past CLEAN_GH_LIMIT=3: found only by asking gh directly.
echo "40${tab}MERGED${tab}oldmerged${tab}$(tip oldmerged)${tab}false" >>"$STUB/prs"
echo "41${tab}MERGED${tab}r41${tab}$FAKE${tab}false" >>"$STUB/prs"
set +e; (cd "$repo" && CLEAN_GH_LIMIT=3 exec "$scripts/clean-targets" --gate-pr-cap-gb 100) >"$t/limit.out" 2>&1; set -e
[[ ! -e "$wts/oldmerged/target" && ! -e "$tmp/review-rt-41" ]] && grep -qF "deleted $wts/oldmerged/target (merged: PR #40" "$t/limit.out" &&
  ok "G15: a merged worktree and a merged PR's copy past the end of the list are still recognised" || bad "G15" "$t/limit.out"

# --- B3: a gate-pr run waiting for a slot is kept; B4: gate-pr target cap -----------------------
g -C "$repo" push -q origin "$base:refs/pull/31/head"
echo "$base" >"$STUB/head-31"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; '"$hold_pl" "$slots/slot-1" &
hpid=$!; pids+=("$hpid")
waitfile "$slots/slot-1.raw" || bad "fixture: raw slot holder never started"
(cd "$repo" && exec "$repo/scripts/gate-pr" 31 test) >"$t/gpwait.out" 2>&1 &
gpid=$!; pids+=("$gpid")
i=0; until grep -q "waiting for one of" "$t/gpwait.out" 2>/dev/null || ((i++ > 300)); do sleep 0.1; done
wdir="$(find "$tmp" -maxdepth 1 -type d -name 'gate-pr-31.*' | head -1)"
[[ -n "$wdir" ]] || bad "fixture: waiting gate-pr has no dir" "$t/gpwait.out"
backdate "$wdir" "$wdir.log" # only the alive mark keeps it
run_ct gpwait-ct.out --gate-pr-cap-gb 100
[[ -n "$wdir" && -d "$wdir" ]] && grep -F "$wdir" "$t/gpwait-ct.out" | grep -qi "alive" &&
  ok "B3: a gate-pr dir whose run waits for a slot is kept (its run is alive)" || bad "B3: waiting gate-pr dir" "$t/gpwait-ct.out"
kill -9 "$hpid" 2>/dev/null || true; wait "$hpid" 2>/dev/null || true
set +e; wait "$gpid"; rg=$?; set -e
[[ $rg == 0 ]] || bad "fixture: the waiting gate-pr did not pass once the slot was free (exit $rg)" "$t/gpwait.out"

# B4: with the target lock held, the trim is skipped with a message.
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; '"$hold_pl" "$gpt.lock" &
lpid=$!; pids+=("$lpid")
waitfile "$gpt.lock.raw" || bad "fixture: target lock holder never started"
run_ct cap-held.out --gate-pr-cap-gb 0
exists "$gpt/debug/deps/libbig.rlib" && grep -qi "gate-pr.*lock\|lock.*gate-pr" "$t/cap-held.out" &&
  ok "B4: gate-pr target above the cap with its lock held: skipped with a message" || bad "B4: held" "$t/cap-held.out"
kill -9 "$lpid" 2>/dev/null || true; wait "$lpid" 2>/dev/null || true
rm -f "$gpt.lock.raw"
# (G5) with a du that prints its total and then fails, as on an unreadable subdirectory.
mkdir -p "$t/du-bin"; printf '#!/bin/sh\n"%s" "$@"\nexit 1\n' "$(command -v du)" >"$t/du-bin/du"; chmod +x "$t/du-bin/du"
set +e; (cd "$repo" && PATH="$t/du-bin:$PATH" exec "$scripts/clean-targets" --gate-pr-cap-gb 0) >"$t/cap.out" 2>&1; set -e
[[ ! -e "$gpt/debug" && -e "$gpt.lock" ]] && ok "B4: gate-pr target above the cap emptied; its lock file survives" ||
  bad "B4: trim: $(ls -R "$gpt" 2>&1 | head -5)" "$t/cap.out"
grep -q "freed" "$t/cap.out" && ! grep -qi "syntax error" "$t/cap.out" && ok "G5: a failing du still gives one size; the run completes" ||
  bad "G5: failing du" "$t/cap.out"
set +e; (cd "$repo" && GATE_PR_TARGET_DIR="$gpt" exec "$repo/scripts/gate-pr" 31 test) >"$t/gpafter.out" 2>&1; rg=$?; set -e
[[ $rg == 0 ]] && ok "B4: the next gate-pr run on the trimmed target works" || bad "B4: gate-pr after trim exit $rg" "$t/gpafter.out"

# --- G10: an upstream that origin's fetch refspec does not cover is never "gone" ------------------
mkwt narrow --push
mktarget "$wts/narrow/target"
g -C "$repo" config --replace-all remote.origin.fetch '+refs/heads/main:refs/remotes/origin/main'
g -C "$repo" update-ref -d refs/remotes/origin/narrow # missing locally, though origin still has it
run_ct narrow.out --gate-pr-cap-gb 100
g -C "$repo" config --replace-all remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*'
exists "$wts/narrow/target/debug/deps/libbig.rlib" && ok "G10: an upstream outside origin's fetch refspec is not gone" ||
  bad "G10: narrow refspec" "$t/narrow.out"


# --- tooling/04 A1: finished worktrees (HEAD in origin/main, clean), whatever their branch --------
g -C "$repo" fetch -q origin
main_tip="$(g -C "$repo" rev-parse refs/remotes/origin/main)"
# finwt <name> <commit>: a worktree on a new branch (no PR) at <commit>, with a quiet target.
finwt() { g -C "$repo" worktree add -q -b "$1" "$wts/$1" "$2"; mktarget "$wts/$1/target"; }
finwt fin "$base"           # an ancestor of origin/main
finwt fintip "$main_tip"    # origin/main itself
g -C "$repo" worktree add -q --detach "$wts/findetached" "$base"; mktarget "$wts/findetached/target"
finwt finuntracked "$base"; echo scratch >"$wts/finuntracked/notes.txt"
finwt finmodified "$base"; echo changed >>"$wts/finmodified/file"
finwt finstaged "$base"; echo staged >"$wts/finstaged/new.txt"; g -C "$wts/finstaged" add new.txt
mkwt finunpushed; mktarget "$wts/finunpushed/target"
finwt finlocked "$base"; g -C "$repo" worktree lock "$wts/finlocked"
finwt finlockedr "$base"; g -C "$repo" worktree lock --reason "on a USB disk" "$wts/finlockedr"
# Locked after the worktrees were listed: the gh stub locks it on clean-targets' first gh call.
finwt finlocklate "$base"
finwt finbisect "$base"; g -C "$wts/finbisect" bisect start -q 2>/dev/null || g -C "$wts/finbisect" bisect start >/dev/null
for op in rebase-merge rebase-apply MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD sequencer; do
  w="fin-$op"; finwt "$w" "$base"
  p="$(g -C "$wts/$w" rev-parse --path-format=absolute --git-path "$op")"
  case "$op" in rebase-* | sequencer) mkdir -p "$p" ;; *) echo "$base" >"$p" ;; esac
done
finwt fincwd "$base"; mkdir -p "$wts/fincwd/sub"
(cd "$wts/fincwd/sub" && exec perl -e "$hold_pl") &
fincwd_pid=$!; pids+=("$fincwd_pid")
finwt finfresh "$base"; touch "$wts/finfresh/target/debug/deps/libbig.rlib"
fin_gone=(fin fintip findetached)
fin_kept=(finuntracked finmodified finstaged finunpushed finlocked finlockedr finlocklate finbisect fin-rebase-merge
  fin-rebase-apply fin-MERGE_HEAD fin-CHERRY_PICK_HEAD fin-REVERT_HEAD fin-sequencer)
# A .gitignore in a finished target that links outside it: the deletion's marker never writes
# through it (Codex r1 blocker 1). One symlink, one hard link, to sentinels outside the worktree.
finwt finlink "$base"; echo keep-symlink >"$t/sentinel-sym"; ln -s "$t/sentinel-sym" "$wts/finlink/target/.gitignore"
finwt finhard "$base"; echo keep-hard >"$t/sentinel-hard"; ln "$t/sentinel-hard" "$wts/finhard/target/.gitignore"
backdate "$wts/finlink/target" "$wts/finhard/target"
fin_gone+=(finlink finhard)

# --dry-run reports the new reason and deletes nothing.
run_ct findry.out --dry-run --gate-pr-cap-gb 100
n=0; for w in "${fin_gone[@]}"; do has findry.out "would delete $wts/$w/target (in origin/main" && n=$((n + 1)); done
[[ $n == ${#fin_gone[@]} && -f "$wts/fin/target/debug/deps/libbig.rlib" ]] &&
  ok "A1: --dry-run reports 'in origin/main' and deletes nothing" || bad "A1: dry-run ($n)" "$t/findry.out"
# Without a fresh fetch the rule does not apply (fail closed).
g -C "$repo" remote set-url origin "$t/no-such-origin.git"
run_ct finnofetch.out --gate-pr-cap-gb 100
g -C "$repo" remote set-url origin "$t/origin.git"
[[ $rc != 0 && -f "$wts/fin/target/debug/deps/libbig.rlib" && -f "$wts/fintip/target/debug/deps/libbig.rlib" ]] &&
  ok "A1: the fetch fails -> finished worktrees kept, non-zero exit" || bad "A1: no fetch, exit $rc" "$t/finnofetch.out"

printf '%s\n' "$wts/finlocklate" >"$STUB/lock-on-gh"
run_ct fin.out --gate-pr-cap-gb 100
for w in "${fin_gone[@]}"; do
  [[ ! -e "$wts/$w/target" && -d "$wts/$w" ]] && has fin.out "deleted $wts/$w/target (in origin/main" &&
    ok "A1: $w (clean, HEAD in origin/main, no PR) target deleted with 'in origin/main'; worktree kept" ||
    bad "A1: $w not deleted as finished" "$t/fin.out"
done
for w in "${fin_kept[@]}"; do
  exists "$wts/$w/target/debug/deps/libbig.rlib" && ! has fin.out "$wts/$w/target (in origin/main" &&
    ok "A1: $w kept" || bad "A1: $w deleted" "$t/fin.out"
done
for w in fincwd:"current directory" finfresh:"written in the last"; do
  n="${w%%:*}" why="${w#*:}"
  exists "$wts/$n/target/debug/deps/libbig.rlib" && grep -F "$wts/$n/target" "$t/fin.out" | grep -qi "$why" &&
    ok "A1: $n kept while in use ($why)" || bad "A1: $n in use" "$t/fin.out"
done
g -C "$repo" worktree list --porcelain | grep -qF "$wts/finlocked" && [[ -d "$wts/fin" && -d "$wts/fintip" ]] &&
  ok "A1: worktrees are never removed" || bad "A1: a worktree was removed"
[[ "$(cat "$t/sentinel-sym")" == keep-symlink && "$(cat "$t/sentinel-hard")" == keep-hard ]] &&
  ok "A1: a target .gitignore linked outside (symlink, hard link): the deletion never writes through it" ||
  bad "A1: sentinel written: $(cat "$t/sentinel-sym") / $(cat "$t/sentinel-hard")" "$t/fin.out"
# M5/09b B3: finished worktrees are also listed as stale, with the usual fields and a reason
# naming the rule; freed in this run (fin.out) or earlier (fin2.out: no target/ left), each once.
# stale_entry <out> <worktree>: its entry (path line and the two field lines) in the stale list.
stale_entry() { sed -n '/stale worktrees/,$p' "$t/$1" | grep -A2 -x "  $2"; }
stale_ok() { # <out> <worktree>: listed exactly once, as finished, with branch/activity/state fields
  local e; e="$(stale_entry "$1" "$2")"
  [[ "$(sed -n '/stale worktrees/,$p' "$t/$1" | grep -cx "  $2")" == 1 ]] &&
    grep -q "^    branch .*: finished (contained in origin/main); last activity [0-9-]* [0-9:]*$" <<<"$e" &&
    grep -q "^    uncommitted changes: no; unpushed commits: [0-9]*$" <<<"$e"
}
for w in "${fin_gone[@]}"; do
  stale_ok fin.out "$wts/$w" && ok "09b B3: $w, its target freed this run, is listed as stale: finished (contained in origin/main)" ||
    bad "09b B3: $w not listed as finished (freed now)" "$t/fin.out"
done
for w in finuntracked finmodified finunpushed finlocked fin-MERGE_HEAD; do
  ! stale_entry fin.out "$wts/$w" | grep -q finished && ok "09b B3: $w (not finished) is not listed as finished" ||
    bad "09b B3: $w listed as finished" "$t/fin.out"
done
# A finished worktree that never had a target/ is listed the same way.
g -C "$repo" worktree add -q -b finnotarget "$wts/finnotarget" "$base"
run_ct fin2.out --gate-pr-cap-gb 100
for w in fin fintip findetached finnotarget; do
  [[ ! -e "$wts/$w/target" ]] && stale_ok fin2.out "$wts/$w" &&
    ok "09b B3: $w, no target/ left (freed earlier or never built), is listed as stale: finished" ||
    bad "09b B3: $w not listed as finished (freed earlier)" "$t/fin2.out"
done
dups="$(sed -n '/stale worktrees/,$p' "$t/fin2.out" | grep -E '^  /' | LC_ALL=C sort | uniq -d)"
[[ -z "$dups" ]] && ok "09b B3: no worktree is listed twice" || bad "09b B3: listed twice: $dups" "$t/fin2.out"
[[ -d "$wts/finnotarget" && -d "$wts/fin" ]] && g -C "$repo" worktree list --porcelain | grep -qF "$wts/finnotarget" &&
  ok "09b B3: listing removes nothing" || bad "09b B3: a listed worktree was removed"
kill -9 "$fincwd_pid" 2>/dev/null || true; wait "$fincwd_pid" 2>/dev/null || true

# A narrow fetch refspec that leaves a stale origin/main after origin's main was rewound: the
# finished rule reads origin's main fetched explicitly, so a commit only in the dropped history
# is not "in origin/main" (Codex r1 major 8).
g -C "$t/hub" fetch -q origin; g -C "$t/hub" checkout -q main; g -C "$t/hub" reset -q --hard origin/main
echo rewound >"$t/hub/rewound.txt"; (cd "$t/hub" && g add -A && g commit -qm "to be rewound" && g push -q origin main)
g -C "$t/hub" push -q origin main:refs/heads/narrowonly
g -C "$repo" fetch -q origin
dropped="$(g -C "$repo" rev-parse refs/remotes/origin/main)"
finwt finrewound "$dropped"
g -C "$t/hub" push -q -f origin "$dropped~1:refs/heads/main"
g -C "$repo" config --replace-all remote.origin.fetch '+refs/heads/narrowonly:refs/remotes/origin/narrowonly'
run_ct rewound.out --gate-pr-cap-gb 100
g -C "$repo" config --replace-all remote.origin.fetch '+refs/heads/*:refs/remotes/origin/*'
exists "$wts/finrewound/target/debug/deps/libbig.rlib" && [[ "$(g -C "$repo" rev-parse refs/remotes/origin/main)" == "$(g -C "$repo" rev-parse "$dropped~1")" ]] &&
  ok "A1: origin's main rewound, narrow refspec: a commit only in the dropped history is not finished" ||
  bad "A1: rewound main" "$t/rewound.out"
exists "$repo/target/debug/deps/libbig.rlib" && ok "A1: the main checkout's target (at origin/main) is never touched" ||
  bad "A1: main checkout target deleted"

decoys_ok && ok "Bounds: decoys survive every run" || bad "Bounds: decoy touched at the end"
exit "$fail"
