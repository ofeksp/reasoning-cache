#!/usr/bin/env bash
# gate-weight: 6
# Tests for `scripts/gate live lite` (slice M5/04, D62, A1, A3, A3a): the opt-in, the usage
# errors, the one non-cumulative cargo call, the default cap, that `.env` is never read, that no
# other level reaches the live-lite test, and the static checks (nothing else names it; the
# agents' deny covers it). Stub cargo/rustc on PATH; the gate runs in a throwaway repo with its own
# HOME, so no real build runs and nothing is ever sent.
# Run: scripts/tests/gate-live-lite.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd -P)"
t="$(cd "$(mktemp -d)" && pwd -P)"
rpid=""
cleanup() { [[ -z "$rpid" ]] || kill -9 "$rpid" 2>/dev/null || true; rm -rf "$t"; }
trap cleanup EXIT
# Isolate from CI, the job cap of the enclosing gate's slot, and any live settings.
unset CI CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS RUSTFLAGS
unset ARC_LIVE ARC_BUDGET_USD ANTHROPIC_API_KEY
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 STUB_LOG="$t/cargo.log"
mkdir -p "$HOME" "$TMPDIR" "$t/bin"
sentinel="SENTINEL-KEY-from-dotenv-7f2c"

# Stub cargo: one line per call with its arguments, the cap it sees and whether the sentinel is
# anywhere in its environment.
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
leak=no; env | grep -q "SENTINEL-KEY-from-dotenv" && leak=yes
printf '%s|budget=%s|leak=%s\n' "$*" "${ARC_BUDGET_USD-<unset>}" "$leak" >>"$STUB_LOG"
[[ "${1:-}" == -V ]] && echo "cargo 0.0.0 (stub)"
# `gate full` (and so `live`) first checks cargo-deny against the CI pin (tooling/04 A7).
[[ "${1:-} ${2:-}" == "deny --version" ]] && echo "cargo-deny $DENY_PIN"
# `gate full`'s candle target check (D63 h) needs a resolved arc-cli tree: candle only for x86_64.
if [[ "${1:-}" == tree ]]; then
  echo "arc-cli v0.1.0"; [[ "$*" == *x86_64* ]] && echo "candle-core v0.11.1"
fi
exit 0
EOF
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
printf '#!/bin/sh\nexit 0\n' >"$t/bin/cargo-nextest"
for tool in cargo-machete cargo-deny gitleaks zig; do cp "$t/bin/cargo-nextest" "$t/bin/$tool"; done
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

repo="$t/repo"
mkdir -p "$repo/scripts"
cp "$here/../gate" "$repo/scripts/gate"
cp -R "$here/../lib" "$repo/scripts/lib"
mkdir -p "$repo/.github/workflows"; cp "$root/.github/workflows/ci.yml" "$repo/.github/workflows/"
DENY_PIN="$(bash -c '. "$1" && deny_pin "$2"' x "$here/../lib/deny-pin.sh" "$root/.github/workflows/ci.yml")"
export DENY_PIN
# A key in .env: the gate must never read it (A3).
printf 'ANTHROPIC_API_KEY=%s\nARC_LIVE=1\n' "$sentinel" >"$repo/.env"
printf '.env\n' >"$repo/.gitignore"
git -C "$repo" init -q
git -C "$repo" add -A
git -C "$repo" -c user.name=t -c user.email=t@t.invalid commit -qm init
cd "$repo"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
run() { # name: run the rest with a fresh cargo log; exit in $rc, output in $t/<name>.out
  local name="$1"; shift
  : >"$STUB_LOG"
  set +e; "$@" >"$t/$name.out" 2>&1; rc=$?; set -e
}
calls() { wc -l <"$STUB_LOG" | tr -d ' '; }
live_calls() { grep -c -e '--run-ignored' -e e2e_live_lite "$STUB_LOG" || true; }

# --- A1: without ARC_LIVE=1, `live lite` refuses (exit 2, names ARC_LIVE=1) before any cargo call.
for v in "" 0 yes; do
  run nolive env ARC_LIVE="$v" scripts/gate live lite
  [[ $rc == 2 && $(calls) == 0 ]] && grep -q "ARC_LIVE=1" "$t/nolive.out" &&
    ok "live lite with ARC_LIVE='$v': exit 2, names ARC_LIVE=1, no cargo call" ||
    bad "live lite with ARC_LIVE='$v': exit $rc, $(calls) cargo calls" "$t/nolive.out" "$STUB_LOG"
done

