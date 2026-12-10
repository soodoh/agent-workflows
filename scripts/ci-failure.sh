#!/usr/bin/env bash
# React to a failed CI run on an agent/<issue-number>-<slug> branch: dispatch
# fix, at most MAX_ATTEMPTS times per PR, then hand the PR to the owner. A
# failure on any other agent/* branch is skipped with a notice (no `action=`
# line, no comment, no dispatch): no fix agent runs on a branch with no issue.
#
# Attempts are tracked as marker comments (<!-- agent:ci-fix -->) that the
# Agent App posts on the PR after each successful dispatch, so the count
# survives re-runs and is visible.
# A PR labelled ready-for-human or agent-waiting is skipped (action=skip).
#
# A run whose only failures are jobs that never got a runner (conclusion
# cancelled, no runner name, no steps) tested nothing, so it gets no fix and
# uses up no attempt: on the run's first attempt the failed jobs are re-run
# (action=rerun); on a later attempt the PR gets one comment naming the jobs
# (action=no-runner). If the run's jobs can't be read, the failure is handled
# as any other.
#
# Environment:
#   REPO, HEAD_BRANCH, HEAD_SHA, RUN_URL   from the workflow_run event
#   RUN_ID, RUN_ATTEMPT                    the failed run and its attempt
#   PR             PR number, if the event carried one (optional)
#   MAX_ATTEMPTS   default 2
#   DRY_RUN=1      print what would happen without writing
#   GH_TOKEN       Agent App token: issues, pull_requests, contents and actions write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO HEAD_BRANCH HEAD_SHA RUN_ID RUN_ATTEMPT
[[ "$RUN_ID" =~ ^[0-9]+$ && "$RUN_ATTEMPT" =~ ^[0-9]+$ ]] ||
  die "RUN_ID and RUN_ATTEMPT must be numbers (got '$RUN_ID' and '$RUN_ATTEMPT')"
MAX_ATTEMPTS="${MAX_ATTEMPTS:-2}"
RUN_URL="${RUN_URL:-}"

[[ "$HEAD_BRANCH" == agent/* ]] || { notice "$HEAD_BRANCH is not an agent branch"; exit 0; }
# No marker, attempt count, fix or escalation for a branch without an issue
# number: the failing check stays on the PR for the owner.
is_issue_branch "$HEAD_BRANCH" || {
  notice "$HEAD_BRANCH is not an agent/<issue-number>-<slug> branch; no fix agent runs on it"
  exit 0
}

pr="${PR:-}"
if [[ -z "$pr" ]]; then
  pr="$(gh pr list -R "$REPO" --state open --head "$HEAD_BRANCH" --json number --jq '.[0].number // empty')"
fi
[[ -n "$pr" ]] || { notice "no open PR for $HEAD_BRANCH"; exit 0; }

json="$(gh pr view "$pr" -R "$REPO" --json state,headRefOid,author,labels)"
[[ "$(jq -r '.state' <<<"$json")" == "OPEN" ]] || { notice "PR #$pr is not open"; exit 0; }
author="$(normalize_login "$(jq -r '.author.login' <<<"$json")")"
is_agent_bot "$author" || { notice "PR #$pr is by $author"; exit 0; }
if [[ "$(jq -r '.headRefOid' <<<"$json")" != "$HEAD_SHA" ]]; then
  notice "PR #$pr has moved past $HEAD_SHA; ignoring the stale failure"
  exit 0
fi

# A PR the owner already holds is not ours to touch: no marker, no fix, no
# second escalation.
if held="$(owner_hold "$(jq -r '.labels[].name' <<<"$json")")"; then
  log "PR #$pr skipped: labelled $held, waiting on the owner"
  summary "PR #$pr skipped: labelled $held, waiting on the owner"
  out action skip
  out pr "$pr"
  exit 0
fi

# Jobs of this run attempt that didn't pass, one per line: `never<TAB>name`
# for a job that never got a runner (cancelled with no runner name and no
# steps), `ran<TAB>name` for any other. Read for the exact attempt: the plain
# runs/<id>/jobs endpoint returns the latest attempt, which may be newer than
# the one this event describes. Checked after the hold and stale-head checks,
# so a PR this run must not touch gets no re-run either.
if not_passed="$(gh api --paginate "repos/$REPO/actions/runs/$RUN_ID/attempts/$RUN_ATTEMPT/jobs?per_page=100" \
  --jq '.jobs[] | select(.conclusion != "success" and .conclusion != "skipped" and .conclusion != "neutral")
    | [(if .conclusion == "cancelled" and (.runner_name // "") == "" and ((.steps // []) | length) == 0
        then "never" else "ran" end), .name] | @tsv')"; then
  if [[ -n "$not_passed" ]] && ! grep -q '^ran' <<<"$not_passed"; then
    names=""
    while IFS=$'\t' read -r _ name; do names+="${names:+, }$name"; done <<<"$not_passed"
    if ((RUN_ATTEMPT == 1)); then action=rerun; else action=no-runner; fi
    log "PR #$pr: no runner picked up $names (run $RUN_ID, attempt $RUN_ATTEMPT); no fix dispatched"
    if [[ "${DRY_RUN:-}" == "1" ]]; then
      :
    elif [[ "$action" == "rerun" ]]; then
      if ! gh run rerun "$RUN_ID" -R "$REPO" --failed >/dev/null; then
        warn "re-running the failed jobs of run $RUN_ID failed; no fix was dispatched"
        summary "Re-running the failed jobs of run $RUN_ID (PR #$pr) failed. No fix was dispatched; re-run this run to retry."
        exit 1
      fi
      summary "PR #$pr: no runner picked up $names, so the failed jobs of run $RUN_ID were re-run. No fix was dispatched."
    else
      gh pr comment "$pr" -R "$REPO" --body "CI on $HEAD_SHA failed only because no runner picked up $names, and a re-run didn't help (attempt $RUN_ATTEMPT: ${RUN_URL:-run $RUN_ID}). The code was not tested, so no fix was dispatched. Re-run the failed jobs once a runner is available." >/dev/null
      summary "PR #$pr: no runner picked up $names on attempt $RUN_ATTEMPT of run $RUN_ID. Commented on the PR; no fix was dispatched."
    fi
    out action "$action"
    out pr "$pr"
    exit 0
  fi
else
  warn "could not read the jobs of run $RUN_ID attempt $RUN_ATTEMPT; handling it as a code failure"
fi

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
  # Record the attempt only once the dispatch has succeeded: a failed dispatch
  # must not use up one of the PR's attempts. Re-running this run retries.
  if ! dispatch "$REPO" fix "$pr" ci; then
    warn "dispatching a fix for PR #$pr failed; no attempt was recorded"
    summary "Dispatching a fix for PR #$pr failed. No attempt was recorded; re-run this run to retry."
    exit 1
  fi
  gh pr comment "$pr" -R "$REPO" --body "$CI_FIX_MARKER
CI failed on $HEAD_SHA (${RUN_URL:-no run URL}). Dispatched a fix, attempt $((attempts + 1)) of $MAX_ATTEMPTS." >/dev/null
  out action fix
fi
out pr "$pr"
