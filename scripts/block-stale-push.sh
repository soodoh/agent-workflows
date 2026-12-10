#!/usr/bin/env bash
# Claude Code PreToolUse hook for Bash calls, used by implement sessions.
# Blocks `git push` while origin/main has commits that HEAD lacks, so the agent
# rebases and reruns the checks before its first push instead of after it.
#
# The hook runs before the Bash call does, on the HEAD the call starts from. A
# call such as `git rebase origin/main && git push` is blocked as a whole, with
# the rebase and everything else in it never run, so the push needs a call of its own.
#
# Usage: the hook JSON arrives on stdin; the command is .tool_input.command.
# Exit 0 lets the call through. Exit 2 blocks it and returns stderr to the agent.
# Anything that isn't a `git push` passes. If the fetch fails the push passes
# too, with a note: a network blip must not stall the run.
set -euo pipefail

command="$(jq -r '.tool_input.command // empty')"

# `git push` where a command starts (the start, or after `&&`, `||`, `;`, `|`, `(` or a newline),
# with options such as `-C dir` or `-c k=v` before it. Words inside a commit message or PR body don't match.
nl=$'\n'
push_re="(^|[;&|(${nl}])[[:space:]]*git([[:space:]]+-[^[:space:]]+([[:space:]]+[^-[:space:]][^[:space:]]*)?)*[[:space:]]+push([[:space:];&|)]|\$)"
[[ "$command" =~ $push_re ]] || exit 0

if ! git fetch -q origin main; then
  echo "block-stale-push: 'git fetch origin main' failed; letting the push through unchecked." >&2
  exit 0
fi

status=0
git merge-base --is-ancestor origin/main HEAD || status=$?
case "$status" in
  0) exit 0 ;;
  1)
    echo "origin/main has moved: rebase onto origin/main and rerun the checks in one Bash call, then run \`git push\` in a call of its own. This hook checks HEAD before the command runs, so a push in the same call as the rebase is blocked with everything before it." >&2
    exit 2
    ;;
  *)
    echo "block-stale-push: could not compare HEAD with origin/main (git exit $status); letting the push through unchecked." >&2
    exit 0
    ;;
esac
