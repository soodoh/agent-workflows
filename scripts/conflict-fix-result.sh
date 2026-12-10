#!/usr/bin/env bash
# After a fix run with reason=conflict: if the session ended without moving the
# PR's head and the PR still isn't mergeable, hand it to the owner. The conflict
# sweep dispatches one fix per head SHA, so an unchanged head would otherwise
# be skipped forever with auto-merge still on.
#
# Environment:
#   REPO, PR      the pull request
#   HEAD_SHA      the PR's head when the gate read it, before the session
#   OUTCOME       the session step's outcome (success, failure, cancelled, skipped)
#   RUN_URL       this run's URL
#   GH_TOKEN      Agent App token: contents, pull_requests and issues write
#                 (contents: turning auto-merge off)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO PR HEAD_SHA OUTCOME RUN_URL

json="$(gh pr view "$PR" -R "$REPO" --json state,headRefOid,mergeable,labels)"
state="$(jq -r '.state' <<<"$json")"
head="$(jq -r '.headRefOid' <<<"$json")"
mergeable="$(jq -r '.mergeable' <<<"$json")"
labels="$(jq -r '.labels[].name' <<<"$json")"

if [[ "$state" != "OPEN" ]]; then
  summary "- #$PR is $state: no conflict escalation needed."
  exit 0
fi
if hold="$(owner_hold "$labels")"; then
  summary "- #$PR is labelled \`$hold\`: the owner already has it."
  exit 0
fi
if [[ "$head" != "$HEAD_SHA" ]]; then
  summary "- The conflict fix moved #$PR to ${head:0:7}; CI, review and the next sweep take it from here."
  exit 0
fi
if [[ "$mergeable" == "MERGEABLE" ]]; then
  summary "- #$PR no longer conflicts, though the head is unchanged."
  exit 0
fi

warn "The conflict fix for #$PR ended ($OUTCOME) without pushing a rebase."
escalate "$REPO" "$PR" "the conflict fix run ended ($OUTCOME) without pushing a rebase: $RUN_URL. This PR still conflicts with its base (mergeable: $mergeable)."
summary "- The conflict fix for #$PR ended ($OUTCOME) without pushing a rebase, so the PR is now \`$LABEL_HUMAN\`."
