#!/usr/bin/env bash
# Tell a queued conflict fix whether the PR still conflicts. A fix with
# reason=conflict waits in the fix queue, and another fix (owner, review or CI)
# may have rebased the PR before it starts. Prints mergeable=MERGEABLE,
# CONFLICTING, UNKNOWN or BEHIND; the workflow skips the Fix session on
# MERGEABLE. UNKNOWN (still not computed after the last try) is treated like
# CONFLICTING. BEHIND is mainly for a PR the unblock sweep sent here because
# GitHub refused `gh pr update-branch` (the base changed workflow files and the
# App can't merge those in; the sweep's marker comment for this head says so,
# see workflow_handoff): such a PR merges cleanly, so it reads MERGEABLE, but it
# still needs the rebase. It is BEHIND while its head is behind its base by the
# commits (see handoff_needs_rebase), whatever its merge state, and also when
# the comparison can't be read (fail open: run the session). If the marker
# comments can't be read, the comparison alone decides, so only a PR that is
# behind its base gets the session (or any MERGEABLE PR, if the comparison
# can't be read either). Any other conflict fix keeps the old rule: MERGEABLE
# skips the session. BEHIND rides on the workflow's `mergeable` step output.
#
# Environment:
#   REPO, NUMBER                     the pull request
#   MERGEABLE_TRIES, MERGEABLE_WAIT  polls of an UNKNOWN PR (default 12 x 5s)
#   GH_TOKEN                         Agent App token: pull_requests read, issues read (marker comments), contents read (compare)
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO NUMBER

# Fail open: if the read fails, report UNKNOWN so the fix runs as it did before.
# (set -e is off on the left of ||, so check the output rather than the status.)
json="$(pr_view_settled "$REPO" "$NUMBER" baseRefName,headRefOid || true)"
mergeable="$(jq -r '.mergeable // empty' <<<"$json" 2>/dev/null || true)"
if [[ -z "$mergeable" ]]; then
  warn "could not read mergeability of PR #$NUMBER; running the fix anyway"
  mergeable=UNKNOWN
fi
if [[ "$mergeable" == "MERGEABLE" ]]; then
  base="$(jq -r '.baseRefName // empty' <<<"$json" 2>/dev/null || true)"
  head="$(jq -r '.headRefOid // empty' <<<"$json" 2>/dev/null || true)"
  if handoff_needs_rebase "$REPO" "$NUMBER" "$head" "$base"; then
    mergeable=BEHIND
  fi
fi
out mergeable "$mergeable"
if [[ "$mergeable" == "MERGEABLE" ]]; then
  notice "PR #$NUMBER no longer conflicts with its base: the conflict is already resolved, so no session is needed."
  summary "PR #$NUMBER no longer conflicts with its base: the conflict is already resolved, so the Fix session was skipped."
fi
