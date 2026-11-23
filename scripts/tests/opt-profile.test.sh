#!/usr/bin/env bash
# Tests for scripts/lib/check-opt-profile (slice tooling/03, B2): the dev/test profile optimises
# every Wasm compiler-stack crate in Cargo.lock (or the checker exempts it with a reason), and the
# workspace crates keep opt-level 0. Runs the checker on this repository, then on copies of its
# Cargo.toml/Cargo.lock with one thing changed each.
# Run: scripts/tests/opt-profile.test.sh
set -euo pipefail
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
check="$here/../lib/check-opt-profile"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }
# variant <name>: a copy of the repo's Cargo.toml and Cargo.lock in $t/<name>; prints the dir.
variant() { mkdir -p "$t/$1"; cp "$root/Cargo.toml" "$root/Cargo.lock" "$t/$1/"; printf '%s\n' "$t/$1"; }
run() { set +e; "$check" "$1" >"$t/out" 2>&1; rc=$?; set -e; }

run "$root"
[[ $rc == 0 ]] && ok "this repository's profile covers every compiler crate in Cargo.lock" || bad "repo check exit $rc" "$t/out"

# A compiler crate a wasmtime bump could add, not in the optimised set.
d="$(variant newcrate)"
printf '\n[[package]]\nname = "cranelift-newpass"\nversion = "0.1.0"\n' >>"$d/Cargo.lock"
run "$d"
[[ $rc == 1 ]] && grep -q "cranelift-newpass" "$t/out" && ok "an uncovered cranelift crate in Cargo.lock fails, named" || bad "new crate, exit $rc" "$t/out"
d="$(variant newwasmtime)"
printf '\n[[package]]\nname = "wasmtime-internal-newthing"\nversion = "0.1.0"\n' >>"$d/Cargo.lock"
run "$d"
[[ $rc == 1 ]] && grep -q "wasmtime-internal-newthing" "$t/out" && ok "an uncovered wasmtime crate fails, named" || bad "new wasmtime crate, exit $rc" "$t/out"

# An optimised crate loses its opt-level.
d="$(variant dropped)"
awk '/^\[profile\.dev\.package\.regalloc2\]/ { skip = 1; next } skip && /^opt-level/ { skip = 0; next } { skip = 0; print }' \
  "$root/Cargo.toml" >"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "regalloc2" "$t/out" && ok "a compiler crate without its opt-level fails, named" || bad "dropped regalloc2, exit $rc" "$t/out"
d="$(variant zero)"
sed '/^\[profile\.dev\.package\.cranelift-codegen\]/{n;s/^opt-level = .*/opt-level = 0/;}' "$root/Cargo.toml" >"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "cranelift-codegen" "$t/out" && ok "a compiler crate at opt-level 0 fails, named" || bad "codegen at 0, exit $rc" "$t/out"

