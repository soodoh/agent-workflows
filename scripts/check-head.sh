#!/usr/bin/env bash
# Tell a queued review or CI fix whether the PR head moved while it waited. A fix
# with reason=review or reason=ci waits in the fix queue, and another fix may
# have pushed a newer head before it starts. That push already triggered a new
# review and a new CI run, so a session on the old findings has nothing to add.
# Compares the PR's current headRefOid with the head the gate job read when the
# run started. Prints moved=true|false; the workflow skips the Fix session on
# moved=true. On a move, this script writes a notice and a step-summary line
# naming both SHAs.
#
# Fails open, like check-conflict.sh: if the current head can't be read (a gh
# error or an empty value), or the expected head is empty, it warns and prints
# moved=false so the fix runs as it did before. Writes nothing to the PR.
#
# Environment:
#   REPO, NUMBER   the pull request
#   HEAD_SHA       the PR head the gate job recorded (its head_sha output)
#   GH_TOKEN       Agent App token: pull_requests read
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER

if [[ -z "${HEAD_SHA:-}" ]]; then
  warn "no expected head SHA for PR #$NUMBER; running the fix anyway"
  out moved false
  exit 0
fi

# (set -e is off in an if condition, so a failed gh lands in the warning.)
if ! current="$(gh pr view "$NUMBER" -R "$REPO" --json headRefOid --jq .headRefOid)" || [[ -z "$current" ]]; then
  warn "could not read the head of PR #$NUMBER; running the fix anyway"
  out moved false
  exit 0
fi

if [[ "$current" == "$HEAD_SHA" ]]; then
  out moved false
  exit 0
fi

out moved true
notice "PR #$NUMBER moved from $HEAD_SHA to $current while this fix waited; the push re-triggers review and CI, so no session is needed."
summary "PR #$NUMBER moved from \`$HEAD_SHA\` to \`$current\` while this fix waited; the push re-triggers review/CI, so the Fix session was skipped."