# --- A1: any other argument after `live` is a usage error (64), with or without ARC_LIVE=1.
for args in "live foo" "live lite extra" "live Lite" "live --lite" "live ''"; do
  eval "set -- $args"
  run usage env ARC_LIVE=1 scripts/gate "$@"
  [[ $rc == 64 && $(calls) == 0 ]] && grep -q "live \[lite\]" "$t/usage.out" &&
    ok "scripts/gate $args: usage error 64, no cargo call" ||
    bad "scripts/gate $args: exit $rc, $(calls) cargo calls" "$t/usage.out" "$STUB_LOG"
done

# --- A1, A4: with ARC_LIVE=1, exactly one cargo call, which runs only e2e_live_lite's ignored
# tests; not cumulative (no fmt, clippy or tests first); the cap defaults to 0.25.
run lite env ARC_LIVE=1 scripts/gate live lite
want="nextest run -p arc-build --all-features --locked --no-tests=fail --run-ignored only -E binary(=e2e_live_lite) --no-capture --retries 0|budget=0.25|leak=no"
[[ $rc == 0 && $(calls) == 1 && "$(cat "$STUB_LOG")" == "$want" ]] &&
  ok "live lite: one cargo call, only e2e_live_lite's ignored tests, no retries, ARC_BUDGET_USD=0.25" ||
  bad "live lite: exit $rc" "$t/lite.out" "$STUB_LOG"
grep -q PASS "$t/lite.out" && ok "live lite reports PASS" || bad "live lite: no PASS" "$t/lite.out"
run lite5 env ARC_LIVE=1 ARC_BUDGET_USD=5 scripts/gate live lite
grep -q "budget=5|" "$STUB_LOG" && [[ $(calls) == 1 ]] &&
  ok "live lite passes a set ARC_BUDGET_USD to the test (which clamps it to 0.25)" ||
  bad "live lite with ARC_BUDGET_USD=5" "$t/lite5.out" "$STUB_LOG"

# --- A3 (Codex B4): a key misplaced into ARC_BUDGET_USD is passed to the test (which refuses it
# by name) but never printed by the gate.
run litekey env ARC_LIVE=1 ARC_BUDGET_USD="$sentinel" scripts/gate live lite
grep -q "$sentinel" "$t/litekey.out" && bad "the gate printed ARC_BUDGET_USD's value" "$t/litekey.out" ||
  ok "the gate never prints ARC_BUDGET_USD's value"

# --- A3: .env is never read: its sentinel is in no output and no cargo environment.
for name in nolive usage lite lite5; do
  if grep -q "$sentinel" "$t/$name.out"; then bad "the .env sentinel is in the output of $name" "$t/$name.out"; fi
done
sed -i.bak "/budget=$sentinel/d" "$STUB_LOG" 2>/dev/null; rm -f "$STUB_LOG.bak"
grep -q "leak=yes" "$STUB_LOG" && bad "the .env sentinel reached cargo's environment" "$STUB_LOG" ||
  ok ".env is not read: its sentinel is in no output or cargo environment"

# --- A1: it takes a gate slot like `live`: with the only slot held elsewhere it waits (here:
# GATE_SLOT_WAIT=0, exit 75) and makes no cargo call.
slot="$XDG_CACHE_HOME/reasoning-cache/gate-slots/slot-1"
mkdir -p "$(dirname "$slot")"
perl -e 'use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die; flock($f, LOCK_EX) or die;
  open(my $m, ">", "$ARGV[0].raw") or die; close $m; sleep 30' "$slot" &
rpid=$!
i=0; while [[ ! -e "$slot.raw" ]] && ((i++ < 600)); do sleep 0.05; done
run slot env ARC_LIVE=1 GATE_SLOT_WAIT=0 scripts/gate live lite
[[ $rc == 75 && $(calls) == 0 ]] && ok "live lite waits for a gate slot (exit 75 at GATE_SLOT_WAIT=0)" ||
  bad "live lite with the slot held: exit $rc, $(calls) cargo calls" "$t/slot.out" "$STUB_LOG"
kill -9 "$rpid" 2>/dev/null || true; wait "$rpid" 2>/dev/null || true; rpid=""

# --- A1: no other level reaches the live-lite test, even with ARC_LIVE=1 set.
for level in fast test full docs linux --stamp-key; do
  run "level$level" env ARC_LIVE=1 scripts/gate "$level"
  [[ $(live_calls) == 0 ]] && ok "gate $level (exit $rc) never runs ignored or live-lite tests" ||
    bad "gate $level reached a live test" "$STUB_LOG"
done

