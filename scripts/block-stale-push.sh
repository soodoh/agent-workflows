#!/usr/bin/env bash
# PreToolUse hook for Bash/run_command calls, used by implement sessions.
# Blocks `git push` while origin/main has commits that HEAD lacks, so the agent
# rebases and reruns the checks before its first push instead of after it.
#
# Speaks both Claude Code and agy PreToolUse protocols via scripts/lib/push-hook.sh.
# Anything that isn't a `git push` passes. If the fetch fails the push passes
# too, with a note: a network blip must not stall the run.
set -euo pipefail
# shellcheck source=lib/push-hook.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/push-hook.sh"

hook_init
is_git_push "$HOOK_COMMAND" || hook_allow

if ! git fetch -q origin main; then
  echo "block-stale-push: 'git fetch origin main' failed; letting the push through unchecked." >&2
  hook_allow
fi

status=0
git merge-base --is-ancestor origin/main HEAD || status=$?
case "$status" in
  0) hook_allow ;;
  1)
    hook_deny "origin/main has moved: rebase onto origin/main and rerun the checks in one command call, then run \`git push\` in a call of its own. This hook checks HEAD before the command runs, so a push in the same call as the rebase is blocked with everything before it."
    ;;
  *)
    echo "block-stale-push: could not compare HEAD with origin/main (git exit $status); letting the push through unchecked." >&2
    hook_allow
    ;;
esac
