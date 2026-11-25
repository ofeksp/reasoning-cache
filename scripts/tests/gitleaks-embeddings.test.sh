#!/usr/bin/env bash
# Pins the one allowlist in .gitleaks.toml (M5/05 D63 e; Codex r1 B3, security r1 m1, r2 m2): in
# a recorded-embedding fixture (`crates/*/tests/fixtures/**/embeddings/<64 hex>.json`) the
# generic-api-key rule is silenced only on a line that is exactly the one-line record shape. A
# record with any other field (`"api_key"`, `"stripe/key"`, `"aws key"`) or a repeated `"key"`,
# and a record line in a file elsewhere or under another name, are still reported.
# Uses the real gitleaks with the repo's config on a throwaway tree; skipped where gitleaks is
# not installed (the Lima Linux guest), as `gate full`'s scan needs it anyway.
# Run: scripts/tests/gitleaks-embeddings.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
config="$here/../../.gitleaks.toml"
records="$here/../../crates/arc-cli/tests/fixtures/build/embeddings"
if ! command -v gitleaks >/dev/null 2>&1; then
  echo "ok   skipped: gitleaks is not installed"; exit 0
fi
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }

# A committed record (its key is a SHA-256: high entropy, so the rule does fire on it) and a
# second 64-hex value to plant in other fields.
k1=431bc78ddaee657697f18a905ebf552011a1a28f224c94383cd891a1d0648d80
k2=1f167fb44e5cc580e11272acdad3a5a33e24624f2865dc5cb50c6beb7cfb0d58
line="$(cat "$records/$k1.json")"
[[ "$line" == '{"format":"arc-embedding-record","version":1,"profile":'* ]] || { echo "FAIL unexpected record shape"; exit 1; }

scan() { # name: scan tree $t/<name> with the repo config; findings in $t/<name>.json
  (cd "$t/$1" && gitleaks dir --no-banner --redact -c "$config" --report-format json \
    --report-path "$t/$1.json" . >"$t/$1.out" 2>&1)
}
rec_dir() { local d="$t/$1/crates/arc-cli/tests/fixtures/build/${2:-embeddings}"; mkdir -p "$d"; echo "$d"; }
with_field() { # extra member inserted before "dim"
  printf '%s\n' "${line/,\"dim\"/,$1,\"dim\"}"
}

printf '%s\n' "$line" >"$(rec_dir allowed)/$k1.json"
if scan allowed; then ok "a committed record is allowed"; else bad "a committed record was reported" "$t/allowed.out" "$t/allowed.json"; fi

for case in "api_key" "stripe/key" "aws key" "key"; do
  name="field-${case//[^a-z]/-}"
  with_field "\"$case\":\"$k2\"" >"$(rec_dir "$name")/$k1.json"
  if scan "$name"; then bad "a record with an extra \"$case\" field was not reported" "$t/$name.out"
  elif grep -q '"RuleID": "generic-api-key"' "$t/$name.json"; then ok "a record with an extra \"$case\" field is reported"
  else bad "the \"$case\" field was not the finding" "$t/$name.json"; fi
done

printf '%s\n' "$line" >"$(rec_dir elsewhere other)/$k1.json"
if scan elsewhere; then bad "a record outside an embeddings directory was not reported" "$t/elsewhere.out"
else ok "a record outside an embeddings directory is reported"; fi

printf '%s\n' "$line" >"$(rec_dir badname)/notes.json"
if scan badname; then bad "a record in a file not named <64 hex>.json was not reported" "$t/badname.out"
else ok "a record in a file not named <64 hex>.json is reported"; fi

exit "$fail"
