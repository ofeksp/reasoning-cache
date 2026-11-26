#!/usr/bin/env bash
# gate-weight: 8
# Tests for scripts/propose-pr: every refusal (usage, bad file, already on origin/main, branch
# exists) touches nothing; failures after the worktree exists (push, gh pr create, merge-pr) keep
# it and name it; the happy path pushes a commit of only that file on origin/main, opens the PR
# with the right title and body, calls merge-pr with the full SHA inside the worktree, then removes
# the worktree and the local branch. The caller's checkout (branch, HEAD, status) never changes.
# A local bare repository is origin, gh is a fake on PATH, merge-pr is a fake via
# PROPOSE_PR_MERGE_PR. Its own HOME and TMPDIR. Run: scripts/tests/propose-pr.test.sh
set -euo pipefail
. "$(dirname "$0")/../lib/env-reset.sh" && gate_env_reset || exit 1
here="$(cd "$(dirname "$0")" && pwd)"
scripts="$(cd "$here/.." && pwd)"
t="$(cd "$(mktemp -d)" && pwd -P)"
trap 'rm -rf "$t"' EXIT
unset PROPOSE_PR_MERGE_PR
export HOME="$t/home" XDG_CACHE_HOME="$t/cache" TMPDIR="$t/tmp" GIT_CONFIG_NOSYSTEM=1 STUB="$t/stub"
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t.invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t.invalid
mkdir -p "$HOME" "$TMPDIR" "$t/bin" "$STUB"
git config --global init.defaultBranch main

# Fake gh: `pr create` records its arguments (one per line, then ---) and prints a PR URL; fails
# with $STUB/fail-create.
cat >"$t/bin/gh" <<'EOF'
#!/usr/bin/env bash
case "$1 $2" in
  "pr create")
    [[ -e "$STUB/fail-create" ]] && { echo "gh: simulated failure" >&2; exit 1; }
    shift 2; { printf '%s\n' "$@"; echo ---; } >>"$STUB/create"
    echo "https://example.invalid/o/r/pull/42" ;;
  *) echo "fake gh: unhandled: $*" >&2; exit 1 ;;
