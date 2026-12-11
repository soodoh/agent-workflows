#!/usr/bin/env bash
# PreToolUse hook for Bash/run_command calls, used by fix sessions.
# Blocks `git push` once the session's PR is no longer open. A fix session can
# run for a long time, and the owner may merge or close its PR meanwhile; the
# merge deletes the head branch, and a plain `git push` would create it again
# with no PR (seen on PR #92).
#
# Usage: block-closed-pr-push.sh PR_NUMBER
# Speaks both Claude Code and agy PreToolUse protocols via scripts/lib/push-hook.sh.
# Environment: GH_TOKEN and GH_REPO, which the session already has.
set -euo pipefail
# shellcheck source=lib/push-hook.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/push-hook.sh"

pr="${1-}"
hook_init
is_git_push "$HOOK_COMMAND" || hook_allow

if [[ ! "$pr" =~ ^[0-9]+$ ]]; then
  echo "block-closed-pr-push: no PR number was given (got '$pr'); letting the push through unchecked." >&2
  hook_allow
fi

if ! state="$(gh pr view "$pr" --json state --jq .state)" || [[ -z "$state" ]]; then
  echo "block-closed-pr-push: could not read the state of PR #$pr; letting the push through unchecked." >&2
  hook_allow
fi
[[ "$state" == "OPEN" ]] && hook_allow

hook_deny "PR #$pr is $state: it merged or closed during this run. Stop here: push nothing (a push would recreate its deleted branch), don't edit the PR body, and say in your run notes on PR #$pr that it was $state before you could push."
