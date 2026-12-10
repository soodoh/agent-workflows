#!/usr/bin/env bash
# Claude Code PreToolUse hook for Bash calls, used by fix sessions.
# Blocks `git push` once the session's PR is no longer open. A fix session can
# run for a long time, and the owner may merge or close its PR meanwhile; the
# merge deletes the head branch, and a plain `git push` would create it again
# with no PR (seen on PR #92).
#
# Usage: block-closed-pr-push.sh PR_NUMBER, with the hook JSON on stdin; the
# command is .tool_input.command. The workflow writes the PR number into the
# hook command, so the session can't change it.
# Environment: GH_TOKEN and GH_REPO, which the session already has (the hook
# inherits the session's environment).
# Exit 0 lets the call through. Exit 2 blocks it and returns stderr to the agent.
# Anything that isn't a `git push` passes without a gh call. If the PR's state
# can't be read (a network blip, or an expired token), the push passes too,
# with a note: a failed read must not stall the run.
set -euo pipefail
# shellcheck source=lib/push-hook.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/push-hook.sh"

pr="${1-}"
is_git_push "$(hook_command)" || exit 0

if [[ ! "$pr" =~ ^[0-9]+$ ]]; then
  echo "block-closed-pr-push: no PR number was given (got '$pr'); letting the push through unchecked." >&2
  exit 0
fi

if ! state="$(gh pr view "$pr" --json state --jq .state)" || [[ -z "$state" ]]; then
  echo "block-closed-pr-push: could not read the state of PR #$pr; letting the push through unchecked." >&2
  exit 0
fi
[[ "$state" == "OPEN" ]] && exit 0

echo "PR #$pr is $state: it merged or closed during this run. Stop here: push nothing (a push would recreate its deleted branch), don't edit the PR body, and say in your run notes on PR #$pr that it was $state before you could push." >&2
exit 2
