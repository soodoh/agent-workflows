#!/usr/bin/env bash
# An agent PR was closed. First remove ready-for-human, agent-waiting and
# agent-working from the PR itself (merged or not, whoever closed it, whether or
# not its issue is still open). Then settle its issue so the daily sweep doesn't
# pick it up again:
#   - merged: close the issue as completed, in case the PR body's `Closes #N`
#     was missing (GitHub has usually closed it already).
#   - closed without merging by someone other than the Agent App: comment, drop
#     the agent labels, and close the issue as not planned.
# The issue is the number in the agent/<n>-<slug> branch name.
#
# Environment:
#   REPO      owner/name
#   NUMBER    PR number
#   SENDER    login that closed the PR
#   GH_TOKEN  Agent App token: issues write, pull_requests read
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER SENDER
json="$(gh pr view "$NUMBER" -R "$REPO" --json author,headRefName,state,mergedAt,labels)"
author="$(jq -r '.author.login' <<<"$json")"
[[ "$author" == app/* ]] && author="${author#app/}[bot]"
head="$(jq -r '.headRefName' <<<"$json")"
if ! is_agent_bot "$author" || [[ ! "$head" =~ ^agent/([0-9]+)- ]]; then
  summary "PR #$NUMBER is not an agent PR ($author, $head); nothing to do."
  exit 0
fi
issue="${BASH_REMATCH[1]}"

# Clear the PR's escalation labels whatever happens to the issue below, so this
# runs before the early exits. A failure only warns. GitHub keeps PR labels on
# the PR's issue record, so the issues API (issues: write) is enough.
for label in "$LABEL_HUMAN" "$LABEL_WAITING" "$LABEL_WORKING"; do
  if jq -e --arg l "$label" 'any(.labels[]?; .name == $l)' <<<"$json" >/dev/null; then
    gh api -X DELETE "repos/$REPO/issues/$NUMBER/labels/$label" >/dev/null ||
      warn "could not remove '$label' from PR #$NUMBER"
  fi
done

state="$(gh issue view "$issue" -R "$REPO" --json state --jq .state)"
if [[ "$state" != "OPEN" ]]; then
  summary "Issue #$issue is already closed."
  exit 0
fi

if [[ "$(jq -r '.mergedAt // empty' <<<"$json")" != "" ]]; then
  gh issue close "$issue" -R "$REPO" --reason completed >/dev/null
  summary "PR #$NUMBER merged; closed issue #$issue as completed."
  exit 0
fi

if is_agent_bot "$SENDER"; then
  summary "The Agent App closed PR #$NUMBER itself; issue #$issue left open."
  exit 0
fi

for label in "$LABEL_READY" "$LABEL_WORKING" "$LABEL_WAITING"; do
  gh issue edit "$issue" -R "$REPO" --remove-label "$label" >/dev/null 2>&1 || true
done
gh issue close "$issue" -R "$REPO" --reason "not planned" --comment \
  "PR #$NUMBER was closed without merging, so this issue is closed as not planned. To try again, reopen it and add \`$LABEL_READY\`." >/dev/null
summary "PR #$NUMBER closed without merging by $SENDER; closed issue #$issue as not planned."
