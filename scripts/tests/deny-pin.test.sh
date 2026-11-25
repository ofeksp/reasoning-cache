#!/usr/bin/env bash
# Tests for the cargo-deny version check (slice tooling/04, A7): `gate full` refuses, before any
# cargo-deny call, a local cargo-deny whose version differs from the `cargo-deny@<version>` entry
# of the `tool:` list in .github/workflows/ci.yml (missing, duplicated or unreadable: refused too),
# with CI set as well; scripts/bootstrap.sh installs the pinned version, read the same way. A
# throwaway repository with the real gate and bootstrap, stub cargo (its `deny --version` prints
# $DENY_VERSION), stub tools; its own HOME, TMPDIR and caches.
# Run: scripts/tests/deny-pin.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
scripts="$(cd "$here/.." && pwd)"
root="$(cd "$scripts/.." && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
unset CI CARGO_BUILD_JOBS NEXTEST_TEST_THREADS RUST_TEST_THREADS RUSTFLAGS
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GATE_SLOTS=1 GATE_MIN_FREE_GB=0
export GATE_POLL_INTERVAL=0.1 LOG="$t/calls.log" GIT_CONFIG_NOSYSTEM=1
mkdir -p "$HOME" "$TMPDIR" "$t/bin"
cat >"$t/bin/cargo" <<'EOF'
#!/usr/bin/env bash
echo "cargo $*" >>"$LOG"
case "$1" in
  -V) echo "cargo 0.0.0 (stub)" ;;
  deny) [[ "${2:-}" == --version ]] && { [[ -n "${DENY_VERSION:-}" ]] || exit 101; echo "cargo-deny $DENY_VERSION"; } ;;
  tree) echo "arc-cli v0.1.0"; [[ "$*" == *x86_64* ]] && echo "candle-core v0.0.0" ;;
esac
exit 0
EOF
printf '#!/bin/sh\necho "rustc 0.0.0 (stub)"\n' >"$t/bin/rustc"
for b in cargo-nextest cargo-machete cargo-deny zig gitleaks; do printf '#!/bin/sh\necho "%s $*" >>"$LOG"\nexit 0\n' "$b" >"$t/bin/$b"; done
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
g() { git -c user.name=t -c user.email=t@t.invalid -c init.defaultBranch=main "$@"; }

