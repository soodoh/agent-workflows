#!/usr/bin/env bash
# After a fix run with reason=owner (respond resumed an agent PR on the owner's
# reply): if the run left the PR's head where the gate read it, dispatch review
# for that commit. Otherwise the failed agent-review check stays on the head and
# nothing re-reviews it; a push triggers review through pull_request_target.
# This runs whatever the session's outcome, so a session that failed before
# pushing still gets the PR re-reviewed. A session that asked the owner again
# (the PR is agent-waiting or ready-for-human) waits for the reply instead.
#
# It is also where auto-merge comes back on after the owner's reply (respond
# leaves it off, so the PR can't merge before the fix acts on the reply). With
# AUTO_MERGE=true it turns auto-merge on only for an open PR with no owner hold
# whose session step succeeded, after the re-review dispatch above (or the
# push), whether or not the head moved: auto-merge still waits for the
# required checks, agent-review included, on the head. Otherwise it leaves
# auto-merge off and says why in the step summary.
#
# Environment:
#   REPO, PR      the pull request
#   HEAD_SHA      the PR's head when the gate read it, before the session
#   OUTCOME       the session step's outcome (success, failure, cancelled or
#                 skipped); only success lets auto-merge back on
#   AUTO_MERGE    true turns auto-merge back on as above (default off)
#   GH_TOKEN      Agent App token: actions write; pull_requests and contents
#                 write to turn auto-merge on
# Exit: 0 when the PR needs nothing or the steps above ran (a failed
# auto-merge call only warns); non-zero when the PR read or the review
# dispatch fails.
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO PR HEAD_SHA

json="$(gh pr view "$PR" -R "$REPO" --json state,headRefOid,labels)"
state="$(jq -r '.state' <<<"$json")"
head="$(jq -r '.headRefOid' <<<"$json")"
labels="$(jq -r '.labels[].name' <<<"$json")"

if [[ "$state" != "OPEN" ]]; then
  summary "- #$PR is $state: no re-review needed."
  exit 0
fi
if hold="$(owner_hold "$labels")"; then
  summary "- #$PR is labelled \`$hold\`: not dispatching review."
  [[ "${AUTO_MERGE:-}" != "true" ]] || summary "- #$PR: auto-merge stays off while it is held."
  exit 0
fi
if [[ "$head" != "$HEAD_SHA" ]]; then
  summary "- #$PR moved to ${head:0:7}; the push triggers the review."
else
  dispatch "$REPO" review "$PR"
  summary "- #$PR is still at ${head:0:7}; dispatched review."
fi

if [[ "${AUTO_MERGE:-}" != "true" ]]; then exit 0; fi
if [[ "${OUTCOME:-}" != "success" ]]; then
  summary "- #$PR: the session ended ${OUTCOME:-with no outcome}, so it may not have acted on the owner's reply; auto-merge stays off."
  exit 0
fi
if gh pr merge "$PR" -R "$REPO" --auto --squash; then
  summary "- #$PR: turned auto-merge back on."
else
  warn "could not turn auto-merge back on for #$PR"
fi
