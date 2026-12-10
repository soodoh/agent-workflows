#!/usr/bin/env bash
# Find open agent PRs that conflict with their base and dispatch fix with
# reason=conflict, once per head commit and until MAX_ATTEMPTS rebase attempts
# have not resolved the conflict, then hand the PR to the owner. A PR branched
# before a sibling merged can otherwise sit with auto-merge on and no CI, never
# merging.
#
# Attempts are marker comments (CONFLICT_FIX_MARKER, the head SHA and
# `base=<sha>`, the tip of the PR's base branch when the rebase was dispatched)
# that the Agent App posts on the PR after a rebase was dispatched, so an
# attempt always means a dispatched rebase. Only unresolved attempts count
# against MAX_ATTEMPTS: a marker whose base the PR's current head contains (the
# compare API reports the head `ahead` of or `identical` to it) is a rebase
# that landed and costs nothing, so a PR rebased cleanly twice that conflicts
# again because siblings merged is not escalated. A marker with no `base=`
# (posted before the field existed, or when the base tip could not be read) and
# a marker whose compare call fails (with a warning) count as unresolved. If
# the dispatch fails (after the shared helper's 5xx retries), no marker is
# posted, a warning names the PR, the sweep goes on to the next PR, and it
# exits non-zero at the end; the next sweep retries that PR with the same
# attempt count. GitHub computes mergeability lazily: the sweep runs right
# after a merge, when every open PR reads UNKNOWN, so it asks again for up to
# about a minute before leaving a PR for the next run.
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

# unresolved_attempts SHA MARKERS: how many of the marker comment bodies MARKERS
# (one JSON string per line) are rebase attempts that did not land, judged
# against the PR's current head SHA. Prints the count.
unresolved_attempts() {
  local sha="$1" markers="$2" line base status unresolved=0
  while IFS= read -r line; do
    [[ -n "$line" ]] || continue
    base="$(grep -oE 'base=[0-9a-f]{7,64}' <<<"$line" | head -n 1 | cut -d= -f2 || true)"
    if [[ -n "$base" ]]; then
      if status="$(gh api "repos/$REPO/compare/$base...$sha" --jq .status 2>/dev/null)"; then
        # A rebase that landed: the head contains its base.
        [[ "$status" == "ahead" || "$status" == "identical" ]] && continue
      else
        warn "could not compare $base with $sha; counting that rebase attempt as unresolved"
      fi
    fi
    unresolved=$((unresolved + 1))
  done <<<"$markers"
  printf '%s' "$unresolved"
}

# Print the PR's mergeable state, head, draft flag and labels once GitHub has computed
# mergeability, or as UNKNOWN after the last try.
pr_state() {
  local json tries=0
  while :; do
    json="$(gh pr view "$1" -R "$REPO" --json mergeable,headRefOid,baseRefName,isDraft,labels)"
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
  attempts="$(unresolved_attempts "$sha" "$markers")"
  conflicting+=("$pr")
  if [[ "${DRY_RUN:-}" == "1" ]]; then
    log "#$pr conflicts at $sha after $attempts unresolved rebase attempt(s): would $( ((attempts >= MAX_ATTEMPTS)) && echo escalate || echo fix)"
    continue
  fi
  if ((attempts >= MAX_ATTEMPTS)); then
    escalate "$REPO" "$pr" "this PR still conflicts with its base after $attempts rebase attempts that didn't resolve the conflict."
  else
    # The base tip at dispatch time; without it the marker counts as unresolved.
    base_ref="$(jq -r '.baseRefName' <<<"$json")"
    base_sha="$(gh api "repos/$REPO/branches/$base_ref" --jq .commit.sha 2>/dev/null)" || base_sha=""
    # gh writes an error body to stdout on failure, so accept only a SHA.
    if [[ ! "$base_sha" =~ ^[0-9a-f]{7,64}$ ]]; then
      warn "could not read the tip of $base_ref for #$pr; its attempt marker will carry no base"
      base_sha=""
    fi
    if dispatch "$REPO" fix "$pr" conflict; then
      gh pr comment "$pr" -R "$REPO" --body "$CONFLICT_FIX_MARKER $sha${base_sha:+ base=$base_sha}
This PR conflicts with its base. Dispatched a rebase, attempt $((attempts + 1)) of $MAX_ATTEMPTS." >/dev/null
    else
      warn "could not dispatch a conflict fix for #$pr; no attempt recorded, the next sweep retries it"
      failed+=("#$pr")
    fi
  fi
done

out conflicting "${conflicting[*]:-}"
summary "Conflicting agent PRs: ${conflicting[*]:-none}$([[ "${DRY_RUN:-}" == "1" ]] && echo ' (dry run)')"
((${#skipped[@]} == 0)) || summary "Skipped, waiting on the owner: ${skipped[*]}"
if ((${#failed[@]} > 0)); then
  summary "Dispatch failed, no attempt recorded (the next sweep retries): ${failed[*]}"
  exit 1
fi
