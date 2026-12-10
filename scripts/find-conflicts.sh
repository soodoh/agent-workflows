#!/usr/bin/env bash
# Find open agent PRs on agent/<issue-number>-<slug> branches that conflict
# with their base and dispatch fix with reason=conflict, once per head commit
# and until MAX_ATTEMPTS rebase attempts have not resolved the conflict, then
# hand the PR to the owner. A PR branched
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
# A conflicting PR on any other agent/* branch (no issue number, so nothing for
# a fix agent to work from) is logged as skipped: no marker, no fix, no
# escalation, and it stays out of `conflicting`. Such a PR is still brought up
# to date below when it qualifies.
#
# Then it brings one BEHIND agent PR up to date with its base, because the
# ruleset requires branches to be up to date (strict required checks). Only a
# PR that is otherwise ready qualifies: not a draft, auto-merge on, not held by
# the owner, and every check (agent-review included) completed as SUCCESS,
# NEUTRAL or SKIPPED. It runs `gh pr update-branch` (a merge, never a rebase) on
# the lowest-numbered one and stops after the first success; the next sweep
# (an issue close, a merged non-agent PR, the daily sweep or a task=sweep
# dispatch) runs it again. A failed update is a warning and the next candidate
# is tried. The merge commit runs CI again; review.yml carries the passing
# agent-review over to it when the PR's own diff is unchanged.
#
# Environment:
#   REPO           owner/name
#   MAX_ATTEMPTS   default 2
#   MERGEABLE_TRIES, MERGEABLE_WAIT  polls of an UNKNOWN PR (default 12 x 5s)
#   DISPATCH_RETRY_WAIT  seconds between dispatch tries after a 5xx (default 5)
#   DRY_RUN=1      list what would happen without writing
#   GH_TOKEN       Agent App token: contents, issues, pull_requests, actions write
set -euo pipefail
# shellcheck source=lib/common.sh
source "$(dirname "${BASH_SOURCE[0]}")/lib/common.sh"

require_env REPO
MAX_ATTEMPTS="${MAX_ATTEMPTS:-2}"

# "<number> <branch>" per open agent PR; prs is the numbers alone.
pr_heads="$(gh pr list -R "$REPO" --state open --author "app/$(agent_app_slug)" --limit 100 \
  --json number,headRefName --jq '.[] | select(.headRefName | startswith("agent/")) | "\(.number) \(.headRefName)"')"
prs="$(cut -d' ' -f1 <<<"$pr_heads")"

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

# Print the PR's state (mergeability, merge state, head, base, draft flag,
# labels, auto-merge and checks) once GitHub has computed mergeability and the
# merge state, or as UNKNOWN after the last try.
pr_state() {
  local json tries=0
  while :; do
    json="$(gh pr view "$1" -R "$REPO" \
      --json mergeable,mergeStateStatus,headRefOid,baseRefName,isDraft,labels,autoMergeRequest,statusCheckRollup)"
    jq -e '.mergeable != "UNKNOWN" and .mergeStateStatus != "UNKNOWN"' <<<"$json" >/dev/null && break
    ((++tries >= ${MERGEABLE_TRIES:-12})) && break
    sleep "${MERGEABLE_WAIT:-5}"
  done
  printf '%s' "$json"
}

conflicting=()
skipped=()
failed=()
behind=()
for pr in $prs; do
  json="$(pr_state "$pr")"
  [[ "$(jq -r '.mergeable' <<<"$json")" == "UNKNOWN" ]] && log "#$pr: mergeability still UNKNOWN; left for the next run"
  if [[ "$(jq -r '.mergeStateStatus' <<<"$json")" == "BEHIND" ]]; then
    behind+=("$pr $(jq -c . <<<"$json")")
  fi
  [[ "$(jq -r '.mergeable' <<<"$json")" == "CONFLICTING" ]] || continue
  [[ "$(jq -r '.isDraft' <<<"$json")" == "false" ]] || continue
  # No fix agent runs on a branch with no issue number (agent/skills-sync, say):
  # no marker, dispatch or escalation. The conflict stays visible on the PR.
  head_ref="$(awk -v n="$pr" '$1 == n { print $2 }' <<<"$pr_heads")"
  if ! is_issue_branch "$head_ref"; then
    log "PR #$pr skipped: $head_ref is not an agent/<issue-number>-<slug> branch, so no fix agent runs on it"
    continue
  fi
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

# behind_skip JSON: print why a BEHIND PR may not be updated yet, or nothing.
# Only the latest run of each check counts: a workflow run superseded on the
# same commit leaves a stale CANCELLED run beside the newer one. A check run
# that isn't COMPLETED counts as the latest, whatever its startedAt is, so a
# re-run that is still waiting hides the older result; among the rest the latest
# startedAt wins, and an entry with no startedAt (such as a status context)
# counts as the latest.
behind_skip() {
  jq -r '
    def green: (.__typename == "CheckRun" and .status == "COMPLETED"
                 and (.conclusion | IN("SUCCESS", "NEUTRAL", "SKIPPED")))
               or (.__typename == "StatusContext" and .state == "SUCCESS");
    def name: .name // .context;
    ([.statusCheckRollup // [] | group_by([.workflowName // "", name])[]
      | max_by([(.__typename == "CheckRun" and .status != "COMPLETED"), (.startedAt // "9999")])]) as $checks
    | if .isDraft then "draft"
      elif .autoMergeRequest == null then "auto-merge is off"
      elif any($checks[]; name == "agent-review") | not then "no agent-review check"
      elif any($checks[]; green | not) then
        "checks not green: " + ([$checks[] | select(green | not) | name] | unique | join(", "))
      else empty end' <<<"$1"
}

# Lowest PR number first.
candidates=()
while read -r pr json; do
  [[ -n "$pr" ]] || continue
  if held="$(owner_hold "$(jq -r '.labels[].name' <<<"$json")")"; then
    log "PR #$pr skipped: behind its base but labelled $held, waiting on the owner"
    skipped+=("#$pr ($held)")
    continue
  fi
  reason="$(behind_skip "$json")" || reason="could not read its checks"
  if [[ -n "$reason" ]]; then
    log "#$pr is behind its base; not updated: $reason"
    continue
  fi
  candidates+=("$pr")
done < <(((${#behind[@]} == 0)) || printf '%s\n' "${behind[@]}" | sort -n)

updated=""
# The ${a[@]+...} form keeps an empty array legal under set -u on bash 3.2.
for pr in ${candidates[@]+"${candidates[@]}"}; do
  if [[ "${DRY_RUN:-}" == "1" ]]; then
    log "#$pr is behind its base and ready: would update the branch"
    updated="$pr"
    break
  fi
  if err="$(gh pr update-branch "$pr" -R "$REPO" 2>&1)"; then
    log "#$pr: merged the base into the branch"
    updated="$pr"
    break
  fi
  warn "could not update the branch of #$pr: ${err//$'\n'/ }"
done

dry=""
[[ "${DRY_RUN:-}" != "1" ]] || dry=" (dry run)"
out conflicting "${conflicting[*]:-}"
out updated "$updated"
summary "Conflicting agent PRs: ${conflicting[*]:-none}$dry"
summary "Agent PR brought up to date with its base: ${updated:+#}${updated:-none}$dry"
((${#skipped[@]} == 0)) || summary "Skipped, waiting on the owner: ${skipped[*]}"
if ((${#failed[@]} > 0)); then
  summary "Dispatch failed, no attempt recorded (the next sweep retries): ${failed[*]}"
  exit 1
fi
