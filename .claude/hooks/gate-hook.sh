#!/usr/bin/env bash
# Claude Code hook (SubagentStop, matcher ^implementer$, in .claude/settings.json): the
# implementer can't finish without a passing `scripts/gate test` on its current working tree.
# Exit 2 = block (the agent keeps working and sees the message).
#
# It never runs the gate itself: a ~10 min gate, possibly queued for a gate slot, would hit the
# hook timeout, and a killed hook lets the agent stop unchecked. It passes at once when the
# working tree has a matching pass stamp (gate_stamp_matches in scripts/lib/gate-lib.sh, the rule
# scripts/pre-push-gate uses) and otherwise blocks with instructions to run the gate in the
# background. A payload without a usable cwd blocks too (no fallback to the hook's own directory).
set -uo pipefail

level="${1:-test}"
input="$(cat)"

field() { # crude JSON field read without jq/python: a string value whole (commas included), else a bare one
  local flat v
  flat="$(printf '%s' "$input" | tr -d '\n')"
  v="$(printf '%s' "$flat" | sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\([^\"]*\)\".*/\1/p")"
  [[ -n "$v" ]] || v="$(printf '%s' "$flat" | sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\([^\",}[:space:]]*\).*/\1/p")"
  printf '%s' "$v"
}

# Avoid infinite loops: if we already blocked once and the agent is stopping
# again, let it stop. The pre-push hook, `scripts/merge-pr` and CI are the backstop.
if [[ "$(field stop_hook_active)" == "true" ]]; then
  exit 0
fi

# Without a usable cwd there is no tree to check; never fall back to the hook's own directory,
# which may be another worktree with its own stamp.
cwd="$(field cwd)"
if [[ -z "$cwd" || ! -d "$cwd" ]] || ! cd "$cwd"; then
  echo "gate-hook: the stop payload has no usable cwd ('$cwd'), so the pass stamp cannot be checked. Run \`scripts/gate $level\` in the background, wait for it to pass, and stop again." >&2
  exit 2
fi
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
