#!/usr/bin/env bash
# Tell a queued conflict fix whether the PR still conflicts. A fix with
# reason=conflict waits in the fix queue, and another fix (owner, review or CI)
# may have rebased the PR before it starts. Prints mergeable=MERGEABLE,
# CONFLICTING or UNKNOWN; the workflow skips the Fix session on MERGEABLE.
# UNKNOWN (still not computed after the last try) is treated like CONFLICTING.
#
# Environment:
#   REPO, NUMBER                     the pull request
#   MERGEABLE_TRIES, MERGEABLE_WAIT  polls of an UNKNOWN PR (default 12 x 5s)
#   GH_TOKEN                         Agent App token: pull_requests read
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER

# Fail open: if the read fails, report UNKNOWN so the fix runs as it did before.
# (set -e is off on the left of ||, so check the output rather than the status.)
mergeable="$(pr_view_settled "$REPO" "$NUMBER" | jq -r '.mergeable // empty' 2>/dev/null || true)"
if [[ -z "$mergeable" ]]; then
  warn "could not read mergeability of PR #$NUMBER; running the fix anyway"
  mergeable=UNKNOWN
fi
out mergeable "$mergeable"
if [[ "$mergeable" == "MERGEABLE" ]]; then
  notice "PR #$NUMBER no longer conflicts with its base: the conflict is already resolved, so no session is needed."
  summary "PR #$NUMBER no longer conflicts with its base: the conflict is already resolved, so the Fix session was skipped."
fi
