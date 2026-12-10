#!/usr/bin/env bash
# After a fix run with reason=conflict: if the session ended without moving the
# PR's head and the PR still isn't mergeable, hand it to the owner. The conflict
# sweep dispatches one fix per head SHA, so an unchanged head would otherwise
# be skipped forever with auto-merge still on. A PR the sweep sent here because
# GitHub refused `gh pr update-branch` over workflow changes (see
# workflow_handoff) merges cleanly, so it also counts as unresolved while its
# head is behind its base by the commits, whatever its merge state (or when the
# comparison can't be read; unreadable marker comments only matter while the PR
# is behind, or while the comparison can't be read either), unless the session
# was skipped: then nothing tried a rebase, and it isn't escalated here.
# check-conflict.sh skips a hand-off only when it isn't behind, so a skipped
# session means it wasn't. Fails if the PR can't be read, so the step goes red
# rather than looking resolved.
# The fix workflow doesn't run this when check-conflict.sh printed
# mergeable=MERGEABLE and so skipped the session (#176).
#
# Environment:
#   REPO, PR                         the pull request
#   HEAD_SHA                         the PR's head when the gate read it, before the session
#   OUTCOME                          the session step's outcome (success, failure, cancelled, skipped)
#   RUN_URL                          this run's URL
#   MERGEABLE_TRIES, MERGEABLE_WAIT  polls of an UNKNOWN PR (default 12 x 5s)
#   GH_TOKEN                         Agent App token: contents, pull_requests and issues write
#                                    (contents: turning auto-merge off, and the compare read)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO PR HEAD_SHA OUTCOME RUN_URL

json="$(pr_view_settled "$REPO" "$PR" state,headRefOid,baseRefName,labels)"
state="$(jq -r '.state // empty' <<<"$json" 2>/dev/null || true)"
[[ -n "$state" ]] || die "could not read PR #$PR"
head="$(jq -r '.headRefOid' <<<"$json")"
mergeable="$(jq -r '.mergeable' <<<"$json")"
base="$(jq -r '.baseRefName' <<<"$json")"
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
  behind=""
  if [[ "$OUTCOME" != "skipped" ]] && handoff_needs_rebase "$REPO" "$PR" "$head" "$base"; then
    behind=1
  fi
  if [[ -z "$behind" ]]; then
    summary "- #$PR no longer conflicts, though the head is unchanged."
    exit 0
  fi
fi

warn "The conflict fix for #$PR ended ($OUTCOME) without pushing a rebase."
escalate "$REPO" "$PR" "the conflict fix run ended ($OUTCOME) without pushing a rebase: $RUN_URL. This PR still conflicts with its base or is behind it (mergeable: $mergeable)."
summary "- The conflict fix for #$PR ended ($OUTCOME) without pushing a rebase, so the PR is now \`$LABEL_HUMAN\`."
