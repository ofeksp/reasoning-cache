#!/usr/bin/env bash
# gate-weight: 1
# Static checks of the GitHub workflows (slice M5/09b), which run only in Actions:
#   B2: audit.yml runs the cargo-deny that ci.yml pins (both read by scripts/lib/deny-pin.sh, as
#       `gate full` reads ci.yml's pin), and not cargo-deny-action, which brings its own version.
#   B4: docs.yml runs only by hand (workflow_dispatch): no pull_request or push trigger.
# Run: scripts/tests/workflows.test.sh [<workflows dir>]   (default .github/workflows)
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
wf="${1:-$here/../../.github/workflows}"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }
# shellcheck source=../lib/deny-pin.sh
. "$here/../lib/deny-pin.sh"

# pins_agree <ci.yml> <audit.yml>: 0 when both pin the same cargo-deny version (each read as
# `gate full` reads ci.yml's); says why otherwise.
pins_agree() {
  local a b
  a="$(deny_pin "$1" 2>&1)" || { echo "ci pin: $a"; return 1; }
  b="$(deny_pin "$2" 2>&1)" || { echo "audit pin: $b"; return 1; }
  [[ "$a" == "$b" ]] || { echo "audit.yml pins cargo-deny@$b, ci.yml pins cargo-deny@$a"; return 1; }
}
# triggers <workflow>: the trigger names under its top-level `on:` (block form), one per line;
# "INLINE:<value>" when `on:` carries a value on its own line (flow or scalar form).
triggers() {
  awk '
    /^["\047]?on["\047]?:/ { v = $0; sub(/^["\047]?on["\047]?:[[:space:]]*/, "", v); sub(/[[:space:]]*#.*$/, "", v)
             if (v != "") { print "INLINE:" v; exit } on = 1; next }
    on && /^[^[:space:]#]/ { exit }
    on && /^  ["\047]?[A-Za-z_-]+["\047]?[[:space:]]*:/ { k = $0; sub(/^  /, "", k); sub(/[[:space:]]*:.*/, "", k); gsub(/["\047]/, "", k); print k }
  ' "$1"
}

# --- B2 -----------------------------------------------------------------------------------------
if why="$(pins_agree "$wf/ci.yml" "$wf/audit.yml")"; then
  ok "B2: audit.yml pins the cargo-deny version ci.yml pins ($(deny_pin "$wf/ci.yml"))"
else
  bad "B2: $why"
fi
# The drift check itself: another version, or none, in audit.yml fails it.
sed 's/cargo-deny@[0-9][0-9.]*/cargo-deny@0.0.1/' "$wf/audit.yml" >"$t/audit-drift.yml"
sed 's/cargo-deny@[0-9][0-9.]*/cargo-deny/' "$wf/audit.yml" >"$t/audit-nopin.yml"
why="$(pins_agree "$wf/ci.yml" "$t/audit-drift.yml")" && bad "B2: a drifted audit.yml pin passes the check" ||
  { [[ "$why" == *"0.0.1"* ]] && ok "B2: a different audit.yml version fails the drift check, naming both"; } ||
  bad "B2: drift message: $why"
pins_agree "$wf/ci.yml" "$t/audit-nopin.yml" >/dev/null && bad "B2: an audit.yml without a pinned version passes" ||
  ok "B2: an audit.yml without a pinned version fails the drift check"
! grep -q 'cargo-deny-action' "$wf/audit.yml" && grep -Eq '^[[:space:]]*run:[[:space:]]*cargo deny .*check advisories' "$wf/audit.yml" &&
  ok "B2: audit.yml runs the installed cargo-deny (check advisories), not cargo-deny-action" ||
  bad "B2: audit.yml still uses cargo-deny-action or does not run 'cargo deny ... check advisories'"
[[ "$(triggers "$wf/audit.yml" | LC_ALL=C sort | tr '\n' ' ')" == "schedule workflow_dispatch " ]] &&
  ok "B2: audit.yml still runs daily and by hand" || bad "B2: audit.yml triggers: $(triggers "$wf/audit.yml" | tr '\n' ' ')"

# --- B4 -----------------------------------------------------------------------------------------
[[ "$(triggers "$wf/docs.yml" | tr '\n' ' ')" == "workflow_dispatch " ]] &&
  ok "B4: docs.yml runs only by hand (workflow_dispatch; no pull_request or push)" ||
  bad "B4: docs.yml triggers: $(triggers "$wf/docs.yml" | tr '\n' ' ')"
# The trigger reader itself: the forms it must not miss.
printf 'name: x\non:\n  push:\n    branches: [main]\n  pull_request:\n  workflow_dispatch:\njobs: {}\n' >"$t/a.yml"
printf 'name: x\non: [push, workflow_dispatch]\n' >"$t/b.yml"
printf 'name: x\n"on":\n  "push":\n  '"'"'pull_request'"'"' :\n  workflow_dispatch:\n' >"$t/c.yml"
[[ "$(triggers "$t/a.yml" | tr '\n' ' ')" == "push pull_request workflow_dispatch " &&
  "$(triggers "$t/b.yml")" == "INLINE:[push, workflow_dispatch]" &&
  "$(triggers "$t/c.yml" | tr '\n' ' ')" == "push pull_request workflow_dispatch " ]] &&
  ok "B4: the trigger check sees block, flow and quoted-key forms" ||
  bad "B4: trigger reader: $(triggers "$t/a.yml" | tr '\n' ' ') / $(triggers "$t/b.yml") / $(triggers "$t/c.yml" | tr '\n' ' ')"
exit "$fail"
