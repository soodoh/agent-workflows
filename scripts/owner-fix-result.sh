#!/usr/bin/env bash
# After a fix run with reason=owner (respond resumed an agent PR on the owner's
# reply): if the run left the PR's head where the gate read it, dispatch review
# for that commit. Otherwise the failed agent-review check stays on the head and
# nothing re-reviews it; a push triggers review through pull_request_target.
# This runs whatever the session's outcome, so a session that failed before
# pushing still gets the PR re-reviewed. A session that asked the owner again
# (the PR is agent-waiting or ready-for-human) waits for the reply instead.
#
# Environment:
#   REPO, PR      the pull request
#   HEAD_SHA      the PR's head when the gate read it, before the session
#   GH_TOKEN      Agent App token: pull_requests read, actions write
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
  exit 0
fi
if [[ "$head" != "$HEAD_SHA" ]]; then
  summary "- #$PR moved to ${head:0:7}; the push triggers the review."
  exit 0
fi
dispatch "$REPO" review "$PR"
summary "- #$PR is still at ${head:0:7}; dispatched review."
