#!/usr/bin/env bash
# Claude Code hook: run a deterministic gate in the agent's working directory.
# Exit 2 = block (the agent keeps working and sees the gate output).
#
# Wired in .claude/settings.json:
#   SubagentStop (matcher ^implementer$) -> gate test   (implementer can't finish red)
#   TaskCompleted                        -> gate test   (no task closes red)
#   TeammateIdle                         -> gate fast   (leads don't idle on a broken tree)
set -uo pipefail

level="${1:-test}"
input="$(cat)"

field() { # crude JSON field read without jq/python dependency
  printf '%s' "$input" | tr -d '\n' | sed -n "s/.*\"$1\"[[:space:]]*:[[:space:]]*\"\{0,1\}\([^\",}]*\)\"\{0,1\}.*/\1/p"
}

# Avoid infinite loops: if we already blocked once and the agent is stopping
# again, let it stop. CI and branch protection are the backstop.
if [[ "$(field stop_hook_active)" == "true" ]]; then
  exit 0
fi

cwd="$(field cwd)"
[[ -n "$cwd" && -d "$cwd" ]] && cd "$cwd"
root="$(git rev-parse --show-toplevel 2>/dev/null)" || exit 0
cd "$root"

out="$("$root/scripts/gate" "$level" 2>&1)"
status=$?
if [[ $status -ne 0 ]]; then
  {
    echo "Deterministic gate '$level' FAILED in $root. Fix this before finishing:"
    printf '%s\n' "$out" | tail -n 60
  } >&2
  exit 2
fi
exit 0