# --- A1, A2: plain `live` keeps its behaviour: cumulative (fmt first), then every e2e binary's
# ignored tests (e2e_live_lite among them, under its own cap), $5 by default.
run live env ARC_LIVE=1 scripts/gate live
last="$(tail -n 1 "$STUB_LOG")"
[[ $rc == 0 ]] && grep -q "^fmt --all -- --check" "$STUB_LOG" && grep -q "^nextest run --workspace .* -E not binary" "$STUB_LOG" &&
  [[ "$last" == "nextest run --workspace --all-features --locked --no-tests=pass --run-ignored only -E binary(/^e2e/) --test-threads 1 --retries 0|budget=5|leak=no" ]] &&
  ok "plain live: cumulative, then all e2e ignored tests, no retries, cap 5" || bad "plain live changed" "$t/live.out" "$STUB_LOG"
run livekey env ARC_LIVE=1 ARC_BUDGET_USD="$sentinel" scripts/gate live
grep -q "$sentinel" "$t/livekey.out" && bad "plain live printed ARC_BUDGET_USD's value" "$t/livekey.out" ||
  ok "plain live never prints an invalid ARC_BUDGET_USD"
grep -q 'budget cap ARC_BUDGET_USD (invalid)' "$t/livekey.out" && grep -q 'budget cap \$5' "$t/live.out" &&
  ok "plain live prints a valid cap and labels an invalid one" || bad "plain live's cap label" "$t/livekey.out" "$t/live.out"
run livenl scripts/gate live
[[ $rc == 2 && $(calls) == 0 ]] && ok "plain live without ARC_LIVE=1: exit 2" || bad "plain live refusal" "$t/livenl.out"

# --- A3a (static): every live entry point the script accepts starts with `scripts/gate live`.
# Each argument vector below is tried with ARC_LIVE=1; the ones that reach an ignored test must
# begin with `live`.
for args in "live" "live lite" "lite" "lite live" "test lite" "full live" "fast live lite" "docs lite"; do
  eval "set -- $args"
  run entry env ARC_LIVE=1 scripts/gate "$@"
  if [[ $(live_calls) != 0 && "$1" != live ]]; then bad "scripts/gate $args reaches a live test" "$STUB_LOG"; fi
done
ok "only argument vectors starting with \`live\` reach a live test"

# --- A3a (static): the project settings still deny the prefix and ARC_LIVE=1 (never edited here).
settings="$root/.claude/settings.json"
for rule in 'Bash(scripts/gate live:*)' 'Bash(ARC_LIVE=1:*)'; do
  jq -e --arg r "$rule" '.permissions.deny | index($r) != null' "$settings" >/dev/null &&
    ok "settings deny $rule" || bad "settings no longer deny $rule"
done

# --- A1 (static): no file under .github/, .claude/ (hooks, settings, agents), the prek/hook
# config, .config/ or scripts/ other than the gate, the manager's wrapper scripts/live-lite (D64)
# and their tests names the level or the binary; and no hook, CI workflow, gate-pr, merge-pr,
# gate-linux, pre-push-gate or gate library names the wrapper (M5/04b A8).
live_hits() { # <root>: prints each offending file
  local r="$1" f
  while IFS= read -r f; do
    case "$f" in
      "$r/scripts/gate" | "$r/scripts/tests/gate-live-lite.test.sh" | "$r/scripts/live-lite" | \
        "$r/scripts/tests/live-lite.test.sh") continue ;;
    esac
    # nextest's config may name the binary for its runner timeout only; it must never run ignored
    # tests (checked below).
    [[ "$f" == "$r/.config/nextest.toml" ]] && continue
    if grep -Iq -e 'live lite' -e 'e2e_live_lite' "$f"; then echo "$f"; fi
  done < <(find "$r/.github" "$r/.claude" "$r/.config" "$r/scripts" "$r/.pre-commit-config.yaml" \
    \( -path "$r/.claude/worktrees" -o -name target \) -prune -o -type f -print 2>/dev/null)
  while IFS= read -r f; do
    if grep -IEq '(^|[^-[:alnum:]_])live-lite([^-[:alnum:]_.]|$)' "$f"; then echo "$f"; fi
  done < <(find "$r/.github" "$r/.claude/hooks" "$r/.pre-commit-config.yaml" "$r/scripts/gate-pr" \
    "$r/scripts/merge-pr" "$r/scripts/gate-linux" "$r/scripts/test-gate-linux" "$r/scripts/pre-push-gate" \
    "$r/scripts/lib" -type f -print 2>/dev/null)
  # Hooks declared inline in the project settings (its permission rules may name the wrapper).
  f="$r/.claude/settings.json"
  if [[ -f "$f" ]] && jq -c '.hooks // {}' "$f" | grep -Eq '(^|[^-[:alnum:]_])live-lite([^-[:alnum:]_.]|$)'; then
    echo "$f"
  fi
}
hits="$t/hits"
live_hits "$root" >"$hits"
# The scan itself: in a planted tree it finds each hook, workflow and script that names the level,
# the binary or the wrapper, and lets the gate, the wrapper and their tests through.
plant="$t/plant"
mkdir -p "$plant/.github/workflows" "$plant/.claude/hooks" "$plant/scripts/tests" "$plant/scripts/lib"
for f in scripts/gate scripts/live-lite scripts/tests/live-lite.test.sh scripts/tests/gate-live-lite.test.sh; do
  echo 'scripts/gate live lite; e2e_live_lite; scripts/live-lite' >"$plant/$f"