esac
EOF
# Fake merge-pr: records "<cwd>|<branch>|<args>"; fails with $STUB/fail-merge.
cat >"$t/bin/fake-merge-pr" <<'EOF'
#!/usr/bin/env bash
echo "$(pwd -P)|$(git branch --show-current)|$*" >>"$STUB/merge"
[[ ! -e "$STUB/fail-merge" ]]
EOF
chmod +x "$t/bin"/*
export PATH="$t/bin:$PATH" PROPOSE_PR_MERGE_PR="$t/bin/fake-merge-pr"

fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; shift; local f; for f in "$@"; do [[ -e "$f" ]] && sed 's/^/     /' "$f"; done; fail=1; }

# --- origin and the caller's checkout --------------------------------------------------------------
origin="$t/origin.git" seed="$t/seed" repo="$t/repo"
git init -q --bare "$origin"
git init -q "$seed"
mkdir -p "$seed/docs/proposals" "$seed/scripts"
echo readme >"$seed/docs/proposals/README.md"
printf '# Proposal: <title>\n' >"$seed/docs/proposals/TEMPLATE.md"
printf '# Proposal: Old one\n' >"$seed/docs/proposals/2026-11-01-old.md"
cp "$scripts/propose-pr" "$seed/scripts/"
echo code >"$seed/code.txt"
(cd "$seed" && git add -A && git commit -qm base && git remote add origin "$origin" && git push -q origin main)
git clone -q "$origin" "$repo"
# The caller sits on another branch with uncommitted work: none of it may change.
(cd "$repo" && git checkout -q -b feature && echo local >>code.txt && echo scratch >notes.txt)
# A push hook on origin, switched on by $STUB/reject-push.
printf '#!/bin/sh\n[ ! -e "%s/reject-push" ] || { echo "rejected by test hook" >&2; exit 1; }\n' "$STUB" >"$origin/hooks/pre-receive"
chmod +x "$origin/hooks/pre-receive"

caller_state() {
  (cd "$repo" && git symbolic-ref HEAD && git rev-parse HEAD && git status --porcelain --untracked-files=all &&
    git diff && git worktree list --porcelain | grep -c '^worktree ' && git branch --list 'proposal/*')
}
proposal() { # <name> [<title line>]: writes docs/proposals/<name> in the caller's working copy
  local f="$repo/docs/proposals/$1"
  {
    printf '%s\n\n**Status:** proposed\n\n' "${2-# Proposal: Title of $1}"
    printf '## Problem\nFirst line of the problem.\nSecond line of it.\n\nAnother paragraph.\n\n## Proposal\nDo it.\n'
  } >"$f"
}
# run <name> <want-exit> <args>...: from the caller's root; output in $t/out, $t/err.
run() {
  local name="$1" want="$2" got; shift 2
  rm -f "$STUB/create" "$STUB/merge"
  before="$(caller_state)"
  set +e; (cd "$repo" && scripts/propose-pr "$@") >"$t/out" 2>"$t/err"; got=$?; set -e
  if [[ "$got" == "$want" ]]; then ok "$name: exit $want"; else bad "$name: exit $got (want $want)" "$t/out" "$t/err"; fi
}
untouched() { # <name>: refusal before any worktree: caller unchanged, no temp dir, no gh, no merge
  local after; after="$(caller_state)"
  if [[ "$before" == "$after" && -z "$(ls "$TMPDIR")" && ! -e "$STUB/create" && ! -e "$STUB/merge" ]]; then
    ok "$1: caller unchanged, nothing created, gh and merge-pr not called"
  else bad "$1: something changed (tmp: $(ls "$TMPDIR" | tr '\n' ' '))" "$t/err"; echo "     before: $before"; echo "     after:  $after"; fi
}
kept_wt() { sed -n 's/.*Worktree kept at \(.*\) (branch .*/\1/p' "$t/err" | head -n 1; }
# kept <name> <step-text>: a failure after the worktree exists keeps it and names it and the step.
kept() {
  local wt; wt="$(kept_wt)"
  if [[ -n "$wt" && -d "$wt" ]] && grep -q "FAILED at: $2" "$t/err" &&
    git -C "$repo" worktree list --porcelain | grep -qx "worktree $wt"; then
    ok "$1: worktree kept at its printed path, step '$2' named"
  else bad "$1: worktree not kept or not named" "$t/err"; fi
  [[ "$(git -C "$repo" symbolic-ref HEAD)" == refs/heads/feature ]] && ok "$1: caller still on feature" ||
    bad "$1: caller's branch changed"
  # Clean up for the next case.
  [[ -n "$wt" ]] && git -C "$repo" worktree remove --force "$wt"
  rm -rf "$TMPDIR"/*
}

# --- usage -----------------------------------------------------------------------------------------
proposal 2026-11-26-usage.md
run "no arguments" 64;                                                         untouched "no arguments"
run "two files" 64 docs/proposals/2026-11-26-usage.md docs/proposals/2026-11-26-usage.md; untouched "two files"
run "--trailer without a value" 64 docs/proposals/2026-11-26-usage.md --trailer; untouched "--trailer without a value"
run "unknown flag" 64 docs/proposals/2026-11-26-usage.md --body x;             untouched "unknown flag"
rm "$repo/docs/proposals/2026-11-26-usage.md"

# --- the file ------------------------------------------------------------------------------------
run "missing file" 2 docs/proposals/2026-11-26-nope.md;   untouched "missing file"
run "README.md" 2 docs/proposals/README.md;               untouched "README.md"
run "TEMPLATE.md" 2 docs/proposals/TEMPLATE.md;           untouched "TEMPLATE.md"
grep -q "not a proposal" "$t/err" && ok "TEMPLATE.md: says it is not a proposal" || bad "TEMPLATE.md message" "$t/err"
cp "$repo/docs/proposals/TEMPLATE.md" "$repo/docs/proposals/foo.md"
run "no date in the name" 2 docs/proposals/foo.md;        untouched "no date in the name"
rm "$repo/docs/proposals/foo.md"
mkdir -p "$repo/docs/other"; proposal 2026-11-26-x.md; mv "$repo/docs/proposals/2026-11-26-x.md" "$repo/docs/other/"
run "not under docs/proposals" 2 docs/other/2026-11-26-x.md; untouched "not under docs/proposals"
rm -r "$repo/docs/other"
proposal 2026-11-26-Upper.md
run "uppercase slug" 2 docs/proposals/2026-11-26-Upper.md; untouched "uppercase slug"
rm "$repo/docs/proposals/2026-11-26-Upper.md"
mkdir -p "$t/elsewhere/docs/proposals"; proposal 2026-11-26-out.md
mv "$repo/docs/proposals/2026-11-26-out.md" "$t/elsewhere/docs/proposals/"
run "file outside the repository" 2 "$t/elsewhere/docs/proposals/2026-11-26-out.md"; untouched "file outside the repository"
proposal 2026-11-26-notitle.md "# Something else"
run "no '# Proposal:' heading" 2 docs/proposals/2026-11-26-notitle.md; untouched "no '# Proposal:' heading"
rm "$repo/docs/proposals/2026-11-26-notitle.md"

# --- already exists --------------------------------------------------------------------------------
printf '# Proposal: Old one, edited\n' >"$repo/docs/proposals/2026-11-01-old.md"
run "file already on origin/main" 3 docs/proposals/2026-11-01-old.md; untouched "file already on origin/main"
git -C "$repo" checkout -q -- docs/proposals/2026-11-01-old.md

proposal 2026-11-26-localbr.md
git -C "$repo" branch proposal/localbr
run "branch exists locally" 3 docs/proposals/2026-11-26-localbr.md; untouched "branch exists locally"
git -C "$repo" branch -q -D proposal/localbr; rm "$repo/docs/proposals/2026-11-26-localbr.md"

proposal 2026-11-26-remotebr.md
git -C "$seed" push -q origin main:refs/heads/proposal/remotebr
run "branch exists on origin" 3 docs/proposals/2026-11-26-remotebr.md; untouched "branch exists on origin"
rm "$repo/docs/proposals/2026-11-26-remotebr.md"

# --- failures after the worktree exists ------------------------------------------------------------
proposal 2026-11-26-pushfail.md; touch "$STUB/reject-push"
run "push rejected" 4 docs/proposals/2026-11-26-pushfail.md; kept "push rejected" "git push"
rm "$STUB/reject-push"; git -C "$repo" branch -q -D proposal/pushfail; rm "$repo/docs/proposals/2026-11-26-pushfail.md"

proposal 2026-11-26-createfail.md; touch "$STUB/fail-create"
run "gh pr create fails" 5 docs/proposals/2026-11-26-createfail.md; kept "gh pr create fails" "gh pr create"
rm "$STUB/fail-create"; [[ ! -e "$STUB/merge" ]] && ok "gh pr create fails: merge-pr not called" || bad "merge-pr called after a failed create"
git -C "$repo" branch -q -D proposal/createfail; rm "$repo/docs/proposals/2026-11-26-createfail.md"

proposal 2026-11-26-mergefail.md; touch "$STUB/fail-merge"
run "merge-pr fails" 6 docs/proposals/2026-11-26-mergefail.md; kept "merge-pr fails" "scripts/merge-pr 42"
rm "$STUB/fail-merge"; git -C "$repo" branch -q -D proposal/mergefail; rm "$repo/docs/proposals/2026-11-26-mergefail.md"

# --- happy path ------------------------------------------------------------------------------------
main_before="$(git -C "$origin" rev-parse main)"
proposal 2026-11-26-happy-idea.md "# Proposal: A happy \`idea\`"
tr1="Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>" tr2="Refs: #1"
run "happy path" 0 docs/proposals/2026-11-26-happy-idea.md --trailer "$tr1" --trailer "$tr2"
after="$(caller_state)"
sha="$(git -C "$origin" rev-parse refs/heads/proposal/happy-idea 2>/dev/null || true)"
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] && ok "happy: branch proposal/happy-idea pushed to origin" || bad "happy: branch not on origin" "$t/err"
if [[ -n "$sha" ]]; then
  [[ "$(git -C "$origin" rev-parse "$sha^")" == "$main_before" ]] && ok "happy: its parent is origin/main" || bad "happy: parent is not origin/main"
  [[ "$(git -C "$origin" diff --name-only "$sha^" "$sha")" == docs/proposals/2026-11-26-happy-idea.md ]] &&
    ok "happy: the commit holds only the proposal file" || bad "happy: commit files: $(git -C "$origin" diff --name-only "$sha^" "$sha" | tr '\n' ' ')"
  cmp -s <(git -C "$origin" show "$sha:docs/proposals/2026-11-26-happy-idea.md") "$repo/docs/proposals/2026-11-26-happy-idea.md" &&
    ok "happy: committed content is the caller's file" || bad "happy: committed content differs"
  want_msg="$(printf 'docs(proposal): A happy `idea`\n\n%s\n%s' "$tr1" "$tr2")"
  [[ "$(git -C "$origin" log -1 --format=%B "$sha")" == "$want_msg" ]] &&
    ok "happy: commit message is the subject, a blank line and the trailers" ||
    { bad "happy: commit message"; git -C "$origin" log -1 --format=%B "$sha" | sed 's/^/     /'; }
fi
want_create="$(printf '%s\n' --base main --head proposal/happy-idea --title 'docs(proposal): A happy `idea`' --body \
  "$(printf 'First line of the problem.\nSecond line of it.\n\nFile: docs/proposals/2026-11-26-happy-idea.md')" ---)"
[[ "$(cat "$STUB/create" 2>/dev/null)" == "$want_create" ]] && ok "happy: gh pr create with the subject as title and summary + File: as body" ||
  bad "happy: gh pr create arguments" "$STUB/create"
merge_line="$(cat "$STUB/merge" 2>/dev/null)"
IFS='|' read -r m_cwd m_branch m_args <<<"$merge_line"
[[ "$m_args" == "42 $sha" && "$m_branch" == proposal/happy-idea && "$m_cwd" == "$TMPDIR"/propose-pr.*/wt ]] &&
  ok "happy: merge-pr <n> <full-sha> ran inside the throwaway worktree" || bad "happy: merge-pr call '$merge_line'"
