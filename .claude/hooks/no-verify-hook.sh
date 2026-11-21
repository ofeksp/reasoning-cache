#!/usr/bin/env bash
# Claude Code PreToolUse hook (matcher: Bash): refuse git commands that skip the git hooks.
# Exit 2 = refuse the tool call; the agent sees the message on stderr.
#
# Refused, anywhere in a command segment that runs git (commit, push, merge, an alias, ...):
#   --no-verify, a `core.hooksPath` override, or a `SKIP=` / `PREK_SKIP=` variable (prek skips).
# Refused on `git commit`: `-n` and any short-flag cluster containing `n` (`-nm`, `-an`).
# The check is textual, so a quoted message that mentions these flags is refused too: a false
# refusal is cheaper than a bypass (reword the message, or commit with `-F <file>`).
# The `permissions.deny` entries in .claude/settings.json stay as a second layer.
# Tested by .claude/hooks/no-verify-hook.test.sh. (B4, docs/orchestration-review.md)
set -euo pipefail

input="$(cat)"
if command -v jq >/dev/null 2>&1; then
  cmd="$(printf '%s' "$input" | jq -r '.tool_input.command // empty' 2>/dev/null || true)"
else
  # No jq: inspect the raw JSON. Coarser, but it still errs on the side of refusing.
  cmd="$input"
fi
[[ -z "$cmd" ]] && exit 0

refuse() {
  echo "Refused by .claude/hooks/no-verify-hook.sh: $1. Git hooks must run on every commit and" \
    "push (CLAUDE.md). If this is a false match on quoted text, reword it or use 'git commit -F <file>'." >&2
  exit 2
}

# Join line continuations, split into command segments on ; & | and newlines, then look at
# each segment on its own.
continuation=$'\\\n'
cmd="${cmd//"$continuation"/ }"
segments="$(printf '%s\n' "$cmd" | tr ';&|' '\n\n\n')"
while IFS= read -r seg; do
  [[ "$seg" =~ (^|[^A-Za-z0-9_.-])git([[:space:]]|$) ]] || continue

  [[ "$seg" == *--no-verify* ]] && refuse "--no-verify"
  [[ "$seg" == *[Hh][Oo][Oo][Kk][Ss][Pp][Aa][Tt][Hh]* ]] && refuse "core.hooksPath override"
  [[ "$seg" =~ (^|[[:space:]])(PREK_)?SKIP= ]] && refuse "SKIP= skips hooks"

  if [[ "$seg" =~ [[:space:]]commit([[:space:]]|$) ]]; then
    read -r -a words <<<"$seg"
    for w in "${words[@]}"; do
      w="${w#[\"\']}"
      [[ "$w" =~ ^-[A-Za-z]*n[A-Za-z]*$ ]] && refuse "'$w' (-n is --no-verify on git commit)"
    done
  fi
done <<<"$segments"
exit 0
