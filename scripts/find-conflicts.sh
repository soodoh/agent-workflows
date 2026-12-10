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
# after a merge, when every open PR reads UNKNOWN, so it reads every PR once,
# then reads the unsettled ones again for up to about a minute in all (one
# budget for the whole sweep, see state_of) before leaving a PR for the next
# run. A CONFLICTING read is settled at once, whatever the merge state reads.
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
# the owner, and every check (agent-review included) green. Only the latest
# run of each check counts (see behind_skip): a check run is green when it
# completed as SUCCESS, NEUTRAL or SKIPPED, and a commit status
# (StatusContext) when its state is SUCCESS. It runs `gh pr update-branch` (a
# merge, never a rebase) on the lowest-numbered one and stops after the first
# success; the next sweep (an issue close, a merged non-agent PR, the daily
# sweep or a task=sweep dispatch) runs it again. The merge commit runs CI
# again; review.yml carries the passing agent-review over to it when the PR's
# own diff is unchanged. A failed update is a warning (with GitHub's error
# text) and the next candidate is tried, except for one refusal: this token
# has no `workflows` permission, and GitHub refuses to let an App merge in a
# base that changed files under .github/workflows/ (see is_workflow_refusal).
# Nothing would ever retry that PR, so it goes to fix with reason=conflict
# instead, which has `workflows: write` and rebases it, under the conflict
# path's rules: once per head SHA, counted against MAX_ATTEMPTS with the
# conflict markers, then escalate. A PR dispatched that way is this run's one
# update, so the sweep stops there. A PR that already has a `kind=workflow`
# marker for its head, or that is escalated or fails to dispatch, is not: the
# next candidate is tried. A plain marker for the head (a fix for a conflict)
# doesn't stop the hand-off, since that fix ends without a session on a
# MERGEABLE PR, but it counts against MAX_ATTEMPTS. The marker carries
# `kind=workflow`: check-conflict.sh and conflict-fix-result.sh treat a PR with
# that marker for its head (mergeable, but behind its base by the commits) as
# still needing the rebase. When the marker comments can't be read, they treat
# any MERGEABLE PR that is behind its base that way, and no other conflict fix.
# A refused PR on a branch with no issue number goes to the owner instead
# (escalate: ready-for-human only, auto-merge off), once per head SHA (the
# comment carries UPDATE_REFUSED_MARKER and the SHA), since no fix agent runs
# on it; that is not this run's update either, and the next candidate is
# tried.
#
# Environment:
#   REPO           owner/name
#   MAX_ATTEMPTS   default 2
#   MERGEABLE_TRIES, MERGEABLE_WAIT  reads of each unsettled PR, and the wait
#                  between rounds, for the whole sweep (default 12 x 5s)
#   DISPATCH_RETRY_WAIT  seconds between dispatch tries after a 5xx (default 5)
#   DRY_RUN=1      list what would happen without writing
#   GH_TOKEN       Agent App token: contents, issues, pull_requests, actions
#                  write (no workflows)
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

# pr_state PR: the PR's state (mergeability, merge state, head, base, draft
# flag, labels, auto-merge and checks) as JSON, from one read.
pr_state() {
  gh pr view "$1" -R "$REPO" \
    --json mergeable,mergeStateStatus,headRefOid,baseRefName,isDraft,labels,autoMergeRequest,statusCheckRollup
}

# state_of[PR]: each open agent PR's latest pr_state (PR numbers index a
# sparse array, which bash 3.2 has). GitHub computes mergeability and the
# merge state lazily, and the sweep often runs right after a merge, when every
# open PR reads UNKNOWN. So every PR is read once, then only those not yet
# settled (pr_settled: a CONFLICTING read is) are read again, MERGEABLE_WAIT
# seconds apart, at most MERGEABLE_TRIES reads of each. The wait is one budget
# for the whole sweep, not one per PR, so many open PRs that stay UNKNOWN
# can't run the job past its timeout.
state_of=()
pending="$prs"
reads=0
while [[ -n "${pending//[[:space:]]/}" ]]; do
  ((reads == 0)) || sleep "${MERGEABLE_WAIT:-5}"
  still=""
  for pr in $pending; do
    state_of[pr]="$(pr_state "$pr")"
    pr_settled "${state_of[pr]}" || still+="$pr "
  done
  pending="$still"
  ((++reads < ${MERGEABLE_TRIES:-12})) || break