repo="$t/repo"
g init -q "$repo"
mkdir -p "$repo/scripts" "$repo/.github/workflows"
cp "$scripts/gate" "$scripts/bootstrap.sh" "$scripts/install-hooks" "$repo/scripts/"
cp -R "$scripts/lib" "$scripts/git-hooks" "$repo/scripts/"
cp "$root/.github/workflows/ci.yml" "$repo/.github/workflows/ci.yml"
printf 'target/\n.env\n' >"$repo/.gitignore"
(cd "$repo" && g add -A && g commit -qm base)
cd "$repo"
wf=.github/workflows/ci.yml
pin="$(sed -n 's/.*cargo-deny@\([0-9][0-9.]*\).*/\1/p' "$root/$wf" | head -n 1)"
[[ "$pin" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || bad "fixture: no cargo-deny pin found in $root/$wf"

# full <out> [env...]: scripts/gate full with the stubs; sets $rc.
full() {
  local out="$1"; shift
  : >"$LOG"
  set +e; env "$@" scripts/gate full >"$t/$out" 2>&1; rc=$?; set -e
}
deny_checked() { grep -q '^cargo deny .*check' "$LOG"; }
anything_run() { grep -Eq '^(cargo (fmt|clippy|deny .*check|nextest)|cargo-nextest|gitleaks)' "$LOG"; }
# with_pin <tool line>: the workflow with its `tool:` line replaced.
with_pin() {
  sed "s|^\([[:space:]]*\)tool: .*|\1tool: $1|" "$root/$wf" >"$wf"
}

# Match: the gate runs, cargo-deny included.
full match.out DENY_VERSION="$pin"
[[ $rc == 0 ]] && deny_checked && ok "the pinned cargo-deny ($pin): gate full runs cargo-deny" || bad "match: exit $rc" "$t/match.out"

# Mismatch: refused before anything, naming both versions and how to install the pinned one.
full mismatch.out DENY_VERSION=0.21.9
[[ $rc != 0 ]] && ! anything_run && grep -q "0.21.9" "$t/mismatch.out" && grep -q "$pin" "$t/mismatch.out" &&
  grep -q "cargo binstall -y cargo-deny@$pin" "$t/mismatch.out" &&
  ok "another local version: refused before any step, naming both versions and the install command" ||
  bad "mismatch: exit $rc, calls: $(tr '\n' ';' <"$LOG")" "$t/mismatch.out"
# The same with CI set.
full ci.out DENY_VERSION=0.21.9 CI=1
[[ $rc != 0 ]] && ! anything_run && grep -q "0.21.9" "$t/ci.out" && ok "CI set: the same refusal" || bad "CI mismatch: exit $rc" "$t/ci.out"
# No cargo-deny at all (cargo deny --version fails).
full none.out DENY_VERSION=
[[ $rc != 0 ]] && ! anything_run && grep -q "$pin" "$t/none.out" && ok "cargo-deny missing: refused, naming the pinned version" ||
  bad "no cargo-deny: exit $rc" "$t/none.out"
# A version string the check cannot read.
full weird.out DENY_VERSION=latest
[[ $rc != 0 ]] && ! anything_run && ok "an unreadable local version: refused" || bad "weird local version: exit $rc" "$t/weird.out"

# The pin fails closed: unparsable, missing, duplicated.
for row in "cargo-nextest,cargo-machete,cargo-deny@latest|unparsable" "cargo-nextest,cargo-machete,cargo-deny|unparsable (no version)" \
  "cargo-nextest,cargo-machete,cargo-deny@0.22|unparsable (two components)" "cargo-nextest,cargo-machete|missing" \
  "cargo-deny@$pin,cargo-nextest,cargo-deny@$pin|duplicated" "cargo-nextest, cargo-deny@ $pin|unparsable (space)" \
  "cargo-nextest # optional, cargo-deny@$pin|only in a YAML comment" "cargo-nextest,cargo-machete	#cargo-deny@$pin|only in a comment after a tab"; do
  with_pin "${row%|*}"
  full pin.out DENY_VERSION="$pin"
  [[ $rc != 0 ]] && ! anything_run && grep -qi "ci.yml" "$t/pin.out" && ok "pin ${row#*|} ('${row%|*}'): refused" ||
    bad "pin ${row#*|}: exit $rc" "$t/pin.out"
done
# A second `tool:` list naming cargo-deny too: duplicated.
cp "$root/$wf" "$wf"; printf '      - uses: x\n        with:\n          tool: cargo-deny@%s\n' "$pin" >>"$wf"
full dup2.out DENY_VERSION="$pin"
[[ $rc != 0 ]] && ! anything_run && ok "pin in two tool: lists: refused" || bad "two tool lists: exit $rc" "$t/dup2.out"
# Quoted list, extra spaces: still read.
with_pin "\"cargo-nextest, cargo-machete , cargo-deny@$pin\""
full quoted.out DENY_VERSION="$pin"
[[ $rc == 0 ]] && deny_checked && ok "a quoted tool list with spaces around entries is read" || bad "quoted: exit $rc" "$t/quoted.out"
cp "$root/$wf" "$wf"

# gate test does not check it (only gate full, where cargo-deny runs).
: >"$LOG"; set +e; DENY_VERSION=0.21.9 scripts/gate test >"$t/test.out" 2>&1; rc=$?; set -e
[[ $rc == 0 ]] && ok "gate test is not affected" || bad "gate test: exit $rc" "$t/test.out"

# bootstrap.sh installs the pinned version (stub rustup, cargo-binstall, prek), and refuses an
# unreadable pin.
printf '#!/bin/sh\nexit 0\n' >"$t/bin/rustup"
printf '#!/bin/sh\necho "cargo-binstall $*" >>"$LOG"\n' >"$t/bin/cargo-binstall"
printf '#!/bin/sh\necho "prek $*" >>"$LOG"\n' >"$t/bin/prek"
chmod +x "$t/bin"/*
: >.env.example
: >"$LOG"; set +e; bash scripts/bootstrap.sh >"$t/boot.out" 2>&1; rc=$?; set -e
[[ $rc == 0 ]] && grep -q "^cargo binstall .*cargo-deny@$pin" "$LOG" && ok "bootstrap installs cargo-deny@$pin" ||
  bad "bootstrap: exit $rc, $(grep binstall "$LOG" || true)" "$t/boot.out"
for line in "cargo-nextest,cargo-deny@latest" "cargo-nextest # optional, cargo-deny@$pin"; do
  with_pin "$line"
  : >"$LOG"; set +e; bash scripts/bootstrap.sh >"$t/boot2.out" 2>&1; rc=$?; set -e
  [[ $rc != 0 ]] && ! grep -q "cargo-deny" "$LOG" && ok "bootstrap with the pin '$line': stops, installs no cargo-deny" ||
    bad "bootstrap bad pin '$line': exit $rc, $(grep binstall "$LOG" || true)" "$t/boot2.out"
done
cp "$root/$wf" "$wf"

exit "$fail"