done
echo 'run: scripts/live-lite' >"$plant/.github/workflows/ci.yml"
echo '"$here/../../scripts/live-lite"' >"$plant/.claude/hooks/gate-hook.sh"
echo 'exec ./live-lite' >"$plant/scripts/merge-pr"
echo 'scripts/gate live lite' >"$plant/scripts/gate-pr"
echo 'cargo nextest run -E binary(=e2e_live_lite)' >"$plant/scripts/gate-linux"
echo 'scripts/live-lite # see scripts/tests/gate-live-lite.test.sh' >"$plant/scripts/pre-push-gate"
echo 'scripts/live-lite' >"$plant/scripts/test-gate-linux"
echo '"$root/scripts/live-lite"' >"$plant/scripts/lib/x.sh"
echo 'live-lite' >"$plant/.pre-commit-config.yaml"
want="$(printf '%s\n' .github/workflows/ci.yml .claude/hooks/gate-hook.sh scripts/merge-pr scripts/gate-pr \
  scripts/gate-linux .pre-commit-config.yaml scripts/pre-push-gate scripts/test-gate-linux scripts/lib/x.sh \
  .claude/settings.json | sort)"
# Settings: an allow rule naming the wrapper is fine, an inline hook naming it is not.
printf '%s\n' '{"permissions":{"allow":["Bash(scripts/live-lite:*)"]},' \
  '"hooks":{"Stop":[{"hooks":[{"type":"command","command":"scripts/live-lite"}]}]}}' >"$plant/.claude/settings.json"
okset="$t/plant-ok"; mkdir -p "$okset/.claude"
printf '%s\n' '{"permissions":{"allow":["Bash(scripts/live-lite:*)"]},"hooks":{}}' >"$okset/.claude/settings.json"
[[ -z "$(live_hits "$okset")" ]] && ok "an allow rule naming scripts/live-lite in settings is not flagged" ||
  bad "the static scan flags a settings allow rule"
got="$(live_hits "$plant" | sed "s|^$plant/||" | sort -u)"
[[ "$got" == "$want" ]] &&
  ok "the static scan flags hooks (files and settings), workflows, gate-pr, merge-pr, gate-linux, pre-push-gate, the gate library naming either; allows the gate and scripts/live-lite" ||
  bad "the static scan: got [$got], want [$want]"
grep -Eq 'run-ignored|ignored *=' "$root/.config/nextest.toml" &&
  bad ".config/nextest.toml configures ignored tests" "$root/.config/nextest.toml" ||
  ok ".config/nextest.toml runs no ignored tests"
f="$root/.config/nextest.toml"
live_line=$(grep -n "binary(=e2e_live_lite)" "$f" | head -1 | cut -d: -f1)
pkg_line=$(grep -n "^filter = 'package(arc-build)'$" "$f" | head -1 | cut -d: -f1)
[[ -n "$live_line" && -n "$pkg_line" && "$live_line" -lt "$pkg_line" ]] &&
  ok "e2e_live_lite's runner timeout precedes the arc-build watchdog (first match wins)" ||
  bad "e2e_live_lite's override comes after the arc-build watchdog" "$f"
grep -A2 "binary(=e2e_live_lite)" "$root/.config/nextest.toml" | grep -q "slow-timeout" &&
  ok "nextest gives e2e_live_lite its own runner timeout" || bad "no runner timeout for e2e_live_lite"
[[ ! -s "$hits" ]] && ok "nothing under .github, .claude, .config, scripts or the hook config names live lite; no hook or CI names scripts/live-lite" ||
  bad "other files name live lite, e2e_live_lite or scripts/live-lite" "$hits"

exit "$fail"