done

conflicting=()
skipped=()
failed=()
behind=()
HANDED=

# is_workflow_refusal TEXT: whether `gh pr update-branch` output is GitHub's
# refusal to let an App merge in a base that changed workflow files, for
# example "refusing to allow a GitHub App to create or update workflow
# `.github/workflows/ci.yml` without `workflows` permission". Matches
# case-insensitively on "workflow" with "refusing" or "permission". It doesn't
# require "403": the public reports of this refusal are HTTP 403 responses
# from the REST endpoint, but `gh pr update-branch` calls GraphQL, so the
# status may not appear in its output. Change the pattern here if the logged
# warning shows different wording.
is_workflow_refusal() {
  local text
  text="$(lower "$1")"
  [[ "$text" == *workflow* && ("$text" == *refusing* || "$text" == *permission*) ]]
}

# hand_to_fix KIND PR JSON: send PR to fix with reason=conflict, once per head
# SHA, at most MAX_ATTEMPTS unresolved rebases, then escalate. KIND is
# `conflict` (the PR conflicts with its base) or `workflow` (the PR is behind a
# base that changed workflow files, which the App can't merge in); it only
# changes the wording and adds `kind=workflow` to the marker. JSON is the
# PR's pr_state. Sets HANDED to already (this head was already handed off),
# dryrun, escalated, dispatched or failed. For `conflict`, any marker for the
# head counts as already handed off. For `workflow`, only a `kind=workflow`
# one does: a plain marker for the head is a fix for a conflict, which ends
# without a session once the PR is MERGEABLE (check-conflict.sh treats only a
# `kind=workflow` marker as a hand-off), so it never brings a BEHIND PR up to
# date, and the PR is handed off again. That plain marker still counts
# against MAX_ATTEMPTS like any other.
hand_to_fix() {
  local kind="$1" pr="$2" json="$3" sha markers head_markers attempts what note why base_ref base_sha kind_tag=""
  HANDED=""
  sha="$(jq -r '.headRefOid' <<<"$json")"
  markers="$(marker_comments "$REPO" "$pr" "$CONFLICT_FIX_MARKER")"
  head_markers="$(grep -F -- "$sha" <<<"$markers" || true)"
  if [[ "$kind" == "workflow" ]]; then
    head_markers="$(grep -F -- "$CONFLICT_FIX_KIND_WORKFLOW" <<<"$head_markers" || true)"
  fi
  if [[ -n "$head_markers" ]]; then
    log "#$pr: a conflict fix was already dispatched for $sha"
    HANDED=already
    return 0
  fi
  attempts="$(unresolved_attempts "$sha" "$markers")"
  if [[ "$kind" == "workflow" ]]; then
    kind_tag="$CONFLICT_FIX_KIND_WORKFLOW"
    what="is behind a base that changed workflow files"
    note="This PR is behind its base, and the base changed workflow files, which the Agent App can't merge in (GitHub refused \`gh pr update-branch\`)."
    why="this PR is behind its base, which changed workflow files the Agent App can't merge in (GitHub refused \`gh pr update-branch\` with a workflow-permission error), and $attempts rebase attempts didn't bring it up to date."
  else
    what="conflicts"
    note="This PR conflicts with its base."
    why="this PR still conflicts with its base after $attempts rebase attempts that didn't resolve the conflict."
  fi
  if [[ "${DRY_RUN:-}" == "1" ]]; then
    log "#$pr $what at $sha after $attempts unresolved rebase attempt(s): would $( ((attempts >= MAX_ATTEMPTS)) && echo escalate || echo fix)"
    HANDED=dryrun
    return 0
  fi
  if ((attempts >= MAX_ATTEMPTS)); then
    escalate "$REPO" "$pr" "$why"
    HANDED=escalated
    return 0
  fi
  # The base tip at dispatch time; without it the marker counts as unresolved.
  base_ref="$(jq -r '.baseRefName' <<<"$json")"
  base_sha="$(gh api "repos/$REPO/branches/$base_ref" --jq .commit.sha 2>/dev/null)" || base_sha=""
  # gh writes an error body to stdout on failure, so accept only a SHA.
  if [[ ! "$base_sha" =~ ^[0-9a-f]{7,64}$ ]]; then
    warn "could not read the tip of $base_ref for #$pr; its attempt marker will carry no base"
    base_sha=""
  fi
  if dispatch "$REPO" fix "$pr" conflict; then
    gh pr comment "$pr" -R "$REPO" --body "$CONFLICT_FIX_MARKER $sha${base_sha:+ base=$base_sha}${kind_tag:+ $kind_tag}
$note Dispatched a rebase, attempt $((attempts + 1)) of $MAX_ATTEMPTS." >/dev/null
    HANDED=dispatched
  else
    warn "could not dispatch a conflict fix for #$pr; no attempt recorded, the next sweep retries it"
    failed+=("#$pr")
    HANDED=failed
  fi
}

