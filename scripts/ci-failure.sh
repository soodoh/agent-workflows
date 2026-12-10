#!/usr/bin/env bash
# React to a failed CI run on an agent/* branch: dispatch fix, at most
# MAX_ATTEMPTS times per PR, then hand the PR to the owner.
#
# Attempts are tracked as marker comments (<!-- agent:ci-fix -->) that the
# Agent App posts on the PR, so the count survives re-runs and is visible.
# A PR labelled ready-for-human or agent-waiting is skipped (action=skip).
#
# Environment:
#   REPO, HEAD_BRANCH, HEAD_SHA, RUN_URL   from the workflow_run event
#   PR             PR number, if the event carried one (optional)
#   MAX_ATTEMPTS   default 2
#   DRY_RUN=1      print what would happen without writing
#   GH_TOKEN       Agent App token: issues, pull_requests, contents and actions write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO HEAD_BRANCH HEAD_SHA
MAX_ATTEMPTS="${MAX_ATTEMPTS:-2}"
RUN_URL="${RUN_URL:-}"

[[ "$HEAD_BRANCH" == agent/* ]] || { notice "$HEAD_BRANCH is not an agent branch"; exit 0; }

pr="${PR:-}"
if [[ -z "$pr" ]]; then
  pr="$(gh pr list -R "$REPO" --state open --head "$HEAD_BRANCH" --json number --jq '.[0].number // empty')"
fi
[[ -n "$pr" ]] || { notice "no open PR for $HEAD_BRANCH"; exit 0; }

json="$(gh pr view "$pr" -R "$REPO" --json state,headRefOid,author,labels)"
[[ "$(jq -r '.state' <<<"$json")" == "OPEN" ]] || { notice "PR #$pr is not open"; exit 0; }
author="$(jq -r '.author.login | if startswith("app/") then (.[4:] + "[bot]") else . end' <<<"$json")"
is_agent_bot "$author" || { notice "PR #$pr is by $author"; exit 0; }
if [[ "$(jq -r '.headRefOid' <<<"$json")" != "$HEAD_SHA" ]]; then
  notice "PR #$pr has moved past $HEAD_SHA; ignoring the stale failure"
  exit 0
fi

# A PR the owner already holds is not ours to touch: no marker, no fix, no
# second escalation.
labels="$(jq -r '.labels[].name' <<<"$json")"
for held in "$LABEL_HUMAN" "$LABEL_WAITING"; do
  if has_label "$labels" "$held"; then
    log "PR #$pr skipped: labelled $held, waiting on the owner"
    summary "PR #$pr skipped: labelled $held, waiting on the owner"
    out action skip
    out pr "$pr"
    exit 0
  fi
done

attempts="$(ci_fix_attempts "$REPO" "$pr")"
log "PR #$pr: $attempts earlier CI fix attempt(s)"

if [[ "${DRY_RUN:-}" == "1" ]]; then
  if ((attempts >= MAX_ATTEMPTS)); then out action escalate; else out action fix; fi
  out pr "$pr"
  exit 0
fi

if ((attempts >= MAX_ATTEMPTS)); then
  escalate "$REPO" "$pr" "CI still fails after $attempts automatic fix attempts (latest: ${RUN_URL:-$HEAD_SHA})."
  out action escalate
else
  gh pr comment "$pr" -R "$REPO" --body "$CI_FIX_MARKER
CI failed on $HEAD_SHA (${RUN_URL:-no run URL}). Dispatching a fix, attempt $((attempts + 1)) of $MAX_ATTEMPTS." >/dev/null
  dispatch "$REPO" fix "$pr" ci
  out action fix
fi
out pr "$pr"
