#!/usr/bin/env bash
# Claude Code hook (SubagentStop, matcher ^implementer$, in .claude/settings.json): the
# implementer can't finish without a passing `scripts/gate test` on its current working tree.
# Exit 2 = block (the agent keeps working and sees the message).
#
# It never runs the gate itself: a ~10 min gate, possibly queued for a gate slot, would hit the
# hook timeout, and a killed hook lets the agent stop unchecked. It passes at once when the
# working tree has a matching pass stamp (gate_stamp_matches in scripts/lib/gate-lib.sh, the rule
# scripts/pre-push-gate uses) and otherwise blocks with instructions to run the gate in the
# background.
set -uo pipefail

level="${1:-test}"
input="$(cat)"

field() { # crude JSON field read without jq/python dependency
  printf '%s' "$input" | tr -d '\n' | sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\{0,1\}\([^\",}]*\)\"\{0,1\}.*/\1/p"
}

# Avoid infinite loops: if we already blocked once and the agent is stopping
# again, let it stop. The pre-push hook, `scripts/merge-pr` and CI are the backstop.
if [[ "$(field stop_hook_active)" == "true" ]]; then
  exit 0
fi

cwd="$(field cwd)"
[[ -n "$cwd" && -d "$cwd" ]] && cd "$cwd"
root="$(git rev-parse --show-toplevel 2>/dev/null)" || exit 0
cd "$root" || exit 0

# A checkout without the shared library (an old branch) cannot be checked: block like a miss.
if [[ -f scripts/lib/gate-lib.sh ]]; then
  # shellcheck source=../../scripts/lib/gate-lib.sh
  . scripts/lib/gate-lib.sh
  gate_stamp_matches && exit 0
fi
cat >&2 <<MSG
No passing \`scripts/gate $level\` for the current working tree of $root (no pass stamp, or the
tree changed since the last pass). Run \`scripts/gate $level\` in the background (Bash with
run_in_background: it takes about 10 minutes and may queue for a gate slot), wait for its
completion notification, fix any failure, and stop again after it passes.
MSG
exit 2
