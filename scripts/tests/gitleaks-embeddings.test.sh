#!/usr/bin/env bash
# Pins the one allowlist in .gitleaks.toml (M5/05 D63 e; Codex r1 B3, security m1): in a
# recorded-embedding fixture (`crates/*/tests/fixtures/**/embeddings/<64 hex>.json`) only the
# generic-api-key match on the `key` field (`key":"<64 hex>"`) is allowed. The same 64-hex value
# in another field of such a file, or as `key` in a file elsewhere, is still reported.
# Uses the real gitleaks with the repo's config on a throwaway tree; skipped where gitleaks is
# not installed (the Lima Linux guest), as `gate full`'s scan needs it anyway.
# Run: scripts/tests/gitleaks-embeddings.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
config="$here/../../.gitleaks.toml"
if ! command -v gitleaks >/dev/null 2>&1; then
  echo "ok   skipped: gitleaks is not installed"; exit 0
fi
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }

# Two real record keys (SHA-256 values, high entropy), so the rule does fire on them.
k1=431bc78ddaee657697f18a905ebf552011a1a28f224c94383cd891a1d0648d80
k2=1f167fb44e5cc580e11272acdad3a5a33e24624f2865dc5cb50c6beb7cfb0d58
record() { # key-field value, extra JSON members
  printf '{"format":"arc-embedding-record","version":1,"key":"%s"%s,"dim":768}\n' "$1" "$2"
}
scan() { # name: scan tree $t/<name> with the repo config; findings in $t/<name>.json
  (cd "$t/$1" && gitleaks dir --no-banner --redact -c "$config" --report-format json \
    --report-path "$t/$1.json" . >"$t/$1.out" 2>&1)
}
tree() { mkdir -p "$t/$1/crates/arc-cli/tests/fixtures/build/embeddings"; }
rec_dir() { echo "$t/$1/crates/arc-cli/tests/fixtures/build/embeddings"; }

tree allowed
record "$k1" "" >"$(rec_dir allowed)/$k1.json"
if scan allowed; then ok "a record's key field is allowed"; else bad "a record's key field was reported" "$t/allowed.out" "$t/allowed.json"; fi

tree other-field
record "$k1" ",\"api_key\":\"$k2\"" >"$(rec_dir other-field)/$k1.json"
if scan other-field; then bad "a 64-hex value in another field of a record was not reported" "$t/other-field.out"
elif grep -q '"RuleID": "generic-api-key"' "$t/other-field.json" && grep -q "api_key" "$t/other-field.json"; then
  ok "a 64-hex value in another field of a record is still reported"
else bad "the other field was not the finding" "$t/other-field.json"; fi

tree elsewhere
mkdir -p "$t/elsewhere/crates/arc-cli/tests/fixtures/build/other"
record "$k1" "" >"$t/elsewhere/crates/arc-cli/tests/fixtures/build/other/$k1.json"
if scan elsewhere; then bad "a key field outside an embeddings directory was not reported" "$t/elsewhere.out"
else ok "a key field outside an embeddings directory is still reported"; fi

tree badname
record "$k1" "" >"$(rec_dir badname)/notes.json"
if scan badname; then bad "a key field in a non-record file name was not reported" "$t/badname.out"
else ok "a key field in a file not named <64 hex>.json is still reported"; fi

exit "$fail"