for pr in $prs; do
  json="${state_of[pr]}"
  pr_settled "$json" ||
    log "#$pr: $(jq -r '"mergeability \(.mergeable), merge state \(.mergeStateStatus)"' <<<"$json"); left for the next run"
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
  hand_to_fix conflict "$pr" "$json"
  [[ "$HANDED" == "already" ]] || conflicting+=("$pr")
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
  candidates+=("$pr $json")
done < <(((${#behind[@]} == 0)) || printf '%s\n' "${behind[@]}" | sort -n)

updated=""
sent_to_fix=""
to_owner=()
# The ${a[@]+...} form keeps an empty array legal under set -u on bash 3.2.
for candidate in ${candidates[@]+"${candidates[@]}"}; do
  pr="${candidate%% *}"
  json="${candidate#* }"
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
  head_ref="$(awk -v n="$pr" '$1 == n { print $2 }' <<<"$pr_heads")"
  if is_workflow_refusal "$err" && ! is_issue_branch "$head_ref"; then
    # No fix agent runs here, so the owner gets it: ready-for-human only (no
    # agent-waiting, see escalate), once per head SHA. The escalation comment
    # carries UPDATE_REFUSED_MARKER and the SHA, so the sweep doesn't escalate
    # the same head again after the owner removes the label. Not this run's
    # update: the next candidate is tried.
    sha="$(jq -r '.headRefOid' <<<"$json")"
    if ! markers="$(marker_comments "$REPO" "$pr" "$UPDATE_REFUSED_MARKER")"; then
      warn "could not read the comments of #$pr; escalating it without checking for an earlier escalation"
      markers=""
    fi
    if grep -qF -- "$sha" <<<"$markers"; then
      log "#$pr: GitHub refused the update because the base changed workflow files; already handed to the owner at $sha"
    else
      log "#$pr: GitHub refused the update because the base changed workflow files, and $head_ref is not an agent/<issue-number>-<slug> branch, so no fix agent runs on it; handing it to the owner"
      escalate "$REPO" "$pr" "GitHub refused to bring this PR up to date with its base at $sha (\`gh pr update-branch\` failed with a workflow-permission error): the base changed workflow files, which the Agent App can't merge in. No fix agent runs on \`$head_ref\`, since it isn't an \`agent/<issue-number>-<slug>\` branch, so update or rebase it by hand. $UPDATE_REFUSED_MARKER"
      to_owner+=("#$pr")
    fi
  elif is_workflow_refusal "$err"; then
    log "#$pr: GitHub refused the update because the base changed workflow files; handing it to fix for a rebase"
    hand_to_fix workflow "$pr" "$json"
    if [[ "$HANDED" == "dispatched" ]]; then
      sent_to_fix="$pr"
      break
    fi
  fi
done

dry=""
[[ "${DRY_RUN:-}" != "1" ]] || dry=" (dry run)"
out conflicting "${conflicting[*]:-}"
out updated "$updated"
summary "Conflicting agent PRs: ${conflicting[*]:-none}$dry"
summary "Agent PR brought up to date with its base: ${updated:+#}${updated:-none}$dry"
summary "Agent PR sent to fix for a rebase (the base changed workflow files the App can't merge in): ${sent_to_fix:+#}${sent_to_fix:-none}$dry"
((${#to_owner[@]} == 0)) ||
  summary "Handed to the owner (the base changed workflow files the App can't merge in, and no fix agent runs on the branch): ${to_owner[*]}"
((${#skipped[@]} == 0)) || summary "Skipped, waiting on the owner: ${skipped[*]}"
if ((${#failed[@]} > 0)); then
  summary "Dispatch failed, no attempt recorded (the next sweep retries): ${failed[*]}"
  exit 1
fi