# The workspace crates keep opt-level 0 (dev and the "*" dependency table), and debug assertions.
d="$(variant devopt)"
perl -pe 's/^\[profile\.dev\]$/[profile.dev]\nopt-level = 1/' "$root/Cargo.toml" >"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "profile.dev" "$t/out" && ok "an opt-level in [profile.dev] fails" || bad "dev opt-level, exit $rc" "$t/out"
d="$(variant staropt)"
perl -pe 's/^\[profile\.dev\.package\."\*"\]$/[profile.dev.package."*"]\nopt-level = 2/' "$root/Cargo.toml" >"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && ok "an opt-level for every dependency (\"*\") fails" || bad "star opt-level, exit $rc" "$t/out"
d="$(variant noassert)"
perl -pe 's/^\[profile\.dev\]$/[profile.dev]\ndebug-assertions = false/' "$root/Cargo.toml" >"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && ok "turning debug assertions off in [profile.dev] fails" || bad "debug-assertions, exit $rc" "$t/out"
d="$(variant testprofile)"
printf '\n[profile.test]\nopt-level = 1\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "profile.test" "$t/out" && ok "an opt-level in [profile.test] fails" || bad "test profile, exit $rc" "$t/out"

# The effective test-build settings (tooling/03 review): a test-profile override that turns a
# compiler crate's optimisation off, and package overrides of a workspace member.
d="$(variant testpkg)"
printf '\n[profile.test.package.cranelift-codegen]\nopt-level = 0\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "cranelift-codegen" "$t/out" && ok "[profile.test.package.<compiler crate>] opt-level = 0 fails, named" || bad "test package override, exit $rc" "$t/out"
d="$(variant testpkgok)"
printf '\n[profile.test.package.regalloc2]\nopt-level = 3\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 0 ]] && ok "[profile.test.package.<compiler crate>] opt-level = 3 still counts as optimised" || bad "test package opt 3, exit $rc" "$t/out"
for key in "opt-level = 3" "debug-assertions = false" "overflow-checks = false"; do
  for prof in dev test; do
    d="$(variant "member-$prof")"
    printf '\n[profile.%s.package.arc-host]\n%s\n' "$prof" "$key" >>"$d/Cargo.toml"
    run "$d"
    [[ $rc == 1 ]] && grep -q "arc-host" "$t/out" && ok "[profile.$prof.package.arc-host] $key (a workspace member) fails, named" ||
      bad "member override $prof '$key', exit $rc" "$t/out"
  done
done
d="$(variant teststar)"
printf '\n[profile.test.package."*"]\noverflow-checks = false\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && ok "[profile.test.package.\"*\"] overflow-checks = false fails" || bad "test star, exit $rc" "$t/out"

# Other TOML forms (reviewer-tests round 2, m4): inline tables and dotted keys count the same.
d="$(variant inline-test)"
printf '\n[profile.test.package]\ncranelift-codegen = { opt-level = 0 }\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "cranelift-codegen" "$t/out" && ok "an inline table turning a compiler crate's optimisation off fails, named" || bad "inline test override, exit $rc" "$t/out"
d="$(variant dotted-member)"
perl -pi -e 's/^\[profile\.dev\]$/[profile.dev]\npackage.arc-host.overflow-checks = false/' "$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "arc-host" "$t/out" && ok "a dotted key turning a member's overflow checks off fails, named" || bad "dotted member, exit $rc" "$t/out"
d="$(variant inline-member)"
printf '\n[profile.dev.package]\narc-host = { opt-level = 1, debug-assertions = false }\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && grep -q "arc-host" "$t/out" && ok "an inline table optimising a workspace member fails, named" || bad "inline member, exit $rc" "$t/out"
d="$(variant dotted-dev)"
perl -pi -e 's/^\[profile\.dev\]$/[profile.dev]\npackage."*".debug-assertions = false/' "$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && ok "a dotted package.\"*\" key in [profile.dev] fails" || bad "dotted star, exit $rc" "$t/out"
d="$(variant inline-ok)"
awk '/^\[profile\.dev\.package\.regalloc2\]/ { skip = 1; next } skip && /^opt-level/ { skip = 0; next } { skip = 0; print }' \
  "$root/Cargo.toml" >"$d/Cargo.toml"
printf '\n[profile.dev.package]\nregalloc2 = { opt-level = 2 }\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 0 ]] && ok "a compiler crate optimised through an inline table counts as covered" || bad "inline coverage, exit $rc" "$t/out"
d="$(variant nested)"
printf '\n[profile.dev]\npackage = { arc-host = { opt-level = 3 } }\n' >>"$d/Cargo.toml"
run "$d"
[[ $rc == 1 ]] && ok "a nested inline table under profile is refused as unreadable" || bad "nested, exit $rc" "$t/out"

d="$(variant nolock)"; rm "$d/Cargo.lock"
run "$d"
[[ $rc == 1 ]] && ok "a missing Cargo.lock fails" || bad "no lock, exit $rc" "$t/out"
exit "$fail"