[[ -z "$(ls "$TMPDIR")" && ! -d "$m_cwd" ]] && ok "happy: worktree directory removed" || bad "happy: temp dir left: $(ls "$TMPDIR")"
git -C "$repo" show-ref --verify --quiet refs/heads/proposal/happy-idea && bad "happy: local branch left" || ok "happy: local branch deleted"
[[ "$before" == "$after" ]] && ok "happy: caller's branch, HEAD, status and worktree list unchanged" ||
  { bad "happy: caller changed"; echo "     before: $before"; echo "     after:  $after"; }
grep -qx "https://example.invalid/o/r/pull/42" "$t/out" && ok "happy: prints the PR URL" || bad "happy: no PR URL" "$t/out"

# From a subdirectory, a relative path; a long first paragraph is cut at 3 lines.
proposal 2026-11-26-sub.md
printf '# Proposal: Sub\n\n## Proposal\nl1\nl2\nl3\nl4\nl5\n' >"$repo/docs/proposals/2026-11-26-sub.md"
rm -f "$STUB/create" "$STUB/merge"
set +e; (cd "$repo/docs" && ../scripts/propose-pr proposals/2026-11-26-sub.md) >"$t/out" 2>"$t/err"; rc=$?; set -e
[[ $rc == 0 ]] && git -C "$origin" show-ref --verify --quiet refs/heads/proposal/sub &&
  ok "subdirectory + relative path: merged" || bad "subdirectory run: exit $rc" "$t/err"
grep -A1 -x -- --body "$STUB/create" | tail -n 1 | grep -qx l1 &&
  [[ "$(sed -n '/^--body$/,/^---$/p' "$STUB/create")" == "$(printf -- '--body\nl1\nl2\nl3\n...\n\nFile: docs/proposals/2026-11-26-sub.md\n---')" ]] &&
  ok "summary: first paragraph under ## Proposal, cut at 3 lines" || bad "summary cut" "$STUB/create"
exit "$fail"
