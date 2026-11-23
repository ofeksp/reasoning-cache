#!/usr/bin/env bash
# gate-weight: 4
# Tests for scripts/codex-review with fake gh, codex and curl, in a throwaway git repo. Nothing
# reaches the network or a model. Run: scripts/tests/codex-review.test.sh
set -euo pipefail
# A git hook (pre-push) exports GIT_DIR and friends; unset them so the throwaway repos below
# never act on the real repository (its config, index or remote).
unset $(git rev-parse --local-env-vars)
here="$(cd "$(dirname "$0")" && pwd)"
root="$(mktemp -d)"; bin="$root/bin"; mkdir -p "$bin"
export STUB_DIR="$root/stub" XDG_CACHE_HOME="$root/cache"; mkdir -p "$STUB_DIR"
trap 'rm -rf "$root"' EXIT
cp "$here/stub-gh" "$bin/gh"
cat >"$bin/codex" <<'STUB'
#!/usr/bin/env bash
if [[ "${1:-} ${2:-}" == "login status" ]]; then
  if [[ -e "$STUB_DIR/login-status" ]]; then cat "$STUB_DIR/login-status"; else echo "Logged in using ChatGPT"; fi
  exit 0
fi
model="" out=""
while (($#)); do case "$1" in --model) model="$2"; shift 2 ;; --output-last-message) out="$2"; shift 2 ;; *) shift ;; esac; done
echo "$model" >>"$STUB_DIR/codex-calls"
if [[ -e "$STUB_DIR/codex-fail-$model" ]]; then cat "$STUB_DIR/codex-fail-$model"; exit 1; fi
[[ -e "$STUB_DIR/codex-moves-head" ]] && jq '.headRefOid = "'"$(cat "$STUB_DIR/codex-moves-head")"'"' "$STUB_DIR/pr.json" >"$STUB_DIR/t" && mv "$STUB_DIR/t" "$STUB_DIR/pr.json"
cp "$STUB_DIR/codex-out" "$out"
STUB
cat >"$bin/curl" <<'STUB'
#!/usr/bin/env bash
echo "$*" >>"$STUB_DIR/curl-calls"
while (($#)); do case "$1" in -o) echo "not the paper" >"$2"; shift 2 ;; *) shift ;; esac; done
STUB
# The Lima Linux guest has no gitleaks (docs/handoffs/M4-09-linux-test-fixes.md). Where it is
# missing, a stand-in flags the token shape this test uses (a GitHub PAT) and, like the real one,
# honours an inline allow comment unless --ignore-gitleaks-allow is given. The real gitleaks is
# used when it is installed.
if ! command -v gitleaks >/dev/null 2>&1; then
  cat >"$bin/gitleaks" <<'STUB'
#!/usr/bin/env bash
ignore=""; for a in "$@"; do [[ "$a" == --ignore-gitleaks-allow ]] && ignore=1; done
hits="$(grep -E 'gh''p_[A-Za-z0-9]{36}' || true)"
[[ -z "$ignore" ]] && hits="$(grep -v 'gitleaks'':allow' <<<"$hits" || true)"
[[ -z "$hits" ]]
STUB
fi
chmod +x "$bin"/*
export PATH="$bin:$PATH"

git init -q --bare "$root/origin.git"
git clone -q "$root/origin.git" "$root/work" 2>/dev/null
cd "$root/work"
git config user.email t@example.invalid; git config user.name t
mkdir -p scripts docs/slices; cp "$here/../codex-review" scripts/
echo "# spec" >docs/slices/s.md; echo "# other" >docs/slices/t.md; echo rules >CLAUDE.md
git add -A; git commit -qm base; git push -q origin HEAD:main 2>/dev/null
echo change >>CLAUDE.md; git commit -qam pr; pr_sha="$(git rev-parse HEAD)"
git push -q origin HEAD:refs/pull/7/head 2>/dev/null
other=$(printf 'c%.0s' {1..40})
token="gh""p_R8xK2mQ9vL4tZ7wP1nB6cY3hJ5dF0gS2aE8u"; allow="gitleaks"":allow"
cache="$XDG_CACHE_HOME/reasoning-cache/codex-review"

fail=0
reset() {
  rm -rf "$STUB_DIR"/* "$XDG_CACHE_HOME"; mkdir -p "$STUB_DIR"
  jq -n --arg h "$pr_sha" '{headRefOid: $h, state: "OPEN"}' >"$STUB_DIR/pr.json"
  echo '[]' >"$STUB_DIR/comments.json"
  printf '0 blockers\n\nNo findings.\n' >"$STUB_DIR/codex-out"
}
run() { set +e; out="$(scripts/codex-review "$@" 2>"$STUB_DIR/err")"; got=$?; set -e; }
ok() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; sed 's/^/     /' "$STUB_DIR/err"; fail=1; fi; }
calls() { [[ -e "$STUB_DIR/$1" ]] && wc -l <"$STUB_DIR/$1" | tr -d ' ' || echo 0; }

reset; run pr 7 --comment
ok "pr: reviewed and posted"           '[[ $got == 0 && -s "$out" && -s "$STUB_DIR/posted" ]]'
ok "pr: header names model and sha"    'head -1 "$out" | grep -q "gpt-6.2-astra, pr): pr-7 at \`$pr_sha\`"'
ok "pr: never fetches the paper"       '[[ $(calls curl-calls) == 0 ]]'
run pr 7
ok "pr: same inputs reuse the report"  '[[ $got == 0 && $(calls codex-calls) == 1 ]]'

reset; run pr 7 --head "$other" --comment
ok "pr: wrong --head refused"          '[[ $got == 1 && $(calls codex-calls) == 0 && ! -e "$STUB_DIR/posted" ]]'

reset; echo "$other" >"$STUB_DIR/codex-moves-head"; run pr 7 --comment
ok "pr: head moved -> kept, not posted" '[[ $got == 2 && "$out" == *superseded* && -s "$out" && ! -e "$STUB_DIR/posted" ]]'

reset; run pr 7; echo "$other" >"$STUB_DIR/move-head-on-comments"; run pr 7 --comment
ok "pr: cached report, head moved -> not posted" '[[ $got == 2 && $(calls codex-calls) == 1 && ! -e "$STUB_DIR/posted" ]]'

reset; printf 'found it: %s\n' "$token" >"$STUB_DIR/codex-out"; run pr 7 --comment
ok "pr: secret in report -> refused"   '[[ $got == 1 && ! -e "$STUB_DIR/posted" && -z "$(ls "$cache"/*.md 2>/dev/null)" ]]'

reset; printf 'found it: %s # %s\n' "$token" "$allow" >"$STUB_DIR/codex-out"; run pr 7 --comment
ok "pr: allow comment does not hide a secret" '[[ $got == 1 && ! -e "$STUB_DIR/posted" && -z "$(ls "$cache"/*.md 2>/dev/null)" ]]'

reset; echo "Logged in using an API key - sk-proj-***" >"$STUB_DIR/login-status"; run pr 7 --comment
ok "api-key login refused before any model call" '[[ $got == 1 && $(calls codex-calls) == 0 && ! -e "$STUB_DIR/posted" ]] && grep -q ChatGPT "$STUB_DIR/err"'
reset; echo "Not logged in" >"$STUB_DIR/login-status"; run attention M4 docs/slices/s.md
ok "no login refused"                  '[[ $got == 1 && $(calls codex-calls) == 0 ]]'

reset; echo "Error: usage limit reached, try later" >"$STUB_DIR/codex-fail-gpt-6.2-astra"; run pr 7
ok "quota -> exit 75, no fallback"     '[[ $got == 75 && $(calls codex-calls) == 1 ]]'

reset; echo "Error: model gpt-6.2-astra not found" >"$STUB_DIR/codex-fail-gpt-6.2-astra"; run pr 7
ok "model unavailable -> fallback"     '[[ $got == 0 && $(calls codex-calls) == 2 ]] && tail -1 "$STUB_DIR/codex-calls" | grep -qx gpt-6-astra'

reset; printf 'tool output: %s\nError: sandbox crashed\n' "$token" >"$STUB_DIR/codex-fail-gpt-6.2-astra"; run pr 7
ok "other failure -> no fallback"      '[[ $got == 1 && $(calls codex-calls) == 1 ]]'
ok "failure log never reaches stderr"  '! grep -q "$token" "$STUB_DIR/err" && ! grep -q "sandbox crashed" "$STUB_DIR/err"'
log="$(ls "$cache"/*.log 2>/dev/null | head -1 || true)"
ok "failure log kept, mode 600, path printed" '[[ -n "$log" ]] && grep -q "$token" "$log" && [[ "$(ls -l "$log" | cut -c1-10)" == "-rw-------" ]] && grep -qF "$log" "$STUB_DIR/err"'

reset; { echo "reading docs: the ChatGPT plan quota is not metered"; for i in 1 2 3 4 5 6; do echo "step $i"; done; echo "Error: sandbox crashed"; } >"$STUB_DIR/codex-fail-gpt-6.2-astra"; run pr 7
ok "quota text early in the log -> exit 1, not 75" '[[ $got == 1 && $(calls codex-calls) == 1 ]]'

reset; run spec docs/slices/s.md
ok "spec: bad paper digest -> Codex never starts" '[[ $got == 1 && $(calls curl-calls) == 1 && $(calls codex-calls) == 0 ]] && grep -q "not the pinned" "$STUB_DIR/err"'

reset; run spec docs/slices/missing.md
ok "spec: untracked path refused before fetch" '[[ $got == 1 && $(calls curl-calls) == 0 ]]'
run spec ../CLAUDE.md
ok "spec: path outside repo refused"   '[[ $got == 1 && $(calls curl-calls) == 0 ]]'

reset; run attention M4 docs/slices/s.md
ok "attention: no paper, runs"         '[[ $got == 0 && $(calls curl-calls) == 0 && $(calls codex-calls) == 1 ]]'
run attention M4 docs/slices/t.md
ok "attention: another report path is a new review" '[[ $got == 0 && $(calls codex-calls) == 2 ]]'
run attention M4 docs/slices/s.md
ok "attention: same inputs reuse the report" '[[ $got == 0 && $(calls codex-calls) == 2 ]]'
CODEX_REVIEW_EFFORT=medium run attention M4 docs/slices/s.md
ok "attention: another effort is a new review" '[[ $got == 0 && $(calls codex-calls) == 3 ]]'
exit "$fail"
