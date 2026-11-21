#!/usr/bin/env bash
# Claude Code PreToolUse hook (matcher: Bash): refuse git commands that skip the git hooks.
# Exit 2 = refuse the tool call; the agent sees the message on stderr.
#
# This guards against accidental or casual hook skipping; it is not a sandbox. Deliberate
# evasion is still against CLAUDE.md, and `scripts/gate-pr`/CI are the backstop.
#
# The command is normalised first: line continuations joined, quotes and backslashes dropped,
# lower-cased. Then, if it mentions git, prek or pre-commit at all, it is refused when it has:
#   `--no-v` (git accepts abbreviations of --no-verify), `core.hooks`/`hooksPath`, `GIT_CONFIG`
#   (config from the environment), `SKIP=`/`PREK_SKIP=`, `commit-tree`, `.git/hooks`, or
#   `prek|pre-commit uninstall`;
# and a git commit segment (split on ; & | newline) is refused when it has `-n` or a short-flag
# cluster containing `n` (`-nm`, `-an`). A segment is a git commit when a `git` word is followed
# later by a `commit` word (`git -C dir commit`), when it has a `commit` word and a `$`
# (`$g commit`, `$(which git) commit`), or when it defines an alias to commit
# (`git -c alias.ci=commit ci -n`). Shell punctuation ( ) ` { } < > $ is turned into spaces
# before the split, so `(git commit -n)` or `$(git commit -n)` count too.
# So `rg -n commit_id` or `git log -n 5` are not refused.
# The check is textual, so a commit message that mentions these flags is refused too: a false
# refusal is cheaper than a bypass (reword the message, or commit with `-F <file>`).
# Malformed JSON is inspected raw, so it fails closed. The `permissions.deny` entries in
# .claude/settings.json stay as a second layer.
# Tested by .claude/hooks/no-verify-hook.test.sh. (B4, docs/orchestration-review.md)
set -euo pipefail

input="$(cat)"
cmd="$input"
if command -v jq >/dev/null 2>&1; then
  # Valid JSON: the command (possibly empty). Invalid JSON: keep the raw input (fail closed).
  if parsed="$(printf '%s' "$input" | jq -er '.tool_input.command // ""' 2>/dev/null)"; then
    cmd="$parsed"
  fi
fi
[[ -z "$cmd" ]] && exit 0

refuse() {
  echo "Refused by .claude/hooks/no-verify-hook.sh: $1. Git hooks must run on every commit and" \
    "push (CLAUDE.md). If this is a false match on quoted text, reword it or use 'git commit -F <file>'." >&2
  exit 2
}

continuation=$'\\\n'
cmd="${cmd//"$continuation"/ }"
flat="$(printf '%s' "$cmd" | tr -d "\"'\\\\" | tr '[:upper:]' '[:lower:]')"

[[ "$flat" =~ (^|[^a-z0-9_.-])(git|prek|pre-commit)([^a-z0-9_-]|$) ]] || exit 0

[[ "$flat" == *--no-v* ]] && refuse "--no-verify (or an abbreviation of it)"
[[ "$flat" == *core.hooks* || "$flat" == *hookspath* ]] && refuse "core.hooksPath override"
[[ "$flat" == *git_config* ]] && refuse "git config from the environment (GIT_CONFIG_*)"
[[ "$flat" =~ (^|[^a-z0-9_])(prek_)?skip= ]] && refuse "SKIP= skips hooks"
[[ "$flat" == *commit-tree* ]] && refuse "git commit-tree (commits without hooks)"
[[ "$flat" == *.git/hooks* ]] && refuse "touching .git/hooks"
[[ "$flat" =~ (prek|pre-commit)[[:space:]]+uninstall ]] && refuse "uninstalling the git hooks"

segments="$(printf '%s\n' "$flat" | tr ';&|' '\n\n\n')"
while IFS= read -r seg; do
  has_dollar=0
  [[ "$seg" == *'$'* ]] && has_dollar=1
  spaced="$(printf '%s' "$seg" | tr '()`{}<>$' '        ')"
  read -r -a words <<<"$spaced"
  is_commit=0
  [[ "$seg" == *alias.*commit* ]] && is_commit=1
  seen_git=0
  for w in ${words[@]+"${words[@]}"}; do
    if [[ "$w" == git || "$w" == */git || "$w" == git.exe || "$w" == */git.exe ]]; then seen_git=1
    elif [[ "$w" == commit ]] && (( seen_git || has_dollar )); then is_commit=1
    fi
  done
  (( is_commit )) || continue
  for w in ${words[@]+"${words[@]}"}; do
    [[ "$w" =~ ^-[a-z]*n[a-z]*$ ]] && refuse "'$w' (-n is --no-verify on git commit)"
  done
done <<<"$segments"
exit 0
