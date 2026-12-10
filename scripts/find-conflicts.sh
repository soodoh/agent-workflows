#!/usr/bin/env bash
# Find open agent PRs that conflict with their base and dispatch fix with
# reason=conflict, once per head commit and at most MAX_ATTEMPTS times per PR,
# then hand the PR to the owner. A PR branched before a sibling merged can
# otherwise sit with auto-merge on and no CI, never merging.
#
# Attempts are marker comments (CONFLICT_FIX_MARKER plus the head SHA) that the
# Agent App posts on the PR after a rebase was dispatched, so an attempt always
# means a dispatched rebase. If the dispatch fails (after the shared helper's 5xx
# retries), no marker is posted, a warning names the PR, the sweep goes on to the
# next PR, and it exits non-zero at the end; the next sweep retries that PR with
# the same attempt count. GitHub computes mergeability lazily: the sweep runs
# right after a merge, when every open PR reads UNKNOWN, so it asks again for up
# to about a minute before leaving a PR for the next run.
#
# A PR labelled ready-for-human or agent-waiting is skipped and reported: the
# owner already holds it, so no marker, no fix and no second escalation.
#
# Environment:
#   REPO           owner/name
#   MAX_ATTEMPTS   default 2
#   MERGEABLE_TRIES, MERGEABLE_WAIT  polls of an UNKNOWN PR (default 12 x 5s)
#   DISPATCH_RETRY_WAIT  seconds between dispatch tries after a 5xx (default 5)
#   DRY_RUN=1      list what would happen without writing
#   GH_TOKEN       Agent App token: issues, pull_requests write; actions write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO
MAX_ATTEMPTS="${MAX_ATTEMPTS:-2}"

prs="$(gh pr list -R "$REPO" --state open --author "app/$(agent_app_slug)" --limit 100 \
  --json number,headRefName --jq '.[] | select(.headRefName | startswith("agent/")) | .number')"

# Print the PR's mergeable state, head, draft flag and labels once GitHub has computed
# mergeability, or as UNKNOWN after the last try.
pr_state() {
  local json tries=0
  while :; do
    json="$(gh pr view "$1" -R "$REPO" --json mergeable,headRefOid,isDraft,labels)"
    [[ "$(jq -r '.mergeable' <<<"$json")" != "UNKNOWN" ]] && break
    ((++tries >= ${MERGEABLE_TRIES:-12})) && break
    sleep "${MERGEABLE_WAIT:-5}"
  done
  printf '%s' "$json"
}

conflicting=()
skipped=()
failed=()
for pr in $prs; do
  json="$(pr_state "$pr")"
  [[ "$(jq -r '.mergeable' <<<"$json")" == "UNKNOWN" ]] && log "#$pr: mergeability still UNKNOWN; left for the next run"
  [[ "$(jq -r '.mergeable' <<<"$json")" == "CONFLICTING" ]] || continue
  [[ "$(jq -r '.isDraft' <<<"$json")" == "false" ]] || continue
  if held="$(owner_hold "$(jq -r '.labels[].name' <<<"$json")")"; then
    log "PR #$pr skipped: labelled $held, waiting on the owner"
    skipped+=("#$pr ($held)")
    continue
  fi
  sha="$(jq -r '.headRefOid' <<<"$json")"
  markers="$(marker_comments "$REPO" "$pr" "$CONFLICT_FIX_MARKER")"
  if grep -qF "$sha" <<<"$markers"; then
    log "#$pr: a conflict fix was already dispatched for $sha"
    continue
  fi
  attempts="$(grep -c . <<<"$markers" || true)"
  conflicting+=("$pr")
  if [[ "${DRY_RUN:-}" == "1" ]]; then
    log "#$pr conflicts at $sha after $attempts attempt(s): would $( ((attempts >= MAX_ATTEMPTS)) && echo escalate || echo fix)"
    continue
  fi
  if ((attempts >= MAX_ATTEMPTS)); then
    escalate "$REPO" "$pr" "this PR still conflicts with its base after $attempts automatic rebase attempts."
  elif dispatch "$REPO" fix "$pr" conflict; then
    gh pr comment "$pr" -R "$REPO" --body "$CONFLICT_FIX_MARKER $sha
This PR conflicts with its base. Dispatched a rebase, attempt $((attempts + 1)) of $MAX_ATTEMPTS." >/dev/null
  else
    warn "could not dispatch a conflict fix for #$pr; no attempt recorded, the next sweep retries it"
    failed+=("#$pr")
  fi
done

out conflicting "${conflicting[*]:-}"
summary "Conflicting agent PRs: ${conflicting[*]:-none}$([[ "${DRY_RUN:-}" == "1" ]] && echo ' (dry run)')"
((${#skipped[@]} == 0)) || summary "Skipped, waiting on the owner: ${skipped[*]}"
if ((${#failed[@]} > 0)); then
  summary "Dispatch failed, no attempt recorded (the next sweep retries): ${failed[*]}"
  exit 1
fi
