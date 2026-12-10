#!/usr/bin/env bash
# Claude Code PreToolUse hook for Bash calls, used by implement and fix sessions.
# Blocks `git push` while the branch carries a leftover merge-conflict marker
# line (`<<<<<<<`, `=======` or `>>>>>>>`, as git writes them) that a bad
# conflict resolution left behind, in any file the repo's own checks may not
# read (README, docs, AGENTS.md).
#
# It reads `git diff --check <merge-base of origin/main and HEAD>`, which
# compares that base with the working tree, so a marker that is only staged or
# edited counts too: a call such as `git commit -am x && git push` is checked
# on the tree it starts from. Only the branch's own changes are read, not the
# whole tree. `git diff --check` also reports whitespace problems (with the same
# exit status), so only its "leftover conflict marker" lines count; whitespace
# never blocks. Untracked files aren't read.
#
# Usage: the hook JSON arrives on stdin; the command is .tool_input.command.
# Exit 0 lets the call through. Exit 2 blocks it and returns stderr to the agent.
# Anything that isn't a `git push` passes. It doesn't fetch: the local
# origin/main is enough to find the merge base, and a stale one only widens the
# diff. If origin/main or the merge base can't be resolved, or git diff fails,
# the push passes too, with a note: a broken check must not stall the run.
set -euo pipefail
# shellcheck source=lib/push-hook.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/push-hook.sh"

is_git_push "$(hook_command)" || exit 0

if ! base="$(git merge-base origin/main HEAD 2>/dev/null)" || [[ -z "$base" ]]; then
  echo "block-conflict-marker-push: could not find the merge base of origin/main and HEAD; letting the push through unchecked." >&2
  exit 0
fi

status=0
report="$(git diff --check "$base" 2>&1)" || status=$?
# 0: nothing found. 2: problems found (markers or whitespace). Anything else is
# git failing.
case "$status" in
  0) exit 0 ;;
  2) ;;
  *)
    echo "block-conflict-marker-push: 'git diff --check' failed (git exit $status); letting the push through unchecked." >&2
    exit 0
    ;;
esac

markers=""
while IFS= read -r line; do
  [[ "$line" == *": leftover conflict marker" ]] && markers+="  ${line%: leftover conflict marker}"$'\n'
done <<<"$report"
[[ -n "$markers" ]] || exit 0

{
  echo "Leftover merge-conflict marker lines on this branch (path:line):"
  printf '%s' "$markers"
  echo "Remove them (resolve the conflict, keeping both changes), rerun the checks and commit, then run \`git push\` in a Bash call of its own. This hook checks the tree before the command runs, so a push in the same call as the fix is blocked with everything before it. A Markdown heading underlined with exactly seven \`=\` counts as a marker: use another length or a \`#\` heading."
} >&2
exit 2
