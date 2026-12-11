#!/usr/bin/env bash
# PreToolUse hook for Bash/run_command calls, used by implement and fix sessions.
# Blocks `git push` while the branch carries a leftover merge-conflict marker
# line (`<<<<<<<`, `=======` or `>>>>>>>`, as git writes them) that a bad
# conflict resolution left behind, in any file the repo's own checks may not
# read (README, docs, AGENTS.md).
#
# Speaks both Claude Code and agy PreToolUse protocols via scripts/lib/push-hook.sh.
set -euo pipefail
# shellcheck source=lib/push-hook.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/push-hook.sh"

hook_init
is_git_push "$HOOK_COMMAND" || hook_allow

if ! base="$(git merge-base origin/main HEAD 2>/dev/null)" || [[ -z "$base" ]]; then
  echo "block-conflict-marker-push: could not find the merge base of origin/main and HEAD; letting the push through unchecked." >&2
  hook_allow
fi

status=0
report="$(git diff --check "$base" 2>&1)" || status=$?
# 0: nothing found. 2: problems found (markers or whitespace). Anything else is
# git failing.
case "$status" in
  0) hook_allow ;;
  2) ;;
  *)
    echo "block-conflict-marker-push: 'git diff --check' failed (git exit $status); letting the push through unchecked." >&2
    hook_allow
    ;;
esac

markers=""
while IFS= read -r line; do
  [[ "$line" == *": leftover conflict marker" ]] && markers+="  ${line%: leftover conflict marker}"$'\n'
done <<<"$report"
[[ -n "$markers" ]] || hook_allow

# shellcheck disable=SC2016 # backticks are literal markdown, not command substitution
msg="$(printf 'Leftover merge-conflict marker lines on this branch (path:line):\n%sRemove them (resolve the conflict, keeping both changes), rerun the checks and commit, then run `git push` in a Bash call of its own. This hook checks the tree before the command runs, so a push in the same call as the fix is blocked with everything before it. A Markdown heading underlined with exactly seven `=` counts as a marker: use another length or a `#` heading.' "$markers")"
hook_deny "$msg"
